use crate::catalog::Value;
use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::var::{Var, VarType};
use crate::storage::bplus_tree::Record;

#[derive(Debug)]
pub struct BGPIter {
    child: Box<dyn BindingIdIter>,
    vars: Vec<Var>,
    /// Subset of `vars` actually materialized into `ctx.binding` on each `next()` call
    /// (excludes unreferenced anonymous variables and unused/existence-only path variables).
    materialize_vars: Vec<Var>,
    /// Path variables whose consumers only check nullness (`COUNT(?p)`, `?p IS [NOT] NULL`):
    /// bound to a zero-allocation non-null sentinel (`Value::Bool(true)`) on match and
    /// `Value::Null` on `assign_nulls()`.
    existence_only_path_vars: Vec<Var>,
    input_vars: Vec<Var>,
    empty_due_to_null: bool,
}

impl BGPIter {
    pub fn new(child: Box<dyn BindingIdIter>, vars: Vec<Var>) -> Self {
        let materialize_vars = vars.clone();
        Self {
            child,
            vars,
            materialize_vars,
            existence_only_path_vars: Vec::new(),
            input_vars: Vec::new(),
            empty_due_to_null: false,
        }
    }

    pub fn with_input_vars(
        child: Box<dyn BindingIdIter>,
        vars: Vec<Var>,
        input_vars: Vec<Var>,
    ) -> Self {
        let materialize_vars = vars.clone();
        Self {
            child,
            vars,
            materialize_vars,
            existence_only_path_vars: Vec::new(),
            input_vars,
            empty_due_to_null: false,
        }
    }

    pub fn with_input_and_materialized_vars(
        child: Box<dyn BindingIdIter>,
        vars: Vec<Var>,
        materialize_vars: Vec<Var>,
        input_vars: Vec<Var>,
    ) -> Self {
        Self {
            child,
            vars,
            materialize_vars,
            existence_only_path_vars: Vec::new(),
            input_vars,
            empty_due_to_null: false,
        }
    }

    pub fn with_materialization_plan(
        child: Box<dyn BindingIdIter>,
        vars: Vec<Var>,
        materialize_vars: Vec<Var>,
        existence_only_path_vars: Vec<Var>,
        input_vars: Vec<Var>,
    ) -> Self {
        Self {
            child,
            vars,
            materialize_vars,
            existence_only_path_vars,
            input_vars,
            empty_due_to_null: false,
        }
    }
}

impl BindingIter for BGPIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.empty_due_to_null = false;

        // Synchronize correlated input variables from `ctx.binding` into `ctx.binding_id`.
        // If any input variable is Null (e.g. from an earlier OPTIONAL) or has a mismatched type,
        // short-circuit so we never probe NodeId(0). A node position never matches an edge value
        // (e.g. `LET ?x = ?e MATCH (?x)-...`) and vice versa: both are 6-byte IDs, so copying one
        // into the other's slot would alias unrelated entities (P4).
        for var in &self.input_vars {
            match ctx.binding.get(var) {
                Value::Node(_) if var.var_type == VarType::Edge => {
                    self.empty_due_to_null = true;
                    return Ok(());
                }
                Value::Edge(_) if var.var_type == VarType::Node => {
                    self.empty_due_to_null = true;
                    return Ok(());
                }
                Value::Node(nid) => {
                    ctx.binding_id
                        .write_bytes::<6>(var.binding_id_pos, &nid.to_6_bytes());
                }
                Value::Edge(eid) => {
                    ctx.binding_id
                        .write_bytes::<6>(var.binding_id_pos, &eid.to_6_bytes());
                }
                Value::Label(lid) => {
                    ctx.binding_id
                        .write_bytes::<4>(var.binding_id_pos, &lid.to_4_bytes());
                }
                Value::Key(kid) => {
                    ctx.binding_id
                        .write_bytes::<4>(var.binding_id_pos, &kid.to_4_bytes());
                }
                _ => {
                    self.empty_due_to_null = true;
                    return Ok(());
                }
            }
        }

        self.child.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.empty_due_to_null {
            return Ok(false);
        }
        ctx.check_interrupted()?;
        if self.child.next(ctx)? {
            let gid = ctx.graph_id;
            for var in &self.materialize_vars {
                match var.var_type {
                    VarType::Node => {
                        let id = ctx.binding_id.read6(var.binding_id_pos);
                        ctx.binding.set(var, Value::Node(NodeId::new(id, gid)));
                    }
                    VarType::Edge => {
                        let id = ctx.binding_id.read6(var.binding_id_pos);
                        ctx.binding.set(var, Value::Edge(EdgeId::new(id, gid)));
                    }
                    VarType::Label => {
                        let id = ctx.binding_id.read4(var.binding_id_pos);
                        ctx.binding.set(var, Value::Label(LabelId::new(id, gid)));
                    }
                    VarType::Key => {
                        let id = ctx.binding_id.read4(var.binding_id_pos);
                        ctx.binding.set(var, Value::Key(KeyId::new(id, gid)));
                    }
                    VarType::Value => {
                        let slice =
                            &ctx.binding_id.as_slice()[var.binding_id_pos..var.binding_id_pos + 9];
                        let val_rec = Record::<9>::from_slice(slice);
                        let val =
                            Value::from_record(&val_rec, |off| ctx.catalog.get_ext_bytes(off))?;
                        ctx.binding.set(var, val);
                    }
                    VarType::Path => {
                        let path_id = ctx.binding_id.read4(var.binding_id_pos);
                        let val = ctx.path_store.materialize(path_id, gid);
                        ctx.binding.set(var, val);
                    }
                    _ => {}
                }
            }
            for var in &self.existence_only_path_vars {
                ctx.binding.set(var, Value::Bool(true));
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
        // Input variables were bound outside this pattern (e.g. by an earlier OPTIONAL): an
        // unmatched pattern must not erase them (P5b).
        for var in self.vars.iter().filter(|v| !self.input_vars.contains(v)) {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let mut sorted_vars = self.vars.clone();
        sorted_vars.sort_by_key(|v| v.id);
        let var_list: Vec<String> = sorted_vars.iter().map(|v| format!("{}", v)).collect();
        PlanNode::new("BGPIter")
            .with_details(format!("vars=[{}]", var_list.join(", ")))
            .with_child(self.child.explain())
    }
}
