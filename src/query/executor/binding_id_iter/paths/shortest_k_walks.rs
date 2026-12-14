use std::collections::VecDeque;
use std::collections::hash_map::Entry;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::FxHashMap;
use crate::query::executor::binding_id_iter::paths::all_shortest_walks::advance_dag_stack;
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
/// `SHORTEST k GROUPS WALKS` (both `Enum` and `Check`).
///
/// Guarantees termination even on cyclic graphs because each `(node_id, dfa_state)` pair can
/// accumulate at most `k` walks (for `SHORTEST k`) or `k` distinct distances (for `SHORTEST k GROUPS`).
#[derive(Debug)]
struct LevelDagCore {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    path_slot: Option<usize>,
    reversed: bool,
    local_arena: PathArena,
    visited: FxHashMap<(u64, u32, u32), u32>,
    open: VecDeque<u32>,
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
            visited: FxHashMap::default(),
            open: VecDeque::new(),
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
        self.visited.clear();
        self.open.clear();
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
        self.visited.insert((start_node_id, start_state, 0), 0);
        self.open.push_back(0);
        Ok(true)
    }

    fn get_state(&mut self, idx: u32, ctx: &mut ExecutionContext) -> DagState {
        match self.arena_mut(ctx) {
            PathArena::Dag { states, .. } => states[idx as usize],
            _ => unreachable!(),
        }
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
                let ns_key = (v, t.to);
                let level_key = (v, t.to, next_dist);

                // Check pruning policy before modifying the DAG.
                let cur_count_to_add = match &mut self.prune {
                    LevelDagPrune::Paths {
                        k,
                        state_path_counts,
                        total_paths,
                    } => {
                        let cur_cnt = state_path_counts[cur_idx as usize];
                        match total_paths.entry(ns_key) {
                            Entry::Occupied(mut occ) => {
                                if *occ.get() >= *k {
                                    continue;
                                }
                                *occ.get_mut() = occ.get().saturating_add(cur_cnt).min(*k);
                            }
                            Entry::Vacant(vac) => {
                                vac.insert(cur_cnt.min(*k));
                            }
                        }
                        cur_cnt
                    }
                    LevelDagPrune::Groups { k, state_groups } => match state_groups.entry(ns_key) {
                        Entry::Vacant(vac) => {
                            vac.insert((1, next_dist));
                            0
                        }
                        Entry::Occupied(mut occ) => {
                            let (num_groups, last_dist) = occ.get_mut();
                            if *last_dist == next_dist {
                                0
                            } else if *num_groups < *k {
                                *num_groups += 1;
                                *last_dist = next_dist;
                                0
                            } else {
                                continue;
                            }
                        }
                    },
                };

                match self.visited.entry(level_key) {
                    Entry::Occupied(occ) => {
                        let existing_idx = *occ.get();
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
                        if let LevelDagPrune::Paths {
                            k,
                            state_path_counts,
                            ..
                        } = &mut self.prune
                        {
                            let slot = &mut state_path_counts[existing_idx as usize];
                            *slot = slot.saturating_add(cur_count_to_add).min(*k);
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
                        if let LevelDagPrune::Paths {
                            k,
                            state_path_counts,
                            ..
                        } = &mut self.prune
                        {
                            state_path_counts.push(cur_count_to_add.min(*k));
                        }
                        vac.insert(new_idx);
                        self.open.push_back(new_idx);
                    }
                }
            }
        }
        Ok(())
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
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);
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

            let Some(cur_idx) = self.core.open.pop_front() else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let cur = self.core.get_state(cur_idx, ctx);
            self.core.expand_state(cur_idx, ctx)?;

            if self.core.dfa.is_final_state[cur.dfa_state as usize] {
                let already = self
                    .emitted_per_target
                    .get(&cur.node_id)
                    .copied()
                    .unwrap_or(0);
                if already < self.k {
                    self.core.current_target = cur.node_id;
                    self.core
                        .start_enumeration(cur_idx, self.k - already, ctx);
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

/// Lazy Volcano checker for `SHORTEST k WALKS` when both `start` and `end` are bound.
#[derive(Debug)]
pub struct ShortestKWalksCheck {
    core: LevelDagCore,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    k: u64,
    end_id: u64,
    emitted: u64,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl ShortestKWalksCheck {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: VarOr<NodeId>,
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
            end_id: 0,
            emitted: 0,
            description,
            estimate,
        }
    }
}

impl BindingIdIter for ShortestKWalksCheck {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.emitted = 0;
        let start_id = resolve_endpoint(&self.start, ctx);
        self.end_id = resolve_endpoint(&self.end, ctx);
        if self.core.dfa.is_final_state[self.core.dfa.start_state as usize]
            && !self.core.provider.node_exists(self.end_id)?
        {
            self.core.open.clear();
            self.core.enum_exhausted = true;
            return Ok(());
        }
        self.core.reset(start_id, ctx)?;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        loop {
            if !self.core.enum_exhausted {
                ctx.check_interrupted()?;
                if self.core.next_enumerated(ctx) {
                    self.emitted += 1;
                    if self.emitted >= self.k {
                        self.core.open.clear();
                        self.core.enum_exhausted = true;
                    }
                    if let Some(pv) = &self.path_var {
                        let pid = PathStore::path_id_for_slot(pv.id);
                        ctx.binding_id
                            .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
                    }
                    return Ok(true);
                }
            }

            if self.emitted >= self.k {
                return Ok(false);
            }

            let Some(cur_idx) = self.core.open.pop_front() else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let cur = self.core.get_state(cur_idx, ctx);
            self.core.expand_state(cur_idx, ctx)?;

            if cur.node_id == self.end_id && self.core.dfa.is_final_state[cur.dfa_state as usize] {
                self.core
                    .start_enumeration(cur_idx, self.k - self.emitted, ctx);
            }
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
        PlanNode::new("PathShortestKWalksCheck")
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
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);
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

            let Some(cur_idx) = self.core.open.pop_front() else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let cur = self.core.get_state(cur_idx, ctx);
            self.core.expand_state(cur_idx, ctx)?;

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

/// Lazy Volcano checker for `SHORTEST k GROUPS WALKS` when both `start` and `end` are bound.
#[derive(Debug)]
pub struct ShortestKGroupsWalksCheck {
    core: LevelDagCore,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    k: u64,
    end_id: u64,
    groups: Option<(u64, u32)>,
    description: String,
    estimate: Option<PlanEstimate>,
}

impl ShortestKGroupsWalksCheck {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: VarOr<NodeId>,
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
            end_id: 0,
            groups: None,
            description,
            estimate,
        }
    }
}

impl BindingIdIter for ShortestKGroupsWalksCheck {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.groups = None;
        let start_id = resolve_endpoint(&self.start, ctx);
        self.end_id = resolve_endpoint(&self.end, ctx);
        if self.core.dfa.is_final_state[self.core.dfa.start_state as usize]
            && !self.core.provider.node_exists(self.end_id)?
        {
            self.core.open.clear();
            self.core.enum_exhausted = true;
            return Ok(());
        }
        self.core.reset(start_id, ctx)?;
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

            let Some(cur_idx) = self.core.open.pop_front() else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let cur = self.core.get_state(cur_idx, ctx);
            if let Some((num_groups, last_dist)) = self.groups
                && num_groups >= self.k
                && cur.dist > last_dist
            {
                self.core.open.clear();
                return Ok(false);
            }

            if cur.node_id == self.end_id && self.core.dfa.is_final_state[cur.dfa_state as usize] {
                let accept = match self.groups {
                    None => {
                        self.groups = Some((1, cur.dist));
                        true
                    }
                    Some((_num_groups, last_dist)) if cur.dist == last_dist => true,
                    Some((num_groups, _)) if num_groups < self.k => {
                        self.groups = Some((num_groups + 1, cur.dist));
                        true
                    }
                    Some(_) => false,
                };
                if accept {
                    self.core.start_enumeration(cur_idx, u64::MAX, ctx);
                }
            }

            let can_expand = match self.groups {
                Some((num_groups, last_dist)) if num_groups >= self.k => cur.dist < last_dist,
                _ => true,
            };
            if can_expand {
                self.core.expand_state(cur_idx, ctx)?;
            }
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
        PlanNode::new("PathShortestKGroupsWalksCheck")
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
