use std::collections::VecDeque;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::automaton::{RpqDfa, SingleLabelClosure};
use crate::query::executor::binding_id_iter::paths::index_provider::{
    PathIndexProvider, PathNeighborIter,
};
use crate::query::executor::binding_id_iter::paths::path_store::{
    BidirBridge, ChainNode, NO_NODE, PathArena, PathStore,
};
use crate::query::executor::binding_id_iter::paths::visited_set::{
    NodeVisitedSet, ProductVisitedSet,
};
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;

#[inline]
fn resolve_endpoint(target: &VarOr<NodeId>, ctx: &ExecutionContext) -> u64 {
    match target {
        VarOr::Term(nid) => nid.id,
        VarOr::Var(v) => ctx.binding_id.read6(v.binding_id_pos),
    }
}

/// Specialized state-free lazy Volcano BFS enumerator for single-label transitive closures
/// (`:Label+`, `:Label*`, `^:Label+`, `^:Label*`) under `ANY` / `ANY SHORTEST WALKS`.
///
/// Compared to the general DFA enumerator:
/// - No `RpqDfa` transition table indirection (holds `(label_id, inverse)` directly).
/// - No `dfa_state` in `open` or `visited` — uses an adaptive 1-bit-per-node [`NodeVisitedSet`].
/// - Every newly discovered node is immediately a shortest-path solution (no `is_final_state`
///   or `reached_final` checks).
#[derive(Debug)]
pub struct SingleLabelAnyWalksEnum<const MATERIALIZE_PATH: bool> {
    provider: PathIndexProvider,
    slc: SingleLabelClosure,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,

    open_idx: VecDeque<u32>,
    open_nodes: VecDeque<u64>,
    visited: NodeVisitedSet,
    first_next: bool,
    neighbor_iter: Option<PathNeighborIter>,
}

impl<const MATERIALIZE_PATH: bool> SingleLabelAnyWalksEnum<MATERIALIZE_PATH> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        slc: SingleLabelClosure,
        start: VarOr<NodeId>,
        end: Var,
        path_var: Option<Var>,
        reversed: bool,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let upper = provider.node_id_upper_bound();
        Self {
            provider,
            slc,
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            open_idx: VecDeque::new(),
            open_nodes: VecDeque::new(),
            visited: NodeVisitedSet::new(upper),
            first_next: false,
            neighbor_iter: None,
        }
    }

    #[inline]
    fn write_end_and_path_id(&self, reached_id: u64, state_idx: u32, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(reached_id, ctx.graph_id).to_6_bytes();
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);

        if MATERIALIZE_PATH && let Some(pv) = &self.path_var {
            if let PathArena::Chain { active_idx, .. } = ctx.path_store.slot_mut(pv.id) {
                *active_idx = state_idx;
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl<const MATERIALIZE_PATH: bool> BindingIdIter for SingleLabelAnyWalksEnum<MATERIALIZE_PATH> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.open_idx.clear();
        self.open_nodes.clear();
        self.visited.reset(self.provider.node_id_upper_bound());
        self.neighbor_iter = None;
        self.first_next = true;

        let start_node_id = resolve_endpoint(&self.start, ctx);
        // For `:L*` (`nullable`), mark start visited at hop 0; for `:L+`, leave start unmarked
        // so cycles returning to `start_node_id` are still discovered at their shortest length.
        if self.slc.nullable {
            self.visited.insert(start_node_id);
        }

        if MATERIALIZE_PATH {
            let slot = self.path_var.as_ref().expect("path_var required").id;
            ctx.path_store.reset_chain(slot, self.reversed);
            if let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) {
                nodes.push(ChainNode::root(start_node_id, 0));
            }
            self.open_idx.push_back(0);
        } else {
            self.open_nodes.push_back(start_node_id);
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.first_next {
            self.first_next = false;
            if self.slc.nullable {
                let start_node_id = if MATERIALIZE_PATH {
                    let Some(&root_idx) = self.open_idx.front() else {
                        return Ok(false);
                    };
                    let slot = self.path_var.as_ref().unwrap().id;
                    match ctx.path_store.slot_mut(slot) {
                        PathArena::Chain { nodes, .. } => nodes[root_idx as usize].node_id(),
                        _ => unreachable!(),
                    }
                } else {
                    let Some(&nid) = self.open_nodes.front() else {
                        return Ok(false);
                    };
                    nid
                };

                if !self.provider.node_exists(start_node_id)? {
                    self.open_idx.clear();
                    self.open_nodes.clear();
                    return Ok(false);
                }
                self.write_end_and_path_id(start_node_id, 0, ctx);
                return Ok(true);
            }
        }

        loop {
            ctx.check_interrupted()?;

            let (cur_idx, cur_node_id) = if MATERIALIZE_PATH {
                let Some(&idx) = self.open_idx.front() else {
                    return Ok(false);
                };
                let slot = self.path_var.as_ref().unwrap().id;
                let nid = match ctx.path_store.slot_mut(slot) {
                    PathArena::Chain { nodes, .. } => nodes[idx as usize].node_id(),
                    _ => unreachable!(),
                };
                (idx, nid)
            } else {
                let Some(&nid) = self.open_nodes.front() else {
                    return Ok(false);
                };
                (NO_NODE, nid)
            };

            if self.neighbor_iter.is_none() {
                self.neighbor_iter = Some(self.provider.neighbors(
                    cur_node_id,
                    self.slc.label_id,
                    self.slc.inverse,
                )?);
            }

            let mut found: Option<(u64, u32)> = None;
            if let Some(iter) = self.neighbor_iter.as_mut() {
                if MATERIALIZE_PATH {
                    let slot = self.path_var.as_ref().unwrap().id;
                    let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) else {
                        unreachable!()
                    };
                    while let Some((v, edge_id)) = iter.next_distinct_node()? {
                        if self.visited.insert(v) {
                            let next_idx = nodes.len() as u32;
                            nodes.push(ChainNode::new(
                                v,
                                edge_id,
                                self.slc.label_id,
                                self.slc.inverse,
                                0,
                                cur_idx,
                            ));
                            self.open_idx.push_back(next_idx);
                            found = Some((v, next_idx));
                            break;
                        }
                    }
                } else {
                    while let Some((v, _)) = iter.next_distinct_node()? {
                        if self.visited.insert(v) {
                            self.open_nodes.push_back(v);
                            found = Some((v, NO_NODE));
                            break;
                        }
                    }
                }
            }

            if let Some((reached_id, idx)) = found {
                self.write_end_and_path_id(reached_id, idx, ctx);
                return Ok(true);
            }

            self.neighbor_iter = None;
            if MATERIALIZE_PATH {
                self.open_idx.pop_front();
            } else {
                self.open_nodes.pop_front();
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding_id.fill_zeros(self.end.binding_id_pos, 6);
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let dir = if self.reversed { "reverse" } else { "forward" };
        let name = if MATERIALIZE_PATH {
            "PathBfsEnum"
        } else {
            "PathBfsEnumEndpoint"
        };
        PlanNode::new(name)
            .with_details(format!("{} [{}, single-label]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}

/// Lazy Volcano BFS enumerator for `ANY` / `ANY SHORTEST` walks with one bound endpoint (`start`)
/// and one unbound endpoint (`end`).
///
/// - Pauses mid-B+Tree scan and resumes on the next `next()` call (`LIMIT k` short-circuits immediately).
/// - Uses adaptive dense-bitset [`ProductVisitedSet`] / [`NodeVisitedSet`] for cache-resident BFS.
/// - Compile-time `MULTIPLE_FINAL == false` skips `reached_final` because the DFA has a single
///   accepting state and `visited` already guarantees each `(node, final_state)` is hit once.
/// - Compile-time `MATERIALIZE_PATH == false` allocates no path arena at all (endpoint-only BFS).
#[derive(Debug)]
pub struct AnyWalksBfsEnum<const MULTIPLE_FINAL: bool, const MATERIALIZE_PATH: bool> {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,

    open_idx: VecDeque<u32>,
    open_nodes: VecDeque<(u64, u32)>,
    visited: ProductVisitedSet,
    reached_final: NodeVisitedSet,
    first_next: bool,
    current_transition: usize,
    neighbor_iter: Option<PathNeighborIter>,
}

impl<const MULTIPLE_FINAL: bool, const MATERIALIZE_PATH: bool>
    AnyWalksBfsEnum<MULTIPLE_FINAL, MATERIALIZE_PATH>
{
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: Var,
        path_var: Option<Var>,
        reversed: bool,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let upper = provider.node_id_upper_bound();
        let num_states = dfa.total_states;
        Self {
            provider,
            dfa,
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            open_idx: VecDeque::new(),
            open_nodes: VecDeque::new(),
            visited: ProductVisitedSet::new(upper, num_states),
            reached_final: NodeVisitedSet::new(upper),
            first_next: false,
            current_transition: 0,
            neighbor_iter: None,
        }
    }

    #[inline]
    fn write_end_and_path_id(&self, reached_id: u64, state_idx: u32, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(reached_id, ctx.graph_id).to_6_bytes();
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);

        if MATERIALIZE_PATH && let Some(pv) = &self.path_var {
            if let PathArena::Chain { active_idx, .. } = ctx.path_store.slot_mut(pv.id) {
                *active_idx = state_idx;
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl<const MULTIPLE_FINAL: bool, const MATERIALIZE_PATH: bool> BindingIdIter
    for AnyWalksBfsEnum<MULTIPLE_FINAL, MATERIALIZE_PATH>
{
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        let upper = self.provider.node_id_upper_bound();
        self.open_idx.clear();
        self.open_nodes.clear();
        self.visited.reset(upper);
        if MULTIPLE_FINAL {
            self.reached_final.reset(upper);
        }
        self.neighbor_iter = None;
        self.current_transition = 0;
        self.first_next = true;

        let start_node_id = resolve_endpoint(&self.start, ctx);
        self.visited.insert((start_node_id, self.dfa.start_state));

        if MATERIALIZE_PATH {
            let slot = self.path_var.as_ref().expect("path_var required").id;
            ctx.path_store.reset_chain(slot, self.reversed);
            if let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) {
                nodes.push(ChainNode::root(start_node_id, self.dfa.start_state));
            }
            self.open_idx.push_back(0);
        } else {
            self.open_nodes.push_back((start_node_id, self.dfa.start_state));
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.first_next {
            self.first_next = false;
            let start_node_id = if MATERIALIZE_PATH {
                let Some(&root_idx) = self.open_idx.front() else {
                    return Ok(false);
                };
                let slot = self.path_var.as_ref().unwrap().id;
                match ctx.path_store.slot_mut(slot) {
                    PathArena::Chain { nodes, .. } => nodes[root_idx as usize].node_id(),
                    _ => unreachable!(),
                }
            } else {
                let Some(&(nid, _)) = self.open_nodes.front() else {
                    return Ok(false);
                };
                nid
            };

            // Only nullable DFAs need a `node_name` existence check (non-nullable DFAs naturally
            // produce 0 neighbors for a nonexistent node without an extra B+Tree lookup).
            if self.dfa.is_final_state[self.dfa.start_state as usize] {
                if !self.provider.node_exists(start_node_id)? {
                    self.open_idx.clear();
                    self.open_nodes.clear();
                    return Ok(false);
                }
                if MULTIPLE_FINAL {
                    self.reached_final.insert(start_node_id);
                }
                self.write_end_and_path_id(start_node_id, 0, ctx);
                return Ok(true);
            }
        }

        loop {
            ctx.check_interrupted()?;

            let (cur_idx, cur_node_id, cur_dfa_state) = if MATERIALIZE_PATH {
                let Some(&idx) = self.open_idx.front() else {
                    return Ok(false);
                };
                let slot = self.path_var.as_ref().unwrap().id;
                let entry = match ctx.path_store.slot_mut(slot) {
                    PathArena::Chain { nodes, .. } => nodes[idx as usize],
                    _ => unreachable!(),
                };
                (idx, entry.node_id(), entry.dfa_state())
            } else {
                let Some(&(nid, st)) = self.open_nodes.front() else {
                    return Ok(false);
                };
                (NO_NODE, nid, st)
            };

            let transitions = &self.dfa.from_to_connections[cur_dfa_state as usize];

            loop {
                if self.neighbor_iter.is_none() {
                    if self.current_transition >= transitions.len() {
                        if MATERIALIZE_PATH {
                            self.open_idx.pop_front();
                        } else {
                            self.open_nodes.pop_front();
                        }
                        self.current_transition = 0;
                        break;
                    }
                    let t = transitions[self.current_transition];
                    self.neighbor_iter =
                        Some(self.provider.neighbors(cur_node_id, t.label_id, t.inverse)?);
                }

                let t = transitions[self.current_transition];
                let mut found: Option<(u64, u32)> = None;

                if let Some(iter) = self.neighbor_iter.as_mut() {
                    if MATERIALIZE_PATH {
                        let slot = self.path_var.as_ref().unwrap().id;
                        let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) else {
                            unreachable!()
                        };
                        let target_is_final = self.dfa.is_final_state[t.to as usize];
                        while let Some((v, edge_id)) = iter.next_distinct_node()? {
                            if self.visited.insert((v, t.to)) {
                                let next_idx = nodes.len() as u32;
                                nodes.push(ChainNode::new(
                                    v, edge_id, t.label_id, t.inverse, t.to, cur_idx,
                                ));
                                self.open_idx.push_back(next_idx);

                                if target_is_final && (!MULTIPLE_FINAL || self.reached_final.insert(v))
                                {
                                    found = Some((v, next_idx));
                                    break;
                                }
                            }
                        }
                    } else {
                        let target_is_final = self.dfa.is_final_state[t.to as usize];
                        while let Some((v, _)) = iter.next_distinct_node()? {
                            if self.visited.insert((v, t.to)) {
                                self.open_nodes.push_back((v, t.to));
                                if target_is_final && (!MULTIPLE_FINAL || self.reached_final.insert(v))
                                {
                                    found = Some((v, NO_NODE));
                                    break;
                                }
                            }
                        }
                    }
                }

                if let Some((reached_id, idx)) = found {
                    self.write_end_and_path_id(reached_id, idx, ctx);
                    return Ok(true);
                }

                self.neighbor_iter = None;
                self.current_transition += 1;
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        ctx.binding_id.fill_zeros(self.end.binding_id_pos, 6);
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let dir = if self.reversed { "reverse" } else { "forward" };
        let name = if MATERIALIZE_PATH {
            "PathBfsEnum"
        } else {
            "PathBfsEnumEndpoint"
        };
        PlanNode::new(name)
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}

/// Bidirectional product-graph BFS checker for `ANY` / `ANY SHORTEST` walks when both `start` and
/// `end` endpoints are bound.
///
/// Optimizations:
/// - Adaptive dense-bitset [`ProductVisitedSet`] / [`NodeVisitedSet`] with dirty-word clearing.
/// - Single-label fast path (`:L+`, `:L*`, `^:L+`, `^:L*`) eliminating DFA state tracking.
/// - Edge-work-balanced frontier selection (`edges_scanned + frontier_len`) to resist power-law hubs.
/// - Sorted-frontier B+Tree leapfrog seeking ([`SortedLabelCursor`]) for leaf-page locality.
/// - Reusable scratch buffers across `begin()` calls (zero per-probe heap churn in joins).
#[derive(Debug)]
pub struct AnyWalksBfsCheck {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    single_label: Option<SingleLabelClosure>,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,
    done: bool,

    // Reusable scratch buffers across `begin()` calls.
    fwd_visited: ProductVisitedSet,
    bwd_visited: ProductVisitedSet,
    fwd_nodes: NodeVisitedSet,
    bwd_nodes: NodeVisitedSet,
    fwd_frontier_idx: Vec<u32>,
    bwd_frontier_idx: Vec<u32>,
    next_frontier_idx: Vec<u32>,
    fwd_frontier_st: Vec<(u64, u32)>,
    bwd_frontier_st: Vec<(u64, u32)>,
    next_frontier_st: Vec<(u64, u32)>,
    fwd_frontier_u64: Vec<u64>,
    bwd_frontier_u64: Vec<u64>,
    next_frontier_u64: Vec<u64>,
}

impl AnyWalksBfsCheck {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: VarOr<NodeId>,
        path_var: Option<Var>,
        reversed: bool,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let single_label = dfa.single_label_closure();
        let upper = provider.node_id_upper_bound();
        let num_states = dfa.total_states;
        Self {
            provider,
            dfa,
            single_label,
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            done: true,
            fwd_visited: ProductVisitedSet::new(upper, num_states),
            bwd_visited: ProductVisitedSet::new(upper, num_states),
            fwd_nodes: NodeVisitedSet::new(upper),
            bwd_nodes: NodeVisitedSet::new(upper),
            fwd_frontier_idx: Vec::new(),
            bwd_frontier_idx: Vec::new(),
            next_frontier_idx: Vec::new(),
            fwd_frontier_st: Vec::new(),
            bwd_frontier_st: Vec::new(),
            next_frontier_st: Vec::new(),
            fwd_frontier_u64: Vec::new(),
            bwd_frontier_u64: Vec::new(),
            next_frontier_u64: Vec::new(),
        }
    }

    // -------------------------------------------------------------------------
    // Single-Label Bidirectional Fast Path (`:L+`, `:L*`, `^:L+`, `^:L*`)
    // -------------------------------------------------------------------------

    fn run_single_label_with_path(
        &mut self,
        slc: SingleLabelClosure,
        start_id: u64,
        end_id: u64,
        slot: usize,
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        if slc.nullable && start_id == end_id {
            if !self.provider.node_exists(start_id)? {
                return Ok(false);
            }
            ctx.path_store.reset_bidirectional(slot, self.reversed);
            if let PathArena::Bidirectional {
                fwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            {
                fwd.push(ChainNode::root(start_id, 0));
                *meet_fwd = 0;
                *meet_bwd = NO_NODE;
                *bridge = None;
            }
            return Ok(true);
        }

        let upper = self.provider.node_id_upper_bound();
        ctx.path_store.reset_bidirectional(slot, self.reversed);
        self.fwd_nodes.reset(upper);
        self.bwd_nodes.reset(upper);
        self.fwd_frontier_idx.clear();
        self.bwd_frontier_idx.clear();

        {
            let PathArena::Bidirectional { fwd, bwd, .. } = ctx.path_store.slot_mut(slot) else {
                unreachable!()
            };
            fwd.push(ChainNode::root(start_id, 0));
            self.fwd_nodes.insert(start_id);
            self.fwd_frontier_idx.push(0);

            bwd.push(ChainNode::root(end_id, 0));
            self.bwd_nodes.insert(end_id);
            self.bwd_frontier_idx.push(0);
        }

        let mut fwd_work: u64 = 0;
        let mut bwd_work: u64 = 0;

        while !self.fwd_frontier_idx.is_empty() && !self.bwd_frontier_idx.is_empty() {
            ctx.check_interrupted()?;

            let PathArena::Bidirectional {
                fwd,
                bwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            else {
                unreachable!()
            };

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_idx.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_idx.len() as u64);

            if expand_fwd {
                self.next_frontier_idx.clear();
                if self.fwd_frontier_idx.len() == 1 {
                    let u_idx = self.fwd_frontier_idx[0];
                    let u = fwd[u_idx as usize].node_id();
                    let mut iter = self.provider.neighbors(u, slc.label_id, slc.inverse)?;
                    while let Some((v, edge_id)) = iter.next_distinct_node()? {
                        fwd_work += 1;
                        if self.bwd_nodes.contains(v) {
                            let bwd_idx = bwd
                                .iter()
                                .rposition(|e| e.node_id() == v)
                                .expect("bwd_nodes state must exist in bwd arena")
                                as u32;
                            *meet_fwd = u_idx;
                            *meet_bwd = bwd_idx;
                            *bridge = Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                            return Ok(true);
                        }
                        if self.fwd_nodes.insert(v) {
                            let new_idx = fwd.len() as u32;
                            fwd.push(ChainNode::new(
                                v,
                                edge_id,
                                slc.label_id,
                                slc.inverse,
                                0,
                                u_idx,
                            ));
                            self.next_frontier_idx.push(new_idx);
                        }
                    }
                } else {
                    self.fwd_frontier_idx
                        .sort_unstable_by_key(|&idx| fwd[idx as usize].node_id());
                    let first_u = fwd[*self.fwd_frontier_idx.first().unwrap() as usize].node_id();
                    let last_u = fwd[*self.fwd_frontier_idx.last().unwrap() as usize].node_id();
                    let mut cursor = self.provider.sorted_label_cursor(
                        slc.label_id,
                        slc.inverse,
                        first_u,
                        last_u,
                    )?;
                    for &u_idx in &self.fwd_frontier_idx {
                        let u = fwd[u_idx as usize].node_id();
                        cursor.seek_node(u)?;
                        while let Some((v, edge_id)) = cursor.next_distinct_node()? {
                            fwd_work += 1;
                            if self.bwd_nodes.contains(v) {
                                let bwd_idx = bwd
                                    .iter()
                                    .rposition(|e| e.node_id() == v)
                                    .expect("bwd_nodes state must exist in bwd arena")
                                    as u32;
                                *meet_fwd = u_idx;
                                *meet_bwd = bwd_idx;
                                *bridge =
                                    Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                                return Ok(true);
                            }
                            if self.fwd_nodes.insert(v) {
                                let new_idx = fwd.len() as u32;
                                fwd.push(ChainNode::new(
                                    v,
                                    edge_id,
                                    slc.label_id,
                                    slc.inverse,
                                    0,
                                    u_idx,
                                ));
                                self.next_frontier_idx.push(new_idx);
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.fwd_frontier_idx, &mut self.next_frontier_idx);
            } else {
                self.next_frontier_idx.clear();
                let bwd_inv = !slc.inverse;
                if self.bwd_frontier_idx.len() == 1 {
                    let u_idx = self.bwd_frontier_idx[0];
                    let u = bwd[u_idx as usize].node_id();
                    let mut iter = self.provider.neighbors(u, slc.label_id, bwd_inv)?;
                    while let Some((v, edge_id)) = iter.next_distinct_node()? {
                        bwd_work += 1;
                        if self.fwd_nodes.contains(v) {
                            let fwd_idx = fwd
                                .iter()
                                .rposition(|e| e.node_id() == v)
                                .expect("fwd_nodes state must exist in fwd arena")
                                as u32;
                            *meet_fwd = fwd_idx;
                            *meet_bwd = u_idx;
                            *bridge = Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                            return Ok(true);
                        }
                        if self.bwd_nodes.insert(v) {
                            let new_idx = bwd.len() as u32;
                            bwd.push(ChainNode::new(
                                v,
                                edge_id,
                                slc.label_id,
                                bwd_inv,
                                0,
                                u_idx,
                            ));
                            self.next_frontier_idx.push(new_idx);
                        }
                    }
                } else {
                    self.bwd_frontier_idx
                        .sort_unstable_by_key(|&idx| bwd[idx as usize].node_id());
                    let first_u = bwd[*self.bwd_frontier_idx.first().unwrap() as usize].node_id();
                    let last_u = bwd[*self.bwd_frontier_idx.last().unwrap() as usize].node_id();
                    let mut cursor = self.provider.sorted_label_cursor(
                        slc.label_id,
                        bwd_inv,
                        first_u,
                        last_u,
                    )?;
                    for &u_idx in &self.bwd_frontier_idx {
                        let u = bwd[u_idx as usize].node_id();
                        cursor.seek_node(u)?;
                        while let Some((v, edge_id)) = cursor.next_distinct_node()? {
                            bwd_work += 1;
                            if self.fwd_nodes.contains(v) {
                                let fwd_idx = fwd
                                    .iter()
                                    .rposition(|e| e.node_id() == v)
                                    .expect("fwd_nodes state must exist in fwd arena")
                                    as u32;
                                *meet_fwd = fwd_idx;
                                *meet_bwd = u_idx;
                                *bridge =
                                    Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                                return Ok(true);
                            }
                            if self.bwd_nodes.insert(v) {
                                let new_idx = bwd.len() as u32;
                                bwd.push(ChainNode::new(
                                    v,
                                    edge_id,
                                    slc.label_id,
                                    bwd_inv,
                                    0,
                                    u_idx,
                                ));
                                self.next_frontier_idx.push(new_idx);
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.bwd_frontier_idx, &mut self.next_frontier_idx);
            }
        }

        Ok(false)
    }

    fn run_single_label_reachability_only(
        &mut self,
        slc: SingleLabelClosure,
        start_id: u64,
        end_id: u64,
        ctx: &ExecutionContext,
    ) -> Result<bool> {
        if slc.nullable && start_id == end_id {
            return self.provider.node_exists(start_id);
        }

        let upper = self.provider.node_id_upper_bound();
        self.fwd_nodes.reset(upper);
        self.bwd_nodes.reset(upper);
        self.fwd_frontier_u64.clear();
        self.bwd_frontier_u64.clear();

        self.fwd_nodes.insert(start_id);
        self.fwd_frontier_u64.push(start_id);
        self.bwd_nodes.insert(end_id);
        self.bwd_frontier_u64.push(end_id);

        let mut fwd_work: u64 = 0;
        let mut bwd_work: u64 = 0;

        while !self.fwd_frontier_u64.is_empty() && !self.bwd_frontier_u64.is_empty() {
            ctx.check_interrupted()?;

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_u64.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_u64.len() as u64);

            if expand_fwd {
                self.next_frontier_u64.clear();
                if self.fwd_frontier_u64.len() == 1 {
                    let u = self.fwd_frontier_u64[0];
                    let mut iter = self.provider.neighbors(u, slc.label_id, slc.inverse)?;
                    while let Some((v, _)) = iter.next_distinct_node()? {
                        fwd_work += 1;
                        if self.bwd_nodes.contains(v) {
                            return Ok(true);
                        }
                        if self.fwd_nodes.insert(v) {
                            self.next_frontier_u64.push(v);
                        }
                    }
                } else {
                    self.fwd_frontier_u64.sort_unstable();
                    let first_u = *self.fwd_frontier_u64.first().unwrap();
                    let last_u = *self.fwd_frontier_u64.last().unwrap();
                    let mut cursor = self.provider.sorted_label_cursor(
                        slc.label_id,
                        slc.inverse,
                        first_u,
                        last_u,
                    )?;
                    for &u in &self.fwd_frontier_u64 {
                        cursor.seek_node(u)?;
                        while let Some((v, _)) = cursor.next_distinct_node()? {
                            fwd_work += 1;
                            if self.bwd_nodes.contains(v) {
                                return Ok(true);
                            }
                            if self.fwd_nodes.insert(v) {
                                self.next_frontier_u64.push(v);
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.fwd_frontier_u64, &mut self.next_frontier_u64);
            } else {
                self.next_frontier_u64.clear();
                let bwd_inv = !slc.inverse;
                if self.bwd_frontier_u64.len() == 1 {
                    let u = self.bwd_frontier_u64[0];
                    let mut iter = self.provider.neighbors(u, slc.label_id, bwd_inv)?;
                    while let Some((v, _)) = iter.next_distinct_node()? {
                        bwd_work += 1;
                        if self.fwd_nodes.contains(v) {
                            return Ok(true);
                        }
                        if self.bwd_nodes.insert(v) {
                            self.next_frontier_u64.push(v);
                        }
                    }
                } else {
                    self.bwd_frontier_u64.sort_unstable();
                    let first_u = *self.bwd_frontier_u64.first().unwrap();
                    let last_u = *self.bwd_frontier_u64.last().unwrap();
                    let mut cursor = self.provider.sorted_label_cursor(
                        slc.label_id,
                        bwd_inv,
                        first_u,
                        last_u,
                    )?;
                    for &u in &self.bwd_frontier_u64 {
                        cursor.seek_node(u)?;
                        while let Some((v, _)) = cursor.next_distinct_node()? {
                            bwd_work += 1;
                            if self.fwd_nodes.contains(v) {
                                return Ok(true);
                            }
                            if self.bwd_nodes.insert(v) {
                                self.next_frontier_u64.push(v);
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.bwd_frontier_u64, &mut self.next_frontier_u64);
            }
        }

        Ok(false)
    }

    // -------------------------------------------------------------------------
    // General Multi-State DFA Bidirectional Path
    // -------------------------------------------------------------------------

    fn run_bidirectional_with_path(
        &mut self,
        start_id: u64,
        end_id: u64,
        slot: usize,
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        let start_is_final = self.dfa.is_final_state[self.dfa.start_state as usize];
        if start_is_final && start_id == end_id {
            if !self.provider.node_exists(start_id)? {
                return Ok(false);
            }
            ctx.path_store.reset_bidirectional(slot, self.reversed);
            if let PathArena::Bidirectional {
                fwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            {
                fwd.push(ChainNode::root(start_id, self.dfa.start_state));
                *meet_fwd = 0;
                *meet_bwd = NO_NODE;
                *bridge = None;
            }
            return Ok(true);
        }

        let upper = self.provider.node_id_upper_bound();
        ctx.path_store.reset_bidirectional(slot, self.reversed);
        self.fwd_visited.reset(upper);
        self.bwd_visited.reset(upper);
        self.fwd_frontier_idx.clear();
        self.bwd_frontier_idx.clear();

        {
            let PathArena::Bidirectional { fwd, bwd, .. } = ctx.path_store.slot_mut(slot) else {
                unreachable!()
            };

            fwd.push(ChainNode::root(start_id, self.dfa.start_state));
            self.fwd_visited.insert((start_id, self.dfa.start_state));
            self.fwd_frontier_idx.push(0);

            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    let s = s as u32;
                    let idx = bwd.len() as u32;
                    bwd.push(ChainNode::root(end_id, s));
                    self.bwd_visited.insert((end_id, s));
                    self.bwd_frontier_idx.push(idx);
                }
            }
        }

        let mut fwd_work: u64 = 0;
        let mut bwd_work: u64 = 0;

        while !self.fwd_frontier_idx.is_empty() && !self.bwd_frontier_idx.is_empty() {
            ctx.check_interrupted()?;

            let PathArena::Bidirectional {
                fwd,
                bwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            else {
                unreachable!()
            };

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_idx.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_idx.len() as u64);

            if expand_fwd {
                self.next_frontier_idx.clear();
                if self.fwd_frontier_idx.len() >= 2 {
                    self.fwd_frontier_idx.sort_unstable_by_key(|&idx| {
                        let e = fwd[idx as usize];
                        (e.dfa_state(), e.node_id())
                    });
                }

                let mut pos = 0;
                while pos < self.fwd_frontier_idx.len() {
                    let s = fwd[self.fwd_frontier_idx[pos] as usize].dfa_state();
                    let run_start = pos;
                    pos += 1;
                    while pos < self.fwd_frontier_idx.len()
                        && fwd[self.fwd_frontier_idx[pos] as usize].dfa_state() == s
                    {
                        pos += 1;
                    }
                    let run = &self.fwd_frontier_idx[run_start..pos];

                    for t in &self.dfa.from_to_connections[s as usize] {
                        if run.len() == 1 {
                            let u_idx = run[0];
                            let u = fwd[u_idx as usize].node_id();
                            let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                            while let Some((v, edge_id)) = iter.next_distinct_node()? {
                                fwd_work += 1;
                                let next_st = (v, t.to);
                                if self.bwd_visited.contains(next_st) {
                                    let bwd_idx = bwd
                                        .iter()
                                        .rposition(|e| e.node_id() == v && e.dfa_state() == t.to)
                                        .expect("bwd_visited state must exist in bwd arena")
                                        as u32;
                                    *meet_fwd = u_idx;
                                    *meet_bwd = bwd_idx;
                                    *bridge =
                                        Some(BidirBridge::new(edge_id, t.label_id, t.inverse));
                                    return Ok(true);
                                }
                                if self.fwd_visited.insert(next_st) {
                                    let new_idx = fwd.len() as u32;
                                    fwd.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, u_idx,
                                    ));
                                    self.next_frontier_idx.push(new_idx);
                                }
                            }
                        } else {
                            let first_u = fwd[run[0] as usize].node_id();
                            let last_u = fwd[run[run.len() - 1] as usize].node_id();
                            let mut cursor = self.provider.sorted_label_cursor(
                                t.label_id,
                                t.inverse,
                                first_u,
                                last_u,
                            )?;
                            for &u_idx in run {
                                let u = fwd[u_idx as usize].node_id();
                                cursor.seek_node(u)?;
                                while let Some((v, edge_id)) = cursor.next_distinct_node()? {
                                    fwd_work += 1;
                                    let next_st = (v, t.to);
                                    if self.bwd_visited.contains(next_st) {
                                        let bwd_idx = bwd
                                            .iter()
                                            .rposition(|e| {
                                                e.node_id() == v && e.dfa_state() == t.to
                                            })
                                            .expect("bwd_visited state must exist in bwd arena")
                                            as u32;
                                        *meet_fwd = u_idx;
                                        *meet_bwd = bwd_idx;
                                        *bridge =
                                            Some(BidirBridge::new(edge_id, t.label_id, t.inverse));
                                        return Ok(true);
                                    }
                                    if self.fwd_visited.insert(next_st) {
                                        let new_idx = fwd.len() as u32;
                                        fwd.push(ChainNode::new(
                                            v, edge_id, t.label_id, t.inverse, t.to, u_idx,
                                        ));
                                        self.next_frontier_idx.push(new_idx);
                                    }
                                }
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.fwd_frontier_idx, &mut self.next_frontier_idx);
            } else {
                self.next_frontier_idx.clear();
                if self.bwd_frontier_idx.len() >= 2 {
                    self.bwd_frontier_idx.sort_unstable_by_key(|&idx| {
                        let e = bwd[idx as usize];
                        (e.dfa_state(), e.node_id())
                    });
                }

                let mut pos = 0;
                while pos < self.bwd_frontier_idx.len() {
                    let s = bwd[self.bwd_frontier_idx[pos] as usize].dfa_state();
                    let run_start = pos;
                    pos += 1;
                    while pos < self.bwd_frontier_idx.len()
                        && bwd[self.bwd_frontier_idx[pos] as usize].dfa_state() == s
                    {
                        pos += 1;
                    }
                    let run = &self.bwd_frontier_idx[run_start..pos];

                    for t in &self.dfa.reverse_connections[s as usize] {
                        if run.len() == 1 {
                            let u_idx = run[0];
                            let u = bwd[u_idx as usize].node_id();
                            let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                            while let Some((v, edge_id)) = iter.next_distinct_node()? {
                                bwd_work += 1;
                                let next_st = (v, t.to);
                                if self.fwd_visited.contains(next_st) {
                                    let fwd_idx = fwd
                                        .iter()
                                        .rposition(|e| e.node_id() == v && e.dfa_state() == t.to)
                                        .expect("fwd_visited state must exist in fwd arena")
                                        as u32;
                                    *meet_fwd = fwd_idx;
                                    *meet_bwd = u_idx;
                                    // `t.inverse` is the backward direction from `u -> v`,
                                    // so the forward direction `v -> u` is `!t.inverse`.
                                    *bridge =
                                        Some(BidirBridge::new(edge_id, t.label_id, !t.inverse));
                                    return Ok(true);
                                }
                                if self.bwd_visited.insert(next_st) {
                                    let new_idx = bwd.len() as u32;
                                    bwd.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, u_idx,
                                    ));
                                    self.next_frontier_idx.push(new_idx);
                                }
                            }
                        } else {
                            let first_u = bwd[run[0] as usize].node_id();
                            let last_u = bwd[run[run.len() - 1] as usize].node_id();
                            let mut cursor = self.provider.sorted_label_cursor(
                                t.label_id,
                                t.inverse,
                                first_u,
                                last_u,
                            )?;
                            for &u_idx in run {
                                let u = bwd[u_idx as usize].node_id();
                                cursor.seek_node(u)?;
                                while let Some((v, edge_id)) = cursor.next_distinct_node()? {
                                    bwd_work += 1;
                                    let next_st = (v, t.to);
                                    if self.fwd_visited.contains(next_st) {
                                        let fwd_idx = fwd
                                            .iter()
                                            .rposition(|e| {
                                                e.node_id() == v && e.dfa_state() == t.to
                                            })
                                            .expect("fwd_visited state must exist in fwd arena")
                                            as u32;
                                        *meet_fwd = fwd_idx;
                                        *meet_bwd = u_idx;
                                        *bridge =
                                            Some(BidirBridge::new(edge_id, t.label_id, !t.inverse));
                                        return Ok(true);
                                    }
                                    if self.bwd_visited.insert(next_st) {
                                        let new_idx = bwd.len() as u32;
                                        bwd.push(ChainNode::new(
                                            v, edge_id, t.label_id, t.inverse, t.to, u_idx,
                                        ));
                                        self.next_frontier_idx.push(new_idx);
                                    }
                                }
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.bwd_frontier_idx, &mut self.next_frontier_idx);
            }
        }

        Ok(false)
    }

    fn run_bidirectional_reachability_only(
        &mut self,
        start_id: u64,
        end_id: u64,
        ctx: &ExecutionContext,
    ) -> Result<bool> {
        if self.dfa.is_final_state[self.dfa.start_state as usize] && start_id == end_id {
            return self.provider.node_exists(start_id);
        }

        let upper = self.provider.node_id_upper_bound();
        self.fwd_visited.reset(upper);
        self.bwd_visited.reset(upper);
        self.fwd_frontier_st.clear();
        self.bwd_frontier_st.clear();

        let start_st = (start_id, self.dfa.start_state);
        self.fwd_visited.insert(start_st);
        self.fwd_frontier_st.push(start_st);

        for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
            if is_acc {
                let st = (end_id, s as u32);
                self.bwd_visited.insert(st);
                self.bwd_frontier_st.push(st);
            }
        }

        let mut fwd_work: u64 = 0;
        let mut bwd_work: u64 = 0;

        while !self.fwd_frontier_st.is_empty() && !self.bwd_frontier_st.is_empty() {
            ctx.check_interrupted()?;

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_st.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_st.len() as u64);

            if expand_fwd {
                self.next_frontier_st.clear();
                if self.fwd_frontier_st.len() >= 2 {
                    self.fwd_frontier_st
                        .sort_unstable_by_key(|&(u, s)| (s, u));
                }

                let mut pos = 0;
                while pos < self.fwd_frontier_st.len() {
                    let s = self.fwd_frontier_st[pos].1;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.fwd_frontier_st.len() && self.fwd_frontier_st[pos].1 == s {
                        pos += 1;
                    }
                    let run = &self.fwd_frontier_st[run_start..pos];

                    for t in &self.dfa.from_to_connections[s as usize] {
                        if run.len() == 1 {
                            let mut iter = self.provider.neighbors(run[0].0, t.label_id, t.inverse)?;
                            while let Some((v, _)) = iter.next_distinct_node()? {
                                fwd_work += 1;
                                let next_st = (v, t.to);
                                if self.bwd_visited.contains(next_st) {
                                    return Ok(true);
                                }
                                if self.fwd_visited.insert(next_st) {
                                    self.next_frontier_st.push(next_st);
                                }
                            }
                        } else {
                            let first_u = run[0].0;
                            let last_u = run[run.len() - 1].0;
                            let mut cursor = self.provider.sorted_label_cursor(
                                t.label_id,
                                t.inverse,
                                first_u,
                                last_u,
                            )?;
                            for &(u, _) in run {
                                cursor.seek_node(u)?;
                                while let Some((v, _)) = cursor.next_distinct_node()? {
                                    fwd_work += 1;
                                    let next_st = (v, t.to);
                                    if self.bwd_visited.contains(next_st) {
                                        return Ok(true);
                                    }
                                    if self.fwd_visited.insert(next_st) {
                                        self.next_frontier_st.push(next_st);
                                    }
                                }
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.fwd_frontier_st, &mut self.next_frontier_st);
            } else {
                self.next_frontier_st.clear();
                if self.bwd_frontier_st.len() >= 2 {
                    self.bwd_frontier_st
                        .sort_unstable_by_key(|&(u, s)| (s, u));
                }

                let mut pos = 0;
                while pos < self.bwd_frontier_st.len() {
                    let s = self.bwd_frontier_st[pos].1;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.bwd_frontier_st.len() && self.bwd_frontier_st[pos].1 == s {
                        pos += 1;
                    }
                    let run = &self.bwd_frontier_st[run_start..pos];

                    for t in &self.dfa.reverse_connections[s as usize] {
                        if run.len() == 1 {
                            let mut iter = self.provider.neighbors(run[0].0, t.label_id, t.inverse)?;
                            while let Some((v, _)) = iter.next_distinct_node()? {
                                bwd_work += 1;
                                let next_st = (v, t.to);
                                if self.fwd_visited.contains(next_st) {
                                    return Ok(true);
                                }
                                if self.bwd_visited.insert(next_st) {
                                    self.next_frontier_st.push(next_st);
                                }
                            }
                        } else {
                            let first_u = run[0].0;
                            let last_u = run[run.len() - 1].0;
                            let mut cursor = self.provider.sorted_label_cursor(
                                t.label_id,
                                t.inverse,
                                first_u,
                                last_u,
                            )?;
                            for &(u, _) in run {
                                cursor.seek_node(u)?;
                                while let Some((v, _)) = cursor.next_distinct_node()? {
                                    bwd_work += 1;
                                    let next_st = (v, t.to);
                                    if self.fwd_visited.contains(next_st) {
                                        return Ok(true);
                                    }
                                    if self.bwd_visited.insert(next_st) {
                                        self.next_frontier_st.push(next_st);
                                    }
                                }
                            }
                        }
                    }
                }
                std::mem::swap(&mut self.bwd_frontier_st, &mut self.next_frontier_st);
            }
        }

        Ok(false)
    }
}

impl BindingIdIter for AnyWalksBfsCheck {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.done = false;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.done {
            return Ok(false);
        }
        self.done = true;

        let start_id = resolve_endpoint(&self.start, ctx);
        let end_id = resolve_endpoint(&self.end, ctx);

        if let Some(pv) = self.path_var.clone() {
            let found = if let Some(slc) = self.single_label {
                self.run_single_label_with_path(slc, start_id, end_id, pv.id, ctx)?
            } else {
                self.run_bidirectional_with_path(start_id, end_id, pv.id, ctx)?
            };
            if !found {
                return Ok(false);
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
            Ok(true)
        } else if let Some(slc) = self.single_label {
            self.run_single_label_reachability_only(slc, start_id, end_id, ctx)
        } else {
            self.run_bidirectional_reachability_only(start_id, end_id, ctx)
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let mode = if self.single_label.is_some() {
            "bidirectional, single-label"
        } else {
            "bidirectional"
        };
        PlanNode::new("PathBfsCheck")
            .with_details(format!("{} [{}]", self.description, mode))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
