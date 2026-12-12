use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::var::Var;
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};

#[derive(Debug)]
pub struct NodeScan {
    node_name: BPlusTree<15>,
    var: Var,
    assigned: bool,
    iter: Option<BptIter<15>>,
    estimate: Option<PlanEstimate>,
}

impl NodeScan {
    pub fn new(node_name: BPlusTree<15>, var: Var, assigned: bool) -> Self {
        Self {
            node_name,
            var,
            assigned,
            iter: None,
            estimate: None,
        }
    }

    pub fn with_estimate(
        node_name: BPlusTree<15>,
        var: Var,
        assigned: bool,
        estimate: PlanEstimate,
    ) -> Self {
        Self {
            node_name,
            var,
            assigned,
            iter: None,
            estimate: Some(estimate),
        }
    }
}

impl BindingIdIter for NodeScan {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;

        let (min, max) = if self.assigned {
            let node_bytes = ctx.binding_id.read_bytes::<6>(self.var.binding_id_pos);
            let mut min = [0u8; 15];
            let mut max = [0xFFu8; 15];
            min[0..6].copy_from_slice(&node_bytes);
            max[0..6].copy_from_slice(&node_bytes);
            (Record::new(min), Record::new(max))
        } else {
            (Record::zero(), Record::max_value())
        };

        self.iter = Some(self.node_name.get_range(&min, &max)?);
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        ctx.check_interrupted()?;
        if let Some(it) = &mut self.iter
            && let Some(rec_res) = it.next()
        {
            let rec = rec_res?;
            if !self.assigned {
                let node_bytes: &[u8; 6] = rec[0..6].try_into().unwrap();
                ctx.binding_id
                    .write_bytes::<6>(self.var.binding_id_pos, node_bytes);
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if !self.assigned {
            ctx.binding_id.fill_zeros(self.var.binding_id_pos, 6);
        }
    }

    fn explain(&self) -> PlanNode {
        let mode = if self.assigned { "in" } else { "out" };
        PlanNode::new("NodeScan")
            .with_details(format!("node_name: {} [{}]", self.var, mode))
            .with_kind(OperatorKind::NodeScan)
            .with_estimate(self.estimate)
    }
}
