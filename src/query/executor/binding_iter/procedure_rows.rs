use crate::catalog::Value;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::PlanNode;
use crate::query::expr::BindingExpr;
use crate::query::procedures::{CallArgs, RowsFn};
use crate::query::var::Var;

/// Physical Volcano iterator for `CALL` procedures that return all their rows at once.
#[derive(Debug)]
pub struct ProcedureRows {
    args: CallArgs<Box<dyn BindingExpr>>,
    run: RowsFn,
    /// Pairs of `(position in the row, target_var)`.
    outputs: Vec<(usize, Var)>,
    rows: Vec<Vec<Value>>,
    cursor: usize,
}

impl ProcedureRows {
    pub fn new(
        args: CallArgs<Box<dyn BindingExpr>>,
        run: RowsFn,
        yield_vars: &[(String, Var)],
    ) -> Self {
        let outputs = args
            .procedure
            .columns
            .iter()
            .enumerate()
            .filter_map(|(i, column)| {
                let (_, var) = yield_vars.iter().find(|(name, _)| name == column.name)?;
                Some((i, var.clone()))
            })
            .collect();
        Self {
            args,
            run,
            outputs,
            rows: Vec::new(),
            cursor: 0,
        }
    }
}

impl BindingIter for ProcedureRows {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.cursor = 0;
        self.rows = (self.run)(ctx, &self.args.evaluate(ctx)?)?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        let Some(row) = self.rows.get(self.cursor) else {
            return Ok(false);
        };
        self.cursor += 1;
        for (i, var) in &self.outputs {
            ctx.binding.set(var, row[*i].clone());
        }
        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for (_, var) in &self.outputs {
            ctx.binding.set(var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("Procedure").with_details(self.args.procedure.name.to_string())
    }
}
