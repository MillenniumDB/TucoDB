use std::collections::VecDeque;
use std::collections::hash_map::Entry;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::FxHashMap;
use crate::query::executor::binding_id_iter::paths::automaton::RpqDfa;
use crate::query::executor::binding_id_iter::paths::index_provider::PathIndexProvider;
use crate::query::executor::binding_id_iter::paths::path_store::{
    DagState, NO_EDGE, PathArena, PathStore, PredEdge,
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

/// Descends from the top of `stack` following `first_edge` pointers until reaching the BFS root
/// (a state with `first_edge == NO_EDGE`).
fn descend_leftmost(states: &[DagState], edges: &[PredEdge], stack: &mut Vec<(u32, u32)>) {
    loop {
        let (st_idx, _) = *stack.last().unwrap();
        let first = states[st_idx as usize].first_edge;
        if first == NO_EDGE {
            return;
        }
        stack.last_mut().unwrap().1 = first;
        let prev = edges[first as usize].prev_state;
        stack.push((prev, NO_EDGE));
    }
}

/// Advances the explicit DFS backtracking stack inside a [`PathArena::Dag`] to the next shortest
/// walk. Returns `true` while another walk is ready in `active_stack` (ready for lazy
/// materialization in `BGPIter`), or `false` when the current target state's DAG is exhausted.
pub(crate) fn advance_dag_stack(
    states: &[DagState],
    edges: &[PredEdge],
    stack: &mut Vec<(u32, u32)>,
    started: &mut bool,
    exhausted: &mut bool,
) -> bool {
    if *exhausted || stack.is_empty() {
        return false;
    }

    if !*started {
        *started = true;
        descend_leftmost(states, edges, stack);
        return true;
    }

    // Pop the root frame and backtrack until a frame has a sibling predecessor edge.
    stack.pop();
    loop {
        let Some(&mut (_, ref mut edge_idx)) = stack.last_mut() else {
            *exhausted = true;
            return false;
        };
        let next_e = edges[*edge_idx as usize].next_edge;
        if next_e != NO_EDGE {
            *edge_idx = next_e;
            let prev = edges[next_e as usize].prev_state;
            stack.push((prev, NO_EDGE));
            descend_leftmost(states, edges, stack);
            return true;
        }
        stack.pop();
    }
}

/// Shared arena-backed shortest-path DAG core.
///
/// When `path_var` is `Some(pv)`, stores `states`, `edges`, and `active_stack` directly inside
/// `ctx.path_store` slot `pv.id` so `BGPIter` materializes `Value::Path` lazily only for rows
/// surviving downstream joins. When `path_var` is `None`, uses `local_arena` instead.
#[derive(Debug)]
struct AllShortestDagCore {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    path_slot: Option<usize>,
    reversed: bool,
    local_arena: PathArena,
    visited: FxHashMap<(u64, u32), u32>,
    open: VecDeque<u32>,
    enum_started: bool,
    enum_exhausted: bool,
    current_target: u64,
}

impl AllShortestDagCore {
    fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        path_slot: Option<usize>,
        reversed: bool,
    ) -> Self {
        Self {
            provider,
            dfa,
            path_slot,
            reversed,
            local_arena: PathArena::Dag {
                states: Vec::new(),
                edges: Vec::new(),
                active_stack: Vec::new(),
                reversed,
            },
            visited: FxHashMap::default(),
            open: VecDeque::new(),
            enum_started: false,
            enum_exhausted: true,
            current_target: 0,
        }
    }

    #[inline]
    fn arena_mut<'a>(&'a mut self, ctx: &'a mut ExecutionContext) -> &'a mut PathArena {
        if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        }
    }

    fn reset(&mut self, start_node_id: u64, ctx: &mut ExecutionContext) -> Result<bool> {
        self.visited.clear();
        self.open.clear();
        self.enum_started = false;
        self.enum_exhausted = true;

        if let Some(slot) = self.path_slot {
            ctx.path_store.reset_dag(slot, self.reversed);
        } else if let PathArena::Dag {
            states,
            edges,
            active_stack,
            reversed,
        } = &mut self.local_arena
        {
            states.clear();
            edges.clear();
            active_stack.clear();
            *reversed = self.reversed;
        }

        // Only nullable DFAs need a `node_name` lookup (non-nullable DFAs naturally produce 0 edges).
        if self.dfa.is_final_state[self.dfa.start_state as usize]
            && !self.provider.node_exists(start_node_id)?
        {
            return Ok(false);
        }

        let start_state = self.dfa.start_state;
        if let PathArena::Dag { states, .. } = self.arena_mut(ctx) {
            states.push(DagState {
                node_id: start_node_id,
                dfa_state: start_state,
                dist: 0,
                first_edge: NO_EDGE,
                last_edge: NO_EDGE,
            });
        }
        self.visited.insert((start_node_id, start_state), 0);
        self.open.push_back(0);
        Ok(true)
    }

    fn get_state(&mut self, idx: u32, ctx: &mut ExecutionContext) -> DagState {
        match self.arena_mut(ctx) {
            PathArena::Dag { states, .. } => states[idx as usize],
            _ => unreachable!(),
        }
    }

    fn start_enumeration(&mut self, root_state: u32, ctx: &mut ExecutionContext) {
        if let PathArena::Dag { active_stack, .. } = self.arena_mut(ctx) {
            active_stack.clear();
            active_stack.push((root_state, NO_EDGE));
        }
        self.enum_started = false;
        self.enum_exhausted = false;
    }

    fn next_enumerated(&mut self, ctx: &mut ExecutionContext) -> bool {
        if self.enum_exhausted {
            return false;
        }
        let started = &mut self.enum_started;
        let exhausted = &mut self.enum_exhausted;
        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        match arena {
            PathArena::Dag {
                states,
                edges,
                active_stack,
                ..
            } => advance_dag_stack(states, edges, active_stack, started, exhausted),
            _ => false,
        }
    }

    fn expand_state(&mut self, cur_idx: u32, ctx: &mut ExecutionContext) -> Result<()> {
        let cur = self.get_state(cur_idx, ctx);
        let next_dist = cur.dist + 1;
        let transitions = &self.dfa.from_to_connections[cur.dfa_state as usize];
        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        let PathArena::Dag { states, edges, .. } = arena else {
            unreachable!()
        };

        for t in transitions {
            let mut iter = self.provider.neighbors(cur.node_id, t.label_id, t.inverse)?;
            while let Some((v, edge_id)) = iter.next_edge()? {
                let key = (v, t.to);
                match self.visited.entry(key) {
                    Entry::Occupied(occ) => {
                        let existing_idx = *occ.get();
                        if states[existing_idx as usize].dist == next_dist {
                            let e_idx = edges.len() as u32;
                            edges.push(PredEdge::new(cur_idx, edge_id, t.label_id, t.inverse));
                            let st = &mut states[existing_idx as usize];
                            if st.last_edge == NO_EDGE {
                                st.first_edge = e_idx;
                                st.last_edge = e_idx;
                            } else {
                                edges[st.last_edge as usize].next_edge = e_idx;
                                st.last_edge = e_idx;
                            }
                        }
                    }
                    Entry::Vacant(vac) => {
                        let e_idx = edges.len() as u32;
                        edges.push(PredEdge::new(cur_idx, edge_id, t.label_id, t.inverse));
                        let new_idx = states.len() as u32;
                        states.push(DagState {
                            node_id: v,
                            dfa_state: t.to,
                            dist: next_dist,
                            first_edge: e_idx,
                            last_edge: e_idx,
                        });
                        vac.insert(new_idx);
                        self.open.push_back(new_idx);
                    }
                }
            }
        }
        Ok(())
    }

    /// Specialized expansion for `AllShortestWalksCheck`: sets `optimal_dist` immediately upon
    /// discovering `(end_id, final_state)` at depth `next_dist`, then skips hashing, arena
    /// allocations, and `open` enqueues for all non-solution neighbors on the final BFS layer.
    fn expand_state_for_check(
        &mut self,
        cur_idx: u32,
        end_id: u64,
        optimal_dist: &mut Option<u32>,
        target_states: &mut Vec<u32>,
        ctx: &mut ExecutionContext,
    ) -> Result<()> {
        let cur = self.get_state(cur_idx, ctx);
        let next_dist = cur.dist + 1;
        let transitions = &self.dfa.from_to_connections[cur.dfa_state as usize];
        let is_final = &self.dfa.is_final_state;
        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        let PathArena::Dag { states, edges, .. } = arena else {
            unreachable!()
        };

        for t in transitions {
            let target_is_final = is_final[t.to as usize];
            // Once `optimal_dist` is locked at `next_dist`, only transitions into accepting states
            // can possibly yield another shortest walk to `end_id`.
            if optimal_dist.is_some() && !target_is_final {
                continue;
            }

            let mut iter = self.provider.neighbors(cur.node_id, t.label_id, t.inverse)?;
            while let Some((v, edge_id)) = iter.next_edge()? {
                let is_solution = target_is_final && v == end_id;
                if optimal_dist.is_some() && !is_solution {
                    continue;
                }

                let key = (v, t.to);
                match self.visited.entry(key) {
                    Entry::Occupied(occ) => {
                        let existing_idx = *occ.get();
                        if states[existing_idx as usize].dist == next_dist {
                            let e_idx = edges.len() as u32;
                            edges.push(PredEdge::new(cur_idx, edge_id, t.label_id, t.inverse));
                            let st = &mut states[existing_idx as usize];
                            if st.last_edge == NO_EDGE {
                                st.first_edge = e_idx;
                                st.last_edge = e_idx;
                            } else {
                                edges[st.last_edge as usize].next_edge = e_idx;
                                st.last_edge = e_idx;
                            }
                        }
                    }
                    Entry::Vacant(vac) => {
                        let e_idx = edges.len() as u32;
                        edges.push(PredEdge::new(cur_idx, edge_id, t.label_id, t.inverse));
                        let new_idx = states.len() as u32;
                        states.push(DagState {
                            node_id: v,
                            dfa_state: t.to,
                            dist: next_dist,
                            first_edge: e_idx,
                            last_edge: e_idx,
                        });
                        vac.insert(new_idx);
                        if is_solution {
                            *optimal_dist = Some(next_dist);
                            target_states.push(new_idx);
                        } else {
                            self.open.push_back(new_idx);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Lazy Volcano enumerator for `ALL SHORTEST` walks with one bound endpoint (`start`) and one
/// unbound endpoint (`end`), using an arena-backed predecessor DAG stored in `ctx.path_store`.
#[derive(Debug)]
pub struct AllShortestWalksEnum<const MULTIPLE_FINAL: bool> {
    core: AllShortestDagCore,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,
    optimal_distances: FxHashMap<u64, u32>,
}

impl<const MULTIPLE_FINAL: bool> AllShortestWalksEnum<MULTIPLE_FINAL> {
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
        let path_slot = path_var.as_ref().map(|v| v.id);
        Self {
            core: AllShortestDagCore::new(provider, dfa, path_slot, reversed),
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            optimal_distances: FxHashMap::default(),
        }
    }

    #[inline]
    fn write_binding_id(&self, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(self.core.current_target, ctx.graph_id).to_6_bytes();
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);
        if let Some(pv) = &self.path_var {
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl<const MULTIPLE_FINAL: bool> BindingIdIter for AllShortestWalksEnum<MULTIPLE_FINAL> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        if MULTIPLE_FINAL {
            self.optimal_distances.clear();
        }
        let start_id = resolve_endpoint(&self.start, ctx);
        self.core.reset(start_id, ctx)?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.core.enum_exhausted {
                ctx.check_interrupted()?;
                if self.core.next_enumerated(ctx) {
                    self.write_binding_id(ctx);
                    return Ok(true);
                }
            }

            let Some(cur_idx) = self.core.open.pop_front() else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let cur = self.core.get_state(cur_idx, ctx);
            self.core.expand_state(cur_idx, ctx)?;

            if self.core.dfa.is_final_state[cur.dfa_state as usize] {
                let is_optimal = if MULTIPLE_FINAL {
                    let best = *self.optimal_distances.entry(cur.node_id).or_insert(cur.dist);
                    cur.dist == best
                } else {
                    true
                };
                if is_optimal {
                    self.core.current_target = cur.node_id;
                    self.core.start_enumeration(cur_idx, ctx);
                }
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
        PlanNode::new("PathAllShortestEnum")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}

/// Lazy Volcano checker for `ALL SHORTEST` walks when both `start` and `end` are bound.
/// Stops BFS immediately once `dist > optimal_dist`.
#[derive(Debug)]
pub struct AllShortestWalksCheck {
    core: AllShortestDagCore,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,
    end_id: u64,
    optimal_dist: Option<u32>,
    target_states: Vec<u32>,
    target_pos: usize,
}

impl AllShortestWalksCheck {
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
        let path_slot = path_var.as_ref().map(|v| v.id);
        Self {
            core: AllShortestDagCore::new(provider, dfa, path_slot, reversed),
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            end_id: 0,
            optimal_dist: None,
            target_states: Vec::new(),
            target_pos: 0,
        }
    }
}

impl BindingIdIter for AllShortestWalksCheck {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.optimal_dist = None;
        self.target_states.clear();
        self.target_pos = 0;
        let start_id = resolve_endpoint(&self.start, ctx);
        self.end_id = resolve_endpoint(&self.end, ctx);
        if self.core.dfa.is_final_state[self.core.dfa.start_state as usize]
            && !self.core.provider.node_exists(self.end_id)?
        {
            self.core.open.clear();
            self.core.enum_exhausted = true;
            return Ok(());
        }
        if self.core.reset(start_id, ctx)?
            && start_id == self.end_id
            && self.core.dfa.is_final_state[self.core.dfa.start_state as usize]
        {
            // Length-0 path is strictly optimal; no need to expand any transitions.
            self.optimal_dist = Some(0);
            self.target_states.push(0);
            self.core.open.clear();
        }
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.core.enum_exhausted {
                ctx.check_interrupted()?;
                if self.core.next_enumerated(ctx) {
                    if let Some(pv) = &self.path_var {
                        let pid = PathStore::path_id_for_slot(pv.id);
                        ctx.binding_id
                            .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
                    }
                    return Ok(true);
                }
            }

            // Expand BFS strictly up to depth `optimal_dist - 1` so every shortest-path
            // predecessor into `end_id` is recorded before enumerating `target_states`.
            while let Some(&cur_idx) = self.core.open.front() {
                ctx.check_interrupted()?;
                let cur = self.core.get_state(cur_idx, ctx);
                if let Some(best) = self.optimal_dist
                    && cur.dist >= best
                {
                    self.core.open.clear();
                    break;
                }
                self.core.open.pop_front();
                self.core.expand_state_for_check(
                    cur_idx,
                    self.end_id,
                    &mut self.optimal_dist,
                    &mut self.target_states,
                    ctx,
                )?;
            }

            if self.target_pos < self.target_states.len() {
                let st_idx = self.target_states[self.target_pos];
                self.target_pos += 1;
                self.core.start_enumeration(st_idx, ctx);
                continue;
            }

            return Ok(false);
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        let dir = if self.reversed { "reverse" } else { "forward" };
        PlanNode::new("PathAllShortestCheck")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
