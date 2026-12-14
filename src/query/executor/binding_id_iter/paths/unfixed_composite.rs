use crate::catalog::ids::{LabelId, NodeId};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::FxHashSet;
use crate::query::executor::binding_id_iter::paths::automaton::RpqDfa;
use crate::query::executor::binding_id_iter::paths::index_provider::{
    AllNodesIter, PathIndexProvider, StartNodeIter,
};
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::var::Var;

#[derive(Debug)]
enum SeedSource {
    /// Non-nullable DFA: only nodes incident to at least one start-state transition can match.
    Transitions {
        transitions: Vec<(LabelId, bool)>,
        idx: usize,
        iter: Option<StartNodeIter>,
        visited: FxHashSet<u64>,
    },
    /// Nullable DFA (`dfa.is_final_state[start]`): every node in the graph matches at length 0.
    AllNodes { iter: Option<AllNodesIter> },
}

/// Lazy Volcano wrapper for RPQs where neither endpoint is bound yet (`(?a)=[RPQ]=>(?b)` or
/// `(?a)=[RPQ]=>(?a)`).
///
/// Mirrors C++ `Paths::UnfixedComposite`:
/// - When the DFA does not accept the empty string, streams distinct candidate starting nodes
///   directly from the B+Tree indexes of the DFA's start-state transitions (avoiding a full scan of
///   unrelated nodes in `node_name`).
/// - When the DFA accepts the empty string, streams nodes lazily from `node_name`.
/// - For each candidate start node, binds `start_var` into `BindingId` and drives `child_iter`
///   (`Check` when `start == end`, `Enum` otherwise).
#[derive(Debug)]
pub struct UnfixedComposite {
    provider: PathIndexProvider,
    start_var: Var,
    end_var: Var,
    path_var: Option<Var>,
    seed: SeedSource,
    child_iter: Box<dyn BindingIdIter>,
    has_active_child: bool,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl UnfixedComposite {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: &RpqDfa,
        start_var: Var,
        end_var: Var,
        path_var: Option<Var>,
        child_iter: Box<dyn BindingIdIter>,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let seed = if dfa.is_final_state[dfa.start_state as usize] {
            SeedSource::AllNodes { iter: None }
        } else {
            let mut seen = FxHashSet::default();
            let mut transitions = Vec::new();
            for t in &dfa.from_to_connections[dfa.start_state as usize] {
                let key = (t.label_id, t.inverse);
                if seen.insert(key) {
                    transitions.push(key);
                }
            }
            SeedSource::Transitions {
                transitions,
                idx: 0,
                iter: None,
                visited: FxHashSet::default(),
            }
        };

        Self {
            provider,
            start_var,
            end_var,
            path_var,
            seed,
            child_iter,
            has_active_child: false,
            description,
            estimate,
        }
    }

    fn next_seed_node(&mut self) -> Result<Option<u64>> {
        match &mut self.seed {
            SeedSource::AllNodes { iter } => {
                if iter.is_none() {
                    *iter = Some(self.provider.all_nodes()?);
                }
                iter.as_mut().unwrap().next_node()
            }
            SeedSource::Transitions {
                transitions,
                idx,
                iter,
                visited,
            } => {
                let single_transition = transitions.len() <= 1;
                loop {
                    if iter.is_none() {
                        if *idx >= transitions.len() {
                            return Ok(None);
                        }
                        let (lid, inv) = transitions[*idx];
                        *iter = Some(self.provider.start_nodes(lid, inv)?);
                    }
                    if let Some(node_id) = iter.as_mut().unwrap().next_node()? {
                        // Single-transition StartNodeIter already deduplicates sorted nodes in O(1).
                        if single_transition || visited.insert(node_id) {
                            return Ok(Some(node_id));
                        }
                    } else {
                        *iter = None;
                        *idx += 1;
                    }
                }
            }
        }
    }
}

impl BindingIdIter for UnfixedComposite {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.has_active_child = false;
        match &mut self.seed {
            SeedSource::AllNodes { iter } => *iter = None,
            SeedSource::Transitions {
                idx,
                iter,
                visited,
                ..
            } => {
                *idx = 0;
                *iter = None;
                visited.clear();
            }
        }

        if let Some(node_id) = self.next_seed_node()? {
            let b6 = NodeId::new(node_id, ctx.graph_id).to_6_bytes();
            ctx.binding_id
                .write_bytes::<6>(self.start_var.binding_id_pos, &b6);
            self.child_iter.begin(ctx)?;
            self.has_active_child = true;
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        while self.has_active_child {
            ctx.check_interrupted()?;
            if self.child_iter.next(ctx)? {
                return Ok(true);
            }
            if let Some(node_id) = self.next_seed_node()? {
                let b6 = NodeId::new(node_id, ctx.graph_id).to_6_bytes();
                ctx.binding_id
                    .write_bytes::<6>(self.start_var.binding_id_pos, &b6);
                self.child_iter.begin(ctx)?;
            } else {
                self.has_active_child = false;
            }
        }
        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding_id.fill_zeros(self.start_var.binding_id_pos, 6);
        if self.end_var != self.start_var {
            ctx.binding_id.fill_zeros(self.end_var.binding_id_pos, 6);
        }
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, crate::catalog::Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let mode = match &self.seed {
            SeedSource::Transitions { .. } => "label-seeded",
            SeedSource::AllNodes { .. } => "all-nodes",
        };
        PlanNode::new("UnfixedComposite")
            .with_details(format!("{} [{}]", self.description, mode))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
            .with_child(self.child_iter.explain())
    }
}
