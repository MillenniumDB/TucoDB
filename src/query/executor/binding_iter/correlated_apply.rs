use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_id::BindingId;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::Var;

/// Physical correlated subquery operator for `[OPTIONAL] CALL { [USE <g>] [WITH ...] <subquery> }`.
///
/// For each row yielded by `outer`:
/// 1. Copies every `WITH`-imported `(outer_var -> inner_var)` into an isolated `inner_binding`.
/// 2. Swaps `ctx.binding`/`ctx.binding_id` with `inner_binding`/`inner_binding_id` around
///    `inner.begin()` and `inner.next()`, so inner operators (`HashGroupBy`, `OrderBy`, `TopK`,
///    `UnionIter`, `BGPIter`, etc.) never clobber outer bindings and keep their own state intact.
/// 3. Copies exported `(inner_out_var -> outer_out_var)` back into `ctx.binding` (checking
///    equality if `outer_out_var` was already bound before the `CALL`).
/// 4. Under `optional: true` (`OPTIONAL CALL { ... }`), emits one row with `Value::Null` for
///    newly-exported columns whenever `inner` produces 0 matching rows for the outer row.
#[derive(Debug)]
pub struct CorrelatedApplyIter {
    outer: Box<dyn BindingIter>,
    inner: Box<dyn BindingIter>,
    /// `(outer_var, inner_var)` pairs declared by `WITH`.
    imported_vars: Vec<(Var, Var)>,
    /// `(inner_out_var, outer_out_var, already_bound_in_outer)` tuples exported by `RETURN`/`UNION`.
    exported_vars: Vec<(Var, Var, bool)>,
    optional: bool,
    /// Optional upper bounds `(var_count, binding_id_size)` captured right after optimizing
    /// `inner`, so `inner_binding` and `inner_binding_id` avoid allocating and clearing
    /// trailing slots belonging to later outer/sibling branches.
    inner_sizes: Option<(usize, usize)>,
    inner_binding: Binding,
    inner_binding_id: BindingId,
    has_outer: bool,
    matched_current_outer: bool,
}

impl CorrelatedApplyIter {
    pub fn new(
        outer: Box<dyn BindingIter>,
        inner: Box<dyn BindingIter>,
        imported_vars: Vec<(Var, Var)>,
        exported_vars: Vec<(Var, Var, bool)>,
        optional: bool,
    ) -> Self {
        Self {
            outer,
            inner,
            imported_vars,
            exported_vars,
            optional,
            inner_sizes: None,
            inner_binding: Binding::new(0),
            inner_binding_id: BindingId::new(0),
            has_outer: false,
            matched_current_outer: false,
        }
    }

    pub fn with_inner_sizes(mut self, var_count: usize, binding_id_size: usize) -> Self {
        self.inner_sizes = Some((var_count, binding_id_size));
        self
    }

    fn ensure_inner_buffers(&mut self, ctx: &ExecutionContext) {
        let (target_len, target_id_len) = match self.inner_sizes {
            Some((vc, bid)) => (vc.min(ctx.binding.len()), bid.min(ctx.binding_id.len())),
            None => (ctx.binding.len(), ctx.binding_id.len()),
        };
        if self.inner_binding.len() != target_len {
            self.inner_binding = Binding::new(target_len);
        } else {
            self.inner_binding.clear();
        }
        if self.inner_binding_id.len() != target_id_len {
            self.inner_binding_id = BindingId::new(target_id_len);
        } else {
            self.inner_binding_id.as_mut_slice().fill(0);
        }
    }

    fn start_inner_for_current_outer(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.ensure_inner_buffers(ctx);
        for (outer_var, inner_var) in &self.imported_vars {
            let val = ctx.binding.get(outer_var).clone();
            self.inner_binding.set(inner_var, val);
        }

        std::mem::swap(&mut ctx.binding, &mut self.inner_binding);
        std::mem::swap(&mut ctx.binding_id, &mut self.inner_binding_id);
        let res = self.inner.begin(ctx);
        std::mem::swap(&mut ctx.binding, &mut self.inner_binding);
        std::mem::swap(&mut ctx.binding_id, &mut self.inner_binding_id);
        res
    }

    fn next_inner(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        std::mem::swap(&mut ctx.binding, &mut self.inner_binding);
        std::mem::swap(&mut ctx.binding_id, &mut self.inner_binding_id);
        let res = self.inner.next(ctx);
        std::mem::swap(&mut ctx.binding, &mut self.inner_binding);
        std::mem::swap(&mut ctx.binding_id, &mut self.inner_binding_id);
        res
    }

    fn assign_null_exports(&self, ctx: &mut ExecutionContext) {
        for (_, outer_var, already_bound) in &self.exported_vars {
            if !*already_bound {
                ctx.binding.set(outer_var, Value::Null);
            }
        }
    }
}

impl BindingIter for CorrelatedApplyIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.has_outer = false;
        self.matched_current_outer = false;
        self.outer.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            ctx.check_interrupted()?;

            if !self.has_outer {
                if !self.outer.next(ctx)? {
                    return Ok(false);
                }
                self.has_outer = true;
                self.matched_current_outer = false;
                self.start_inner_for_current_outer(ctx)?;
            }

            if self.next_inner(ctx)? {
                let mut join_ok = true;
                for (inner_var, outer_var, already_bound) in &self.exported_vars {
                    if *already_bound
                        && !ctx
                            .binding
                            .get(outer_var)
                            .query_eq(self.inner_binding.get(inner_var))
                    {
                        join_ok = false;
                        break;
                    }
                }
                if !join_ok {
                    continue;
                }
                for (inner_var, outer_var, already_bound) in &self.exported_vars {
                    if !*already_bound {
                        let val = self.inner_binding.get(inner_var).clone();
                        ctx.binding.set(outer_var, val);
                    }
                }
                self.matched_current_outer = true;
                return Ok(true);
            }

            self.has_outer = false;
            if self.optional && !self.matched_current_outer {
                self.assign_null_exports(ctx);
                return Ok(true);
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.outer.assign_nulls(ctx);
        self.assign_null_exports(ctx);
    }

    fn explain(&self) -> PlanNode {
        let with_str = self
            .imported_vars
            .iter()
            .map(|(o, _)| o.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let out_str = self
            .exported_vars
            .iter()
            .map(|(_, o, _)| o.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        let name = if self.optional {
            "OptionalCorrelatedApply"
        } else {
            "CorrelatedApply"
        };
        PlanNode::new(name)
            .with_details(format!("with=[{with_str}] -> [{out_str}]"))
            .with_child(self.outer.explain())
            .with_child(self.inner.explain())
    }
}
