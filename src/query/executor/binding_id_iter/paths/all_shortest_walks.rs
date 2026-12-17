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
    BidirBridge, DagState, NO_EDGE, PathArena, PathStore, PredEdge,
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

#[derive(Debug, Clone, Copy)]
pub(crate) struct DagFrontierEntry {
    pub(crate) dfa_state: u32,
    pub(crate) idx: u32,
    pub(crate) node_id: u64,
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
    cur_level: Vec<DagFrontierEntry>,
    next_level: Vec<DagFrontierEntry>,
    emit_pos: usize,
    cur_dist: u32,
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
            cur_level: Vec::new(),
            next_level: Vec::new(),
            emit_pos: 0,
            cur_dist: 0,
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
        self.cur_level.clear();
        self.next_level.clear();
        self.emit_pos = 0;
        self.cur_dist = 0;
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
        self.cur_level.push(DagFrontierEntry {
            dfa_state: start_state,
            idx: 0,
            node_id: start_node_id,
        });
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

    /// Expands the entire sorted `cur_level` into `next_level` using pinned-leaf
    /// `SortedLabelCursor::scan_all_sorted` per `(dfa_state, transition)` run, then swaps
    /// `cur_level` and `next_level`.
    fn expand_current_level(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cur_level.is_empty() {
            return Ok(false);
        }
        let next_dist = self.cur_dist + 1;
        self.next_level.clear();

        let arena = if let Some(slot) = self.path_slot {
            ctx.path_store.slot_mut(slot)
        } else {
            &mut self.local_arena
        };
        let PathArena::Dag { states, edges, .. } = arena else {
            unreachable!()
        };

        if self.cur_level.len() >= 2 {
            self.cur_level
                .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
        }

        let mut pos = 0;
        while pos < self.cur_level.len() {
            let s = self.cur_level[pos].dfa_state;
            let run_start = pos;
            pos += 1;
            while pos < self.cur_level.len() && self.cur_level[pos].dfa_state == s {
                pos += 1;
            }
            let run = &self.cur_level[run_start..pos];
            let first_u = run[0].node_id;
            let last_u = run[run.len() - 1].node_id;

            for t in &self.dfa.from_to_connections[s as usize] {
                let mut cursor = self.provider.sorted_label_cursor(
                    t.label_id,
                    t.inverse,
                    first_u,
                    last_u,
                )?;
                let visited = &mut self.visited;
                let next_level = &mut self.next_level;
                cursor.scan_all_sorted::<false, _, _, _>(
                    run,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        record_dag_edge(
                            visited,
                            states,
                            edges,
                            next_level,
                            entry.idx,
                            v,
                            t.to,
                            next_dist,
                            edge_id,
                            t.label_id,
                            t.inverse,
                        );
                        true
                    },
                )?;
            }
        }

        self.cur_level.clear();
        std::mem::swap(&mut self.cur_level, &mut self.next_level);
        self.cur_dist = next_dist;
        self.emit_pos = 0;
        Ok(!self.cur_level.is_empty())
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

            while self.core.emit_pos < self.core.cur_level.len() {
                let cur_idx = self.core.cur_level[self.core.emit_pos].idx;
                self.core.emit_pos += 1;
                let cur = self.core.get_state(cur_idx, ctx);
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
                        break;
                    }
                }
            }

            if !self.core.enum_exhausted {
                continue;
            }

            ctx.check_interrupted()?;
            if !self.core.expand_current_level(ctx)? {
                return Ok(false);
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

/// A `(fwd_state, bridge_edge, bwd_state)` meeting between a forward and a backward DAG.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MeetBridge {
    pub(crate) fwd_idx: u32,
    pub(crate) bwd_idx: u32,
    pub(crate) bridge: BidirBridge,
}

/// Cursor state for lazily enumerating every `(fwd_dag_path x bridge x bwd_dag_path)` walk over a
/// list of [`MeetBridge`]s stored alongside a [`PathArena::BidirectionalDag`].
#[derive(Debug)]
pub(crate) struct BidirEnumState {
    meet_pos: usize,
    fwd_started: bool,
    fwd_exhausted: bool,
    bwd_started: bool,
    bwd_exhausted: bool,
    active_bwd_root: u32,
}

impl BidirEnumState {
    pub(crate) const fn new() -> Self {
        Self {
            meet_pos: 0,
            fwd_started: false,
            fwd_exhausted: true,
            bwd_started: false,
            bwd_exhausted: true,
            active_bwd_root: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }
}

/// Advances `st` to the next walk over `meetings`, leaving it in the arena's `fwd_stack`,
/// `bwd_stack` and `active_bridge`. Returns `false` once every meeting is exhausted.
pub(crate) fn advance_bidir_meetings(
    arena: &mut PathArena,
    meetings: &[MeetBridge],
    st: &mut BidirEnumState,
) -> bool {
    let PathArena::BidirectionalDag {
        fwd_states,
        fwd_edges,
        bwd_states,
        bwd_edges,
        fwd_stack,
        bwd_stack,
        active_bridge,
        ..
    } = arena
    else {
        unreachable!()
    };

    loop {
        if !st.bwd_exhausted
            && advance_dag_stack(
                bwd_states,
                bwd_edges,
                bwd_stack,
                &mut st.bwd_started,
                &mut st.bwd_exhausted,
            )
        {
            return true;
        }

        if !st.fwd_exhausted
            && advance_dag_stack(
                fwd_states,
                fwd_edges,
                fwd_stack,
                &mut st.fwd_started,
                &mut st.fwd_exhausted,
            )
        {
            bwd_stack.clear();
            bwd_stack.push((st.active_bwd_root, NO_EDGE));
            st.bwd_started = false;
            st.bwd_exhausted = false;
            continue;
        }

        if st.meet_pos >= meetings.len() {
            return false;
        }
        let m = meetings[st.meet_pos];
        st.meet_pos += 1;
        *active_bridge = Some(m.bridge);
        st.active_bwd_root = m.bwd_idx;

        fwd_stack.clear();
        fwd_stack.push((m.fwd_idx, NO_EDGE));
        st.fwd_started = false;
        st.fwd_exhausted = false;
        st.bwd_exhausted = true;
    }
}

/// Helper to insert/append a predecessor edge in a level-synchronous shortest-path DAG.
#[inline]
#[allow(clippy::too_many_arguments)]
fn record_dag_edge(
    visited: &mut FxHashMap<(u64, u32), u32>,
    states: &mut Vec<DagState>,
    edges: &mut Vec<PredEdge>,
    next_frontier: &mut Vec<DagFrontierEntry>,
    cur_idx: u32,
    v: u64,
    to_state: u32,
    next_dist: u32,
    edge_id: u64,
    label_id: crate::catalog::ids::LabelId,
    inverse: bool,
) {
    match visited.entry((v, to_state)) {
        Entry::Occupied(occ) => {
            let existing_idx = *occ.get();
            if states[existing_idx as usize].dist == next_dist {
                let e_idx = edges.len() as u32;
                edges.push(PredEdge::new(cur_idx, edge_id, label_id, inverse));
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
            edges.push(PredEdge::new(cur_idx, edge_id, label_id, inverse));
            let new_idx = states.len() as u32;
            states.push(DagState {
                node_id: v,
                dfa_state: to_state,
                dist: next_dist,
                first_edge: e_idx,
                last_edge: e_idx,
            });
            vac.insert(new_idx);
            next_frontier.push(DagFrontierEntry {
                dfa_state: to_state,
                idx: new_idx,
                node_id: v,
            });
        }
    }
}

/// Work-balanced bidirectional Volcano checker for `ALL SHORTEST` walks when both `start` and
/// `end` are bound.
///
/// Expands the cheaper frontier (by edge work + frontier size) with sorted-frontier B+Tree
/// leapfrog seeking (`SortedLabelCursor`), stops immediately after completing the first level
/// where the forward and backward DAGs meet (`O(b^(d/2))` instead of `O(b^d)`), and lazily
/// enumerates every `(fwd_dag_path, bridge, bwd_dag_path)` combination via
/// [`PathArena::BidirectionalDag`].
#[derive(Debug)]
pub struct AllShortestWalksCheck {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    description: String,
    estimate: Option<PlanEstimate>,

    local_arena: PathArena,
    fwd_visited: FxHashMap<(u64, u32), u32>,
    bwd_visited: FxHashMap<(u64, u32), u32>,
    fwd_frontier: Vec<DagFrontierEntry>,
    bwd_frontier: Vec<DagFrontierEntry>,
    next_frontier: Vec<DagFrontierEntry>,
    meetings: Vec<MeetBridge>,

    searched: bool,
    zero_hop_pending: bool,
    enum_state: BidirEnumState,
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
        Self {
            provider,
            dfa,
            start,
            end,
            path_var,
            reversed,
            description,
            estimate,
            local_arena: PathArena::BidirectionalDag {
                fwd_states: Vec::new(),
                fwd_edges: Vec::new(),
                bwd_states: Vec::new(),
                bwd_edges: Vec::new(),
                fwd_stack: Vec::new(),
                bwd_stack: Vec::new(),
                active_bridge: None,
                reversed,
            },
            fwd_visited: FxHashMap::default(),
            bwd_visited: FxHashMap::default(),
            fwd_frontier: Vec::new(),
            bwd_frontier: Vec::new(),
            next_frontier: Vec::new(),
            meetings: Vec::new(),
            searched: false,
            zero_hop_pending: false,
            enum_state: BidirEnumState::new(),
        }
    }

    fn reset_arena(&mut self, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            ctx.path_store.reset_bidirectional_dag(pv.id, self.reversed);
        } else if let PathArena::BidirectionalDag {
            fwd_states,
            fwd_edges,
            bwd_states,
            bwd_edges,
            fwd_stack,
            bwd_stack,
            active_bridge,
            reversed,
        } = &mut self.local_arena
        {
            fwd_states.clear();
            fwd_edges.clear();
            bwd_states.clear();
            bwd_edges.clear();
            fwd_stack.clear();
            bwd_stack.clear();
            *active_bridge = None;
            *reversed = self.reversed;
        }
    }

    fn run_bidirectional_dag_search(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        let start_id = resolve_endpoint(&self.start, ctx);
        let end_id = resolve_endpoint(&self.end, ctx);

        self.fwd_visited.clear();
        self.bwd_visited.clear();
        self.fwd_frontier.clear();
        self.bwd_frontier.clear();
        self.meetings.clear();
        self.zero_hop_pending = false;
        self.enum_state.reset();
        self.reset_arena(ctx);

        // 0-length optimal check
        if start_id == end_id && self.dfa.is_final_state[self.dfa.start_state as usize] {
            if !self.provider.node_exists(start_id)? {
                return Ok(());
            }
            let arena = if let Some(pv) = &self.path_var {
                ctx.path_store.slot_mut(pv.id)
            } else {
                &mut self.local_arena
            };
            if let PathArena::BidirectionalDag {
                fwd_states,
                fwd_stack,
                active_bridge,
                ..
            } = arena
            {
                fwd_states.push(DagState {
                    node_id: start_id,
                    dfa_state: self.dfa.start_state,
                    dist: 0,
                    first_edge: NO_EDGE,
                    last_edge: NO_EDGE,
                });
                fwd_stack.push((0, NO_EDGE));
                *active_bridge = None;
            }
            self.zero_hop_pending = true;
            return Ok(());
        }

        // Seed forward root (start_id, start_state) and backward roots (end_id, accepting_states)
        {
            let arena = if let Some(pv) = &self.path_var {
                ctx.path_store.slot_mut(pv.id)
            } else {
                &mut self.local_arena
            };
            let PathArena::BidirectionalDag {
                fwd_states,
                bwd_states,
                ..
            } = arena
            else {
                unreachable!()
            };

            fwd_states.push(DagState {
                node_id: start_id,
                dfa_state: self.dfa.start_state,
                dist: 0,
                first_edge: NO_EDGE,
                last_edge: NO_EDGE,
            });
            self.fwd_visited.insert((start_id, self.dfa.start_state), 0);
            self.fwd_frontier.push(DagFrontierEntry {
                dfa_state: self.dfa.start_state,
                idx: 0,
                node_id: start_id,
            });

            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    let s = s as u32;
                    let idx = bwd_states.len() as u32;
                    bwd_states.push(DagState {
                        node_id: end_id,
                        dfa_state: s,
                        dist: 0,
                        first_edge: NO_EDGE,
                        last_edge: NO_EDGE,
                    });
                    self.bwd_visited.insert((end_id, s), idx);
                    self.bwd_frontier.push(DagFrontierEntry {
                        dfa_state: s,
                        idx,
                        node_id: end_id,
                    });
                }
            }
        }

        let mut fwd_deg: u64 = 0;
        for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
            fwd_deg = fwd_deg.saturating_add(
                self.provider
                    .degree_hint(start_id, t.label_id, t.inverse)?,
            );
        }
        let mut bwd_deg: u64 = 0;
        for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
            if is_acc {
                for t in &self.dfa.reverse_connections[s] {
                    bwd_deg = bwd_deg.saturating_add(
                        self.provider
                            .degree_hint(end_id, t.label_id, t.inverse)?,
                    );
                }
            }
        }
        if fwd_deg == 0 || bwd_deg == 0 {
            return Ok(());
        }

        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;
        let mut fwd_depth: u32 = 0;
        let mut bwd_depth: u32 = 0;

        while !self.fwd_frontier.is_empty() && !self.bwd_frontier.is_empty() {
            ctx.check_interrupted()?;

            let arena = if let Some(pv) = &self.path_var {
                ctx.path_store.slot_mut(pv.id)
            } else {
                &mut self.local_arena
            };
            let PathArena::BidirectionalDag {
                fwd_states,
                fwd_edges,
                bwd_states,
                bwd_edges,
                ..
            } = arena
            else {
                unreachable!()
            };

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier.len() as u64);

            if expand_fwd {
                let next_dist = fwd_depth + 1;
                self.next_frontier.clear();
                if self.fwd_frontier.len() >= 2 {
                    self.fwd_frontier
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let mut pos = 0;
                while pos < self.fwd_frontier.len() {
                    let s = self.fwd_frontier[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.fwd_frontier.len() && self.fwd_frontier[pos].dfa_state == s {
                        pos += 1;
                    }
                    let run = &self.fwd_frontier[run_start..pos];
                    let first_u = run[0].node_id;
                    let last_u = run[run.len() - 1].node_id;

                    for t in &self.dfa.from_to_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let fwd_visited = &mut self.fwd_visited;
                        let bwd_visited = &self.bwd_visited;
                        let next_frontier = &mut self.next_frontier;
                        let meetings = &mut self.meetings;
                        cursor.scan_all_sorted::<false, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                fwd_work += 1;
                                if let Some(&bwd_idx) = bwd_visited.get(&(v, t.to)) {
                                    meetings.push(MeetBridge {
                                        fwd_idx: entry.idx,
                                        bwd_idx,
                                        bridge: BidirBridge::new(edge_id, t.label_id, t.inverse),
                                    });
                                } else if meetings.is_empty() {
                                    record_dag_edge(
                                        fwd_visited,
                                        fwd_states,
                                        fwd_edges,
                                        next_frontier,
                                        entry.idx,
                                        v,
                                        t.to,
                                        next_dist,
                                        edge_id,
                                        t.label_id,
                                        t.inverse,
                                    );
                                }
                                true
                            },
                        )?;
                    }
                }

                if !self.meetings.is_empty() {
                    // All shortest walks have exact length `fwd_depth + 1 + bwd_depth`.
                    break;
                }
                fwd_depth = next_dist;
                std::mem::swap(&mut self.fwd_frontier, &mut self.next_frontier);
            } else {
                let next_dist = bwd_depth + 1;
                self.next_frontier.clear();
                if self.bwd_frontier.len() >= 2 {
                    self.bwd_frontier
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let mut pos = 0;
                while pos < self.bwd_frontier.len() {
                    let s = self.bwd_frontier[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.bwd_frontier.len() && self.bwd_frontier[pos].dfa_state == s {
                        pos += 1;
                    }
                    let run = &self.bwd_frontier[run_start..pos];
                    let first_u = run[0].node_id;
                    let last_u = run[run.len() - 1].node_id;

                    for t in &self.dfa.reverse_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let fwd_visited = &self.fwd_visited;
                        let bwd_visited = &mut self.bwd_visited;
                        let next_frontier = &mut self.next_frontier;
                        let meetings = &mut self.meetings;
                        cursor.scan_all_sorted::<false, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                bwd_work += 1;
                                if let Some(&fwd_idx) = fwd_visited.get(&(v, t.to)) {
                                    // `t.inverse` is backward direction `u -> v`, so forward `v -> u` is `!t.inverse`.
                                    meetings.push(MeetBridge {
                                        fwd_idx,
                                        bwd_idx: entry.idx,
                                        bridge: BidirBridge::new(edge_id, t.label_id, !t.inverse),
                                    });
                                } else if meetings.is_empty() {
                                    record_dag_edge(
                                        bwd_visited,
                                        bwd_states,
                                        bwd_edges,
                                        next_frontier,
                                        entry.idx,
                                        v,
                                        t.to,
                                        next_dist,
                                        edge_id,
                                        t.label_id,
                                        t.inverse,
                                    );
                                }
                                true
                            },
                        )?;
                    }
                }

                if !self.meetings.is_empty() {
                    break;
                }
                bwd_depth = next_dist;
                std::mem::swap(&mut self.bwd_frontier, &mut self.next_frontier);
            }
        }

        Ok(())
    }

    fn advance_bidirectional_enumeration(&mut self, ctx: &mut ExecutionContext) -> bool {
        let arena = if let Some(pv) = &self.path_var {
            ctx.path_store.slot_mut(pv.id)
        } else {
            &mut self.local_arena
        };
        advance_bidir_meetings(arena, &self.meetings, &mut self.enum_state)
    }
}

impl BindingIdIter for AllShortestWalksCheck {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.searched = false;
        self.zero_hop_pending = false;
        self.enum_state.reset();
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if !self.searched {
            self.searched = true;
            self.run_bidirectional_dag_search(ctx)?;
        }

        if self.zero_hop_pending {
            self.zero_hop_pending = false;
            if let Some(pv) = &self.path_var {
                let pid = PathStore::path_id_for_slot(pv.id);
                ctx.binding_id
                    .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
            }
            return Ok(true);
        }

        ctx.check_interrupted()?;
        if self.advance_bidirectional_enumeration(ctx) {
            if let Some(pv) = &self.path_var {
                let pid = PathStore::path_id_for_slot(pv.id);
                ctx.binding_id
                    .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
            }
            return Ok(true);
        }

        Ok(false)
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            ctx.binding_id.fill_zeros(pv.binding_id_pos, 4);
            ctx.binding.set(pv, Value::Null);
        }
    }

    fn explain(&self) -> PlanNode {
        PlanNode::new("PathAllShortestCheck")
            .with_details(format!("{} [bidirectional]", self.description))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
