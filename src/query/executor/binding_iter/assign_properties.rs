use crate::catalog::Value;
use crate::catalog::ids::KeyId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_iter::BindingIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;
use crate::storage::bplus_tree::Record;

#[derive(Clone, Debug)]
pub struct PropertyRequest {
    pub object_var: Var,
    pub key_name: String,
    pub target_var: Var,
}

impl PropertyRequest {
    pub fn new(object_var: Var, key_name: impl Into<String>, target_var: Var) -> Self {
        Self {
            object_var,
            key_name: key_name.into(),
            target_var,
        }
    }
}

#[derive(Debug)]
pub struct AssignProperties {
    child: Box<dyn BindingIter>,
    requests: Vec<PropertyRequest>,
}

impl AssignProperties {
    pub fn new(child: Box<dyn BindingIter>, requests: Vec<PropertyRequest>) -> Self {
        Self { child, requests }
    }
}

impl BindingIter for AssignProperties {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        self.child.begin(ctx)
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if !self.child.next(ctx)? {
            return Ok(false);
        }

        for req in &self.requests {
            let key_id: KeyId = ctx.catalog.get_key_id(&req.key_name);
            if !key_id.is_valid() {
                ctx.binding.set(&req.target_var, Value::Null);
                continue;
            }

            let obj_val = ctx.binding.get(&req.object_var).clone();
            match obj_val {
                Value::Node(nid) => {
                    let mut min = [0u8; 19];
                    let mut max = [0xFFu8; 19];
                    min[0..6].copy_from_slice(&nid.to_6_bytes());
                    min[6..10].copy_from_slice(&key_id.to_4_bytes());
                    max[0..6].copy_from_slice(&nid.to_6_bytes());
                    max[6..10].copy_from_slice(&key_id.to_4_bytes());

                    let mut it = ctx
                        .catalog
                        .node_key_value
                        .get_range(&Record::new(min), &Record::new(max))?;
                    if let Some(rec_res) = it.next() {
                        let rec = rec_res?;
                        let val_rec = Record::<9>::from_slice(&rec[10..19]);
                        let val =
                            Value::from_record(&val_rec, |off| ctx.catalog.get_ext_bytes(off))?;
                        ctx.binding.set(&req.target_var, val);
                    } else {
                        ctx.binding.set(&req.target_var, Value::Null);
                    }
                }
                Value::Edge(eid) => {
                    let mut min = [0u8; 19];
                    let mut max = [0xFFu8; 19];
                    min[0..6].copy_from_slice(&eid.to_6_bytes());
                    min[6..10].copy_from_slice(&key_id.to_4_bytes());
                    max[0..6].copy_from_slice(&eid.to_6_bytes());
                    max[6..10].copy_from_slice(&key_id.to_4_bytes());

                    let mut it = ctx
                        .catalog
                        .edge_key_value
                        .get_range(&Record::new(min), &Record::new(max))?;
                    if let Some(rec_res) = it.next() {
                        let rec = rec_res?;
                        let val_rec = Record::<9>::from_slice(&rec[10..19]);
                        let val =
                            Value::from_record(&val_rec, |off| ctx.catalog.get_ext_bytes(off))?;
                        ctx.binding.set(&req.target_var, val);
                    } else {
                        ctx.binding.set(&req.target_var, Value::Null);
                    }
                }
                _ => {
                    ctx.binding.set(&req.target_var, Value::Null);
                }
            }
        }

        Ok(true)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        self.child.assign_nulls(ctx);
        for req in &self.requests {
            ctx.binding.set(&req.target_var, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let props: Vec<String> = self
            .requests
            .iter()
            .map(|r| {
                let default_name = format!("{}.{}", r.object_var.name, r.key_name);
                if r.target_var.name == default_name {
                    format!("{}.{}", r.object_var, r.key_name)
                } else {
                    format!("{}.{} -> {}", r.object_var, r.key_name, r.target_var)
                }
            })
            .collect();
        PlanNode::new("AssignProperties")
            .with_details(props.join(", "))
            .with_kind(OperatorKind::AssignProperties {
                property_count: self.requests.len(),
            })
            .with_child(self.child.explain())
    }
}
