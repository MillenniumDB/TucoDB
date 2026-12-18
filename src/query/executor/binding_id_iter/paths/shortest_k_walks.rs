use std::collections::hash_map::Entry;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::FxHashMap;
use crate::query::executor::binding_id_iter::paths::all_shortest_walks::{
    DagFrontierEntry, advance_dag_stack,
};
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

/// Pruning policy distinguishing `SHORTEST k WALKS` (bound total walks per `(node, dfa_state)`)
/// from `SHORTEST k GROUPS WALKS` (bound distinct path lengths per `(node, dfa_state)`).
#[derive(Debug)]
enum LevelDagPrune {
    Paths {
        k: u64,
        /// Saturating walk count for each state index in `states`.
        state_path_counts: Vec<u64>,
        /// Total walks that have entered `(node_id, dfa_state)` across all distances so far.
        total_paths: FxHashMap<(u64, u32), u64>,
    },
    Groups {
        k: u64,
        /// `(num_distinct_distances, last_distance)` seen for each `(node_id, dfa_state)`.
        state_groups: FxHashMap<(u64, u32), (u64, u32)>,
    },
}

impl LevelDagPrune {
    fn paths(k: u64) -> Self {
        Self::Paths {
            k,
            state_path_counts: Vec::new(),
            total_paths: FxHashMap::default(),
        }
    }

    fn groups(k: u64) -> Self {
        Self::Groups {
            k,
            state_groups: FxHashMap::default(),
        }
    }

    fn reset(&mut self, start_node_id: u64, start_state: u32) {
        match self {
            Self::Paths {
                state_path_counts,
                total_paths,
                ..
            } => {
                state_path_counts.clear();
                total_paths.clear();
                state_path_counts.push(1);
                total_paths.insert((start_node_id, start_state), 1);
            }
            Self::Groups { state_groups, .. } => {
                state_groups.clear();
                state_groups.insert((start_node_id, start_state), (1, 0));
            }
        }
    }
}

/// Level-synchronous `(node_id, dfa_state, dist)` DAG builder shared by `SHORTEST k WALKS` and
/// `SHORTEST k GROUPS WALKS` enumerators.
///
/// Guarantees termination even on cyclic graphs because each `(node_id, dfa_state)` pair can
/// accumulate at most `k` walks (for `SHORTEST k`) or `k` distinct distances (for `SHORTEST k GROUPS`).
///
/// Each depth is built completely (so every DAG vertex at depth `d` has all its predecessor edges)
/// before it is emitted, and is expanded as a batch sorted by `(dfa_state, node_id)` through one
/// [`SortedLabelCursor`](crate::query::executor::binding_id_iter::paths::SortedLabelCursor) per
/// `(dfa_state, transition)` run instead of one B+Tree descent per state.
#[derive(Debug)]
struct LevelDagCore {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    path_slot: Option<usize>,
    reversed: bool,
    local_arena: PathArena,
    /// `(node_id, dfa_state) -> state index` for the depth currently being built.
    level_index: FxHashMap<(u64, u32), u32>,
    /// State indices of the current (fully built) depth, in emission order.
    cur_level: Vec<u32>,
    next_level: Vec<u32>,
    scratch: Vec<DagFrontierEntry>,
    emit_pos: usize,
    cur_dist: u32,
    prune: LevelDagPrune,
    enum_started: bool,
    enum_exhausted: bool,
    /// Remaining walks allowed to be emitted from the currently active DAG state (`u64::MAX` for groups).
    enum_remaining: u64,
    current_target: u64,
}

impl LevelDagCore {
    fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        path_slot: Option<usize>,
        reversed: bool,
        prune: LevelDagPrune,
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
            level_index: FxHashMap::default(),
            cur_level: Vec::new(),
            next_level: Vec::new(),
            scratch: Vec::new(),
            emit_pos: 0,
            cur_dist: 0,
            prune,
            enum_started: false,
            enum_exhausted: true,
            enum_remaining: 0,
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
        self.level_index.clear();
        self.cur_level.clear();
        self.next_level.clear();
        self.emit_pos = 0;
        self.cur_dist = 0;
        self.enum_started = false;
        self.enum_exhausted = true;
        self.enum_remaining = 0;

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

        if self.dfa.is_final_state[self.dfa.start_state as usize]
            && !self.provider.node_exists(start_node_id)?
        {
            return Ok(false);
        }

        let start_state = self.dfa.start_state;
        self.prune.reset(start_node_id, start_state);
        if let PathArena::Dag { states, .. } = self.arena_mut(ctx) {
            states.push(DagState {
                node_id: start_node_id,
                dfa_state: start_state,
                dist: 0,
                first_edge: NO_EDGE,
                last_edge: NO_EDGE,
            });
        }
        self.cur_level.push(0);
        Ok(true)
    }

    fn get_state(&mut self, idx: u32, ctx: &mut ExecutionContext) -> DagState {
        match self.arena_mut(ctx) {
            PathArena::Dag { states, .. } => states[idx as usize],
            _ => unreachable!(),
        }
    }

    /// Returns the next not-yet-emitted state index of the current depth, if any.
    #[inline]
    fn next_level_state(&mut self) -> Option<u32> {
        let idx = *self.cur_level.get(self.emit_pos)?;
        self.emit_pos += 1;
        Some(idx)
    }

    fn start_enumeration(&mut self, root_state: u32, max_paths: u64, ctx: &mut ExecutionContext) {
        if max_paths == 0 {
            self.enum_exhausted = true;
            self.enum_remaining = 0;
            return;
        }
        if let PathArena::Dag { active_stack, .. } = self.arena_mut(ctx) {
            active_stack.clear();
            active_stack.push((root_state, NO_EDGE));
        }
        self.enum_started = false;
        self.enum_exhausted = false;
        self.enum_remaining = max_paths;
    }

    fn next_enumerated(&mut self, ctx: &mut ExecutionContext) -> bool {
        if self.enum_exhausted || self.enum_remaining == 0 {
            self.enum_exhausted = true;
            return false;
        }
        let started = &mut self.enum_started;
        let exhausted = &mut self.enum_exhausted;
        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        let has_next = match arena {
            PathArena::Dag {
                states,
                edges,
                active_stack,
                ..
            } => advance_dag_stack(states, edges, active_stack, started, exhausted),
            _ => false,
        };
        if has_next {
            if self.enum_remaining != u64::MAX {
                self.enum_remaining -= 1;
            }
            true
        } else {
            false
        }
    }

    /// Builds depth `cur_dist + 1` from the whole current depth and makes it the current depth.
    /// Returns `false` once the new depth is empty (search exhausted).
    fn expand_level(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cur_level.is_empty() {
            return Ok(false);
        }
        let next_dist = self.cur_dist + 1;
        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        let PathArena::Dag { states, edges, .. } = arena else {
            unreachable!()
        };

        self.scratch.clear();
        for &idx in &self.cur_level {
            let st = states[idx as usize];
            self.scratch.push(DagFrontierEntry {
                dfa_state: st.dfa_state,
                idx,
                node_id: st.node_id,
            });
        }
        if self.scratch.len() >= 2 {
            self.scratch
                .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
        }
        self.level_index.clear();
        self.next_level.clear();

        let Self {
            provider,
            dfa,
            level_index,
            next_level,
            scratch,
            prune,
            ..
        } = self;

        let mut pos = 0;
        while pos < scratch.len() {
            let s = scratch[pos].dfa_state;
            let run_start = pos;
            pos += 1;
            while pos < scratch.len() && scratch[pos].dfa_state == s {
                pos += 1;
            }
            let run = &scratch[run_start..pos];
            let first_u = run[0].node_id;
            let last_u = run[run.len() - 1].node_id;

            for &t in &dfa.from_to_connections[s as usize] {
                let mut cursor =
                    provider.sorted_label_cursor(t.label_id, t.inverse, first_u, last_u)?;
                cursor.scan_all_sorted::<false, _, _, _>(
                    run,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        let ns_key = (v, t.to);
                        // Check pruning policy before modifying the DAG.
                        let cur_count_to_add = match prune {
                            LevelDagPrune::Paths {
                                k,
                                state_path_counts,
                                total_paths,
                            } => {
                                let cur_cnt = state_path_counts[entry.idx as usize];
                                match total_paths.entry(ns_key) {
                                    Entry::Occupied(mut occ) => {
                                        if *occ.get() >= *k {
                                            return true;
                                        }
                                        *occ.get_mut() = occ.get().saturating_add(cur_cnt).min(*k);
                                    }
                                    Entry::Vacant(vac) => {
                                        vac.insert(cur_cnt.min(*k));
                                    }
                                }
                                cur_cnt
                            }
                            LevelDagPrune::Groups { k, state_groups } => {
                                match state_groups.entry(ns_key) {
                                    Entry::Vacant(vac) => {
                                        vac.insert((1, next_dist));
                                    }
                                    Entry::Occupied(mut occ) => {
                                        let (num_groups, last_dist) = occ.get_mut();
                                        if *last_dist != next_dist {
                                            if *num_groups >= *k {
                                                return true;
                                            }
                                            *num_groups += 1;
                                            *last_dist = next_dist;
                                        }
                                    }
                                }
                                0
                            }
                        };

                        let e_idx = edges.len() as u32;
                        edges.push(PredEdge::new(entry.idx, edge_id, t.label_id, t.inverse));
                        match level_index.entry(ns_key) {
                            Entry::Occupied(occ) => {
                                let existing_idx = *occ.get() as usize;
                                let st = &mut states[existing_idx];
                                edges[st.last_edge as usize].next_edge = e_idx;
                                st.last_edge = e_idx;
                                if let LevelDagPrune::Paths {
                                    k,
                                    state_path_counts,
                                    ..
                                } = prune
                                {
                                    let slot = &mut state_path_counts[existing_idx];
                                    *slot = slot.saturating_add(cur_count_to_add).min(*k);
                                }
                            }
                            Entry::Vacant(vac) => {
                                let new_idx = states.len() as u32;
                                states.push(DagState {
                                    node_id: v,
                                    dfa_state: t.to,
                                    dist: next_dist,
                                    first_edge: e_idx,
                                    last_edge: e_idx,
                                });
                                if let LevelDagPrune::Paths {
                                    k,
                                    state_path_counts,
                                    ..
                                } = prune
                                {
                                    state_path_counts.push(cur_count_to_add.min(*k));
                                }
                                vac.insert(new_idx);
                                next_level.push(new_idx);
                            }
                        }
                        true
                    },
                )?;
            }
        }

        std::mem::swap(&mut self.cur_level, &mut self.next_level);
        self.cur_dist = next_dist;
        self.emit_pos = 0;
        Ok(!self.cur_level.is_empty())
    }
}

/// Lazy Volcano enumerator for `SHORTEST k WALKS` with one bound endpoint (`start`) and one
/// unbound endpoint (`end`).
#[derive(Debug)]
pub struct ShortestKWalksEnum {
    core: LevelDagCore,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    k: u64,
    emitted_per_target: FxHashMap<u64, u64>,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl ShortestKWalksEnum {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: Var,
        path_var: Option<Var>,
        reversed: bool,
        k: u64,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let path_slot = path_var.as_ref().map(|v| v.id);
        Self {
            core: LevelDagCore::new(provider, dfa, path_slot, reversed, LevelDagPrune::paths(k)),
            start,
            end,
            path_var,
            reversed,
            k,
            emitted_per_target: FxHashMap::default(),
            description,
            estimate,
        }
    }

    #[inline]
    fn write_binding_id(&self, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(self.core.current_target, ctx.graph_id).to_6_bytes();
        ctx.binding_id
            .write_bytes::<6>(self.end.binding_id_pos, &b6);
        if let Some(pv) = &self.path_var {
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl BindingIdIter for ShortestKWalksEnum {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.emitted_per_target.clear();
        let start_id = resolve_endpoint(&self.start, ctx);
        self.core.reset(start_id, ctx)?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.core.enum_exhausted {
                ctx.check_interrupted()?;
                if self.core.next_enumerated(ctx) {
                    *self
                        .emitted_per_target
                        .entry(self.core.current_target)
                        .or_insert(0) += 1;
                    self.write_binding_id(ctx);
                    return Ok(true);
                }
            }

            let Some(cur_idx) = self.core.next_level_state() else {
                ctx.check_interrupted()?;
                if !self.core.expand_level(ctx)? {
                    return Ok(false);
                }
                continue;
            };

            let cur = self.core.get_state(cur_idx, ctx);
            if self.core.dfa.is_final_state[cur.dfa_state as usize] {
                let already = self
                    .emitted_per_target
                    .get(&cur.node_id)
                    .copied()
                    .unwrap_or(0);
                if already < self.k {
                    self.core.current_target = cur.node_id;
                    self.core.start_enumeration(cur_idx, self.k - already, ctx);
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
        PlanNode::new("PathShortestKWalksEnum")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}

/// Lazy Volcano enumerator for `SHORTEST k GROUPS WALKS` with one bound endpoint (`start`) and one
/// unbound endpoint (`end`).
#[derive(Debug)]
pub struct ShortestKGroupsWalksEnum {
    core: LevelDagCore,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    k: u64,
    target_groups: FxHashMap<u64, (u64, u32)>,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl ShortestKGroupsWalksEnum {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: Var,
        path_var: Option<Var>,
        reversed: bool,
        k: u64,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let path_slot = path_var.as_ref().map(|v| v.id);
        Self {
            core: LevelDagCore::new(provider, dfa, path_slot, reversed, LevelDagPrune::groups(k)),
            start,
            end,
            path_var,
            reversed,
            k,
            target_groups: FxHashMap::default(),
            description,
            estimate,
        }
    }

    #[inline]
    fn write_binding_id(&self, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(self.core.current_target, ctx.graph_id).to_6_bytes();
        ctx.binding_id
            .write_bytes::<6>(self.end.binding_id_pos, &b6);
        if let Some(pv) = &self.path_var {
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl BindingIdIter for ShortestKGroupsWalksEnum {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.target_groups.clear();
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

            let Some(cur_idx) = self.core.next_level_state() else {
                ctx.check_interrupted()?;
                if !self.core.expand_level(ctx)? {
                    return Ok(false);
                }
                continue;
            };

            let cur = self.core.get_state(cur_idx, ctx);
            if self.core.dfa.is_final_state[cur.dfa_state as usize] {
                let accept = match self.target_groups.get_mut(&cur.node_id) {
                    None => {
                        self.target_groups.insert(cur.node_id, (1, cur.dist));
                        true
                    }
                    Some((num_groups, last_dist)) => {
                        if cur.dist == *last_dist {
                            true
                        } else if *num_groups < self.k {
                            *num_groups += 1;
                            *last_dist = cur.dist;
                            true
                        } else {
                            false
                        }
                    }
                };
                if accept {
                    self.core.current_target = cur.node_id;
                    self.core.start_enumeration(cur_idx, u64::MAX, ctx);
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
        PlanNode::new("PathShortestKGroupsWalksEnum")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
