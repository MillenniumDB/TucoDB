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
}

impl BGPIter {
    pub fn new(child: Box<dyn BindingIdIter>, vars: Vec<Var>) -> Self {
        Self { child, vars }
    }
}

impl BindingIter for BGPIter {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.child.next(ctx)? {
            let gid = ctx.graph_id;
            for var in &self.vars {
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
                    _ => {}
                }
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
        for var in &self.vars {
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
