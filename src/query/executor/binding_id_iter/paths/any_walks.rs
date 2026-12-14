use std::collections::{HashMap, HashSet, VecDeque};

use crate::catalog::Value;
use crate::catalog::ids::{LabelId, NodeId};
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::automaton::RpqDfa;
use crate::query::executor::binding_id_iter::paths::index_provider::{
    PathIndexProvider, PathNeighborIter,
};
use crate::query::executor::binding_id_iter::paths::path_store::{
    BidirBridge, ChainNode, NO_NODE, PathArena, PathStore,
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

/// Lazy Volcano BFS enumerator for `ANY` / `ANY SHORTEST` walks with one bound endpoint (`start`)
/// and one unbound endpoint (`end`).
///
/// - Pauses mid-B+Tree scan and resumes on the next `next()` call (`LIMIT k` short-circuits immediately).
/// - Compile-time `MULTIPLE_FINAL == false` skips the `reached_final` hash set because the DFA has
///   a single accepting state and `visited` already guarantees each `(node, final_state)` is hit once.
/// - Compile-time `MATERIALIZE_PATH == true` writes `ChainNode` states (with full edge ID, label ID,
///   and direction) into `ctx.path_store` and emits only a 4-byte `path_id` into `BindingId`;
///   `BGPIter` materializes `Value::Path` lazily only for rows surviving downstream BGP joins.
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

    // Lazy BFS state:
    // - When MATERIALIZE_PATH == true, `open_idx` indexes into `ctx.path_store`'s Chain arena.
    // - When MATERIALIZE_PATH == false, `open_nodes` stores `(node_id, dfa_state)` directly.
    open_idx: VecDeque<u32>,
    open_nodes: VecDeque<(u64, u32)>,
    visited: HashSet<(u64, u32)>,
    reached_final: HashSet<u64>,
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
            visited: HashSet::new(),
            reached_final: HashSet::new(),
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
        self.open_idx.clear();
        self.open_nodes.clear();
        self.visited.clear();
        if MULTIPLE_FINAL {
            self.reached_final.clear();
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
                nodes.push(ChainNode {
                    node_id: start_node_id,
                    edge_id: 0,
                    label_id: LabelId::new(0, ctx.graph_id),
                    inverse: false,
                    dfa_state: self.dfa.start_state,
                    parent: NO_NODE,
                });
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
                    PathArena::Chain { nodes, .. } => nodes[root_idx as usize].node_id,
                    _ => unreachable!(),
                }
            } else {
                let Some(&(nid, _)) = self.open_nodes.front() else {
                    return Ok(false);
                };
                nid
            };

            if !self.provider.node_exists(start_node_id)? {
                self.open_idx.clear();
                self.open_nodes.clear();
                return Ok(false);
            }
            if self.dfa.is_final_state[self.dfa.start_state as usize] {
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
                (idx, entry.node_id, entry.dfa_state)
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
                    while let Some((v, edge_id)) = iter.next_edge()? {
                        if self.visited.insert((v, t.to)) {
                            let next_idx = if MATERIALIZE_PATH {
                                let slot = self.path_var.as_ref().unwrap().id;
                                let idx = match ctx.path_store.slot_mut(slot) {
                                    PathArena::Chain { nodes, .. } => {
                                        let id = nodes.len() as u32;
                                        nodes.push(ChainNode {
                                            node_id: v,
                                            edge_id,
                                            label_id: t.label_id,
                                            inverse: t.inverse,
                                            dfa_state: t.to,
                                            parent: cur_idx,
                                        });
                                        id
                                    }
                                    _ => unreachable!(),
                                };
                                self.open_idx.push_back(idx);
                                idx
                            } else {
                                self.open_nodes.push_back((v, t.to));
                                NO_NODE
                            };

                            if self.dfa.is_final_state[t.to as usize]
                                && (!MULTIPLE_FINAL || self.reached_final.insert(v))
                            {
                                found = Some((v, next_idx));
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
/// When `path_var` is present, builds the forward/backward `ChainNode` arenas directly inside
/// `ctx.path_store` and emits only a 4-byte `path_id` into `BindingId`; when `path_var` is `None`,
/// skips parent tracking completely.
#[derive(Debug)]
pub struct AnyWalksBfsCheck {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,
    done: bool,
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
        Self {
            provider,
            dfa,
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            done: true,
        }
    }

    fn run_bidirectional_with_path(
        &self,
        start_id: u64,
        end_id: u64,
        slot: usize,
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        if !self.provider.node_exists(start_id)? || !self.provider.node_exists(end_id)? {
            return Ok(false);
        }

        ctx.path_store.reset_bidirectional(slot, self.reversed);
        let zero_label = LabelId::new(0, ctx.graph_id);

        // 0-length path check
        if start_id == end_id && self.dfa.is_final_state[self.dfa.start_state as usize] {
            if let PathArena::Bidirectional {
                fwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            {
                fwd.push(ChainNode {
                    node_id: start_id,
                    edge_id: 0,
                    label_id: zero_label,
                    inverse: false,
                    dfa_state: self.dfa.start_state,
                    parent: NO_NODE,
                });
                *meet_fwd = 0;
                *meet_bwd = NO_NODE;
                *bridge = None;
            }
            return Ok(true);
        }

        let mut fwd_visited: HashMap<(u64, u32), u32> = HashMap::new();
        let mut fwd_frontier: Vec<u32> = Vec::new();
        let mut bwd_visited: HashMap<(u64, u32), u32> = HashMap::new();
        let mut bwd_frontier: Vec<u32> = Vec::new();

        if let PathArena::Bidirectional { fwd, bwd, .. } = ctx.path_store.slot_mut(slot) {
            fwd.push(ChainNode {
                node_id: start_id,
                edge_id: 0,
                label_id: zero_label,
                inverse: false,
                dfa_state: self.dfa.start_state,
                parent: NO_NODE,
            });
            fwd_visited.insert((start_id, self.dfa.start_state), 0);
            fwd_frontier.push(0);

            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    let s = s as u32;
                    let idx = bwd.len() as u32;
                    bwd.push(ChainNode {
                        node_id: end_id,
                        edge_id: 0,
                        label_id: zero_label,
                        inverse: false,
                        dfa_state: s,
                        parent: NO_NODE,
                    });
                    bwd_visited.insert((end_id, s), idx);
                    bwd_frontier.push(idx);
                }
            }
        }

        while !fwd_frontier.is_empty() && !bwd_frontier.is_empty() {
            ctx.check_interrupted()?;

            if fwd_frontier.len() <= bwd_frontier.len() {
                let mut next_fwd = Vec::new();
                for u_idx in fwd_frontier {
                    let (u, s) = match ctx.path_store.slot_mut(slot) {
                        PathArena::Bidirectional { fwd, .. } => {
                            let e = fwd[u_idx as usize];
                            (e.node_id, e.dfa_state)
                        }
                        _ => unreachable!(),
                    };
                    for t in &self.dfa.from_to_connections[s as usize] {
                        let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                        while let Some((v, edge_id)) = iter.next_edge()? {
                            let next_st = (v, t.to);
                            if let Some(&bwd_idx) = bwd_visited.get(&next_st) {
                                if let PathArena::Bidirectional {
                                    meet_fwd,
                                    meet_bwd,
                                    bridge,
                                    ..
                                } = ctx.path_store.slot_mut(slot)
                                {
                                    *meet_fwd = u_idx;
                                    *meet_bwd = bwd_idx;
                                    *bridge = Some(BidirBridge {
                                        edge_id,
                                        label_id: t.label_id,
                                        inverse: t.inverse,
                                    });
                                }
                                return Ok(true);
                            }
                            if fwd_visited.contains_key(&next_st) {
                                continue;
                            }
                            let new_idx = match ctx.path_store.slot_mut(slot) {
                                PathArena::Bidirectional { fwd, .. } => {
                                    let id = fwd.len() as u32;
                                    fwd.push(ChainNode {
                                        node_id: v,
                                        edge_id,
                                        label_id: t.label_id,
                                        inverse: t.inverse,
                                        dfa_state: t.to,
                                        parent: u_idx,
                                    });
                                    id
                                }
                                _ => unreachable!(),
                            };
                            fwd_visited.insert(next_st, new_idx);
                            next_fwd.push(new_idx);
                        }
                    }
                }
                fwd_frontier = next_fwd;
            } else {
                let mut next_bwd = Vec::new();
                for u_idx in bwd_frontier {
                    let (u, s) = match ctx.path_store.slot_mut(slot) {
                        PathArena::Bidirectional { bwd, .. } => {
                            let e = bwd[u_idx as usize];
                            (e.node_id, e.dfa_state)
                        }
                        _ => unreachable!(),
                    };
                    for t in &self.dfa.reverse_connections[s as usize] {
                        let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                        while let Some((v, edge_id)) = iter.next_edge()? {
                            let next_st = (v, t.to);
                            if let Some(&fwd_idx) = fwd_visited.get(&next_st) {
                                if let PathArena::Bidirectional {
                                    meet_fwd,
                                    meet_bwd,
                                    bridge,
                                    ..
                                } = ctx.path_store.slot_mut(slot)
                                {
                                    *meet_fwd = fwd_idx;
                                    *meet_bwd = u_idx;
                                    // `t.inverse` is the backward direction from `u -> v`,
                                    // so the forward direction `v -> u` is `!t.inverse`.
                                    *bridge = Some(BidirBridge {
                                        edge_id,
                                        label_id: t.label_id,
                                        inverse: !t.inverse,
                                    });
                                }
                                return Ok(true);
                            }
                            if bwd_visited.contains_key(&next_st) {
                                continue;
                            }
                            let new_idx = match ctx.path_store.slot_mut(slot) {
                                PathArena::Bidirectional { bwd, .. } => {
                                    let id = bwd.len() as u32;
                                    bwd.push(ChainNode {
                                        node_id: v,
                                        edge_id,
                                        label_id: t.label_id,
                                        inverse: t.inverse,
                                        dfa_state: t.to,
                                        parent: u_idx,
                                    });
                                    id
                                }
                                _ => unreachable!(),
                            };
                            bwd_visited.insert(next_st, new_idx);
                            next_bwd.push(new_idx);
                        }
                    }
                }
                bwd_frontier = next_bwd;
            }
        }

        Ok(false)
    }

    fn run_bidirectional_reachability_only(
        &self,
        start_id: u64,
        end_id: u64,
        ctx: &ExecutionContext,
    ) -> Result<bool> {
        if !self.provider.node_exists(start_id)? || !self.provider.node_exists(end_id)? {
            return Ok(false);
        }
        if start_id == end_id && self.dfa.is_final_state[self.dfa.start_state as usize] {
            return Ok(true);
        }

        let mut fwd_visited: HashSet<(u64, u32)> = HashSet::new();
        let mut fwd_frontier: Vec<(u64, u32)> = vec![(start_id, self.dfa.start_state)];
        fwd_visited.insert((start_id, self.dfa.start_state));

        let mut bwd_visited: HashSet<(u64, u32)> = HashSet::new();
        let mut bwd_frontier: Vec<(u64, u32)> = Vec::new();
        for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
            if is_acc {
                let st = (end_id, s as u32);
                bwd_visited.insert(st);
                bwd_frontier.push(st);
            }
        }

        while !fwd_frontier.is_empty() && !bwd_frontier.is_empty() {
            ctx.check_interrupted()?;

            if fwd_frontier.len() <= bwd_frontier.len() {
                let mut next_fwd = Vec::new();
                for (u, s) in fwd_frontier {
                    for t in &self.dfa.from_to_connections[s as usize] {
                        let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                        while let Some((v, _)) = iter.next_edge()? {
                            let next_st = (v, t.to);
                            if bwd_visited.contains(&next_st) {
                                return Ok(true);
                            }
                            if fwd_visited.insert(next_st) {
                                next_fwd.push(next_st);
                            }
                        }
                    }
                }
                fwd_frontier = next_fwd;
            } else {
                let mut next_bwd = Vec::new();
                for (u, s) in bwd_frontier {
                    for t in &self.dfa.reverse_connections[s as usize] {
                        let mut iter = self.provider.neighbors(u, t.label_id, t.inverse)?;
                        while let Some((v, _)) = iter.next_edge()? {
                            let next_st = (v, t.to);
                            if fwd_visited.contains(&next_st) {
                                return Ok(true);
                            }
                            if bwd_visited.insert(next_st) {
                                next_bwd.push(next_st);
                            }
                        }
                    }
                }
                bwd_frontier = next_bwd;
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

        if let Some(pv) = &self.path_var {
            let found = self.run_bidirectional_with_path(start_id, end_id, pv.id, ctx)?;
            if !found {
                return Ok(false);
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
            Ok(true)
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
        PlanNode::new("PathBfsCheck")
            .with_details(format!("{} [bidirectional]", self.description))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
