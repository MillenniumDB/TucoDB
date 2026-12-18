//! Bidirectional layered walk search for `SHORTEST k WALKS` / `SHORTEST k GROUPS WALKS` when both
//! endpoints are bound.
//!
//! # Algorithm
//!
//! Each side (forward from `(start, start_state)`, backward from `(end, accepting_states)`) keeps a
//! *layered* predecessor DAG: one vertex per `(node_id, dfa_state, depth)`, so walks (which may
//! revisit nodes) are represented exactly. Vertex `x` in forward layer `a` carries `F_a(x)`, the
//! number of recorded walks reaching it (capped at `k`); backward layer `b` carries `B_b(x)`.
//!
//! Once forward depth `a` and backward depth `b` exist, the number of walks of every length
//! `L <= a + b` is `sum_x F_a'(x) * B_b'(x)` for the split `a' = min(a, L)`, `b' = L - a'` (each walk
//! is counted once: by its vertex at position `a'`). Lengths are tested in increasing order, and the
//! cheaper side is expanded whenever more lengths are needed.
//!
//! # Pruning (keeps both sides finite on cyclic graphs)
//!
//! - `WALKS`: a `(node, state)` that already has `>= k` recorded walks at strictly smaller depths
//!   gets no vertex at a deeper layer. Every walk through such a vertex is beaten by `k` strictly
//!   shorter walks that share its suffix (or prefix, on the backward side).
//! - `GROUPS`: a `(node, state)` already present in `k` shallower layers gets no deeper vertex,
//!   because every walk through it has `k` strictly shorter distinct lengths before it.
//!
//! By induction on length, the counts are exact for every length tested before the budget is met,
//! and once either side's newest layer is empty (and all lengths `<= a + b` were tested) no
//! further walk can belong to the answer, so the search stops. Matching walks are enumerated
//! lazily as `(fwd_prefix, bridge_edge, bwd_suffix)` through [`PathArena::BidirectionalDag`].

use std::collections::hash_map::Entry;
use std::ops::Range;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::FxHashMap;
use crate::query::executor::binding_id_iter::paths::all_shortest_walks::{
    BidirEnumState, DagFrontierEntry, MeetBridge, advance_bidir_meetings,
};
use crate::query::executor::binding_id_iter::paths::automaton::{RpqDfa, RpqTransition};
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

/// One side (forward or backward) of the layered bidirectional search. Arena states are appended
/// layer by layer, so layer `d` is the contiguous index range `layer_start[d]..layer_start[d + 1]`.
#[derive(Debug, Default)]
struct LayeredSide {
    layer_start: Vec<u32>,
    /// `(node_id, dfa_state, depth) -> arena state index`.
    index: FxHashMap<(u64, u32, u32), u32>,
    /// Recorded walks (capped at `k`) from this side's root(s) to each arena state.
    counts: Vec<u64>,
    /// Per `(node_id, dfa_state)` over completed layers: capped walk total (`WALKS`) or number of
    /// layers containing it (`GROUPS`).
    seen: FxHashMap<(u64, u32), u64>,
    /// Edges scanned so far (frontier-selection heuristic).
    work: u64,
    scratch: Vec<DagFrontierEntry>,
}

impl LayeredSide {
    fn clear(&mut self) {
        self.layer_start.clear();
        self.index.clear();
        self.counts.clear();
        self.seen.clear();
        self.work = 0;
    }

    #[inline]
    fn depth(&self) -> u32 {
        (self.layer_start.len() - 2) as u32
    }

    #[inline]
    fn layer(&self, d: u32) -> Range<usize> {
        self.layer_start[d as usize] as usize..self.layer_start[d as usize + 1] as usize
    }

    #[inline]
    fn last_layer_len(&self) -> usize {
        self.layer(self.depth()).len()
    }

    fn push_root(&mut self, states: &mut Vec<DagState>, node_id: u64, dfa_state: u32) {
        let idx = states.len() as u32;
        states.push(DagState {
            node_id,
            dfa_state,
            dist: 0,
            first_edge: NO_EDGE,
            last_edge: NO_EDGE,
        });
        self.index.insert((node_id, dfa_state, 0), idx);
        self.counts.push(1);
    }

    /// Closes the layer whose states are `states[layer_start.last()..]` and folds it into `seen`.
    fn seal_layer<const GROUPS: bool>(&mut self, states: &[DagState], k: u64) {
        let begin = self.layer_start.last().map_or(0, |&b| b as usize);
        if self.layer_start.is_empty() {
            self.layer_start.push(0);
        }
        self.layer_start.push(states.len() as u32);
        for (idx, st) in states.iter().enumerate().skip(begin) {
            let slot = self.seen.entry((st.node_id, st.dfa_state)).or_insert(0);
            *slot = if GROUPS {
                *slot + 1
            } else {
                slot.saturating_add(self.counts[idx]).min(k)
            };
        }
    }

    /// Expands the deepest layer by one step along `transitions` (`from_to_connections` forward,
    /// `reverse_connections` backward), streaming each `(dfa_state, transition)` run through one
    /// sorted B+Tree cursor.
    fn expand<const GROUPS: bool>(
        &mut self,
        states: &mut Vec<DagState>,
        edges: &mut Vec<PredEdge>,
        transitions: &[Vec<RpqTransition>],
        provider: &PathIndexProvider,
        k: u64,
    ) -> Result<()> {
        let next_depth = self.depth() + 1;
        self.scratch.clear();
        for idx in self.layer(self.depth()) {
            let st = states[idx];
            self.scratch.push(DagFrontierEntry {
                dfa_state: st.dfa_state,
                idx: idx as u32,
                node_id: st.node_id,
            });
        }
        if self.scratch.len() >= 2 {
            self.scratch
                .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
        }

        let Self {
            index,
            counts,
            seen,
            work,
            scratch,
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

            for &t in &transitions[s as usize] {
                let mut cursor =
                    provider.sorted_label_cursor(t.label_id, t.inverse, first_u, last_u)?;
                cursor.scan_all_sorted::<false, _, _, _>(
                    run,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        *work += 1;
                        if seen.get(&(v, t.to)).is_some_and(|&c| c >= k) {
                            return true;
                        }
                        let pred_count = counts[entry.idx as usize];
                        let e_idx = edges.len() as u32;
                        edges.push(PredEdge::new(entry.idx, edge_id, t.label_id, t.inverse));
                        match index.entry((v, t.to, next_depth)) {
                            Entry::Occupied(occ) => {
                                let si = *occ.get() as usize;
                                let st = &mut states[si];
                                edges[st.last_edge as usize].next_edge = e_idx;
                                st.last_edge = e_idx;
                                counts[si] = if GROUPS {
                                    1
                                } else {
                                    counts[si].saturating_add(pred_count).min(k)
                                };
                            }
                            Entry::Vacant(vac) => {
                                vac.insert(states.len() as u32);
                                states.push(DagState {
                                    node_id: v,
                                    dfa_state: t.to,
                                    dist: next_depth,
                                    first_edge: e_idx,
                                    last_edge: e_idx,
                                });
                                counts.push(if GROUPS { 1 } else { pred_count.min(k) });
                            }
                        }
                        true
                    },
                )?;
            }
        }

        self.seal_layer::<GROUPS>(states, k);
        Ok(())
    }
}

/// Fills `pairs` with `(fwd_idx, bwd_idx)` for every `(node, dfa_state)` present in both forward
/// layer `a` and backward layer `b`, returning the (saturating) number of walks through them.
fn meet_layers(
    fwd: &LayeredSide,
    fwd_states: &[DagState],
    bwd: &LayeredSide,
    bwd_states: &[DagState],
    a: u32,
    b: u32,
    pairs: &mut Vec<(u32, u32)>,
) -> u64 {
    pairs.clear();
    let mut total = 0u64;
    let fr = fwd.layer(a);
    let br = bwd.layer(b);
    if fr.len() <= br.len() {
        for fi in fr {
            let st = fwd_states[fi];
            if let Some(&bi) = bwd.index.get(&(st.node_id, st.dfa_state, b)) {
                pairs.push((fi as u32, bi));
                total =
                    total.saturating_add(fwd.counts[fi].saturating_mul(bwd.counts[bi as usize]));
            }
        }
    } else {
        for bi in br {
            let st = bwd_states[bi];
            if let Some(&fi) = fwd.index.get(&(st.node_id, st.dfa_state, a)) {
                pairs.push((fi, bi as u32));
                total =
                    total.saturating_add(fwd.counts[fi as usize].saturating_mul(bwd.counts[bi]));
            }
        }
    }
    total
}

/// Bidirectional checker for `SHORTEST k WALKS` (`GROUPS == false`) and `SHORTEST k GROUPS WALKS`
/// (`GROUPS == true`) when both `start` and `end` are bound. See the module docs for the algorithm.
#[derive(Debug)]
pub struct BidirShortestKCheck<const GROUPS: bool> {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    k: u64,
    description: String,
    estimate: Option<PlanEstimate>,

    local_arena: PathArena,
    fwd: LayeredSide,
    bwd: LayeredSide,
    meetings: Vec<MeetBridge>,
    pairs: Vec<(u32, u32)>,
    enum_state: BidirEnumState,
    searched: bool,
    zero_hop_pending: bool,
    emitted: u64,
}

/// `SHORTEST k WALKS` with both endpoints bound.
pub type ShortestKWalksCheck = BidirShortestKCheck<false>;
/// `SHORTEST k GROUPS WALKS` with both endpoints bound.
pub type ShortestKGroupsWalksCheck = BidirShortestKCheck<true>;

impl<const GROUPS: bool> BidirShortestKCheck<GROUPS> {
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
        Self {
            provider,
            dfa,
            start,
            end,
            path_var,
            reversed,
            k,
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
            fwd: LayeredSide::default(),
            bwd: LayeredSide::default(),
            meetings: Vec::new(),
            pairs: Vec::new(),
            enum_state: BidirEnumState::new(),
            searched: false,
            zero_hop_pending: false,
            emitted: 0,
        }
    }

    fn arena<'a>(
        path_var: &Option<Var>,
        local: &'a mut PathArena,
        ctx: &'a mut ExecutionContext,
    ) -> &'a mut PathArena {
        match path_var {
            Some(pv) => ctx.path_store.slot_mut(pv.id),
            None => local,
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

    fn run_search(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        let start_id = resolve_endpoint(&self.start, ctx);
        let end_id = resolve_endpoint(&self.end, ctx);
        let graph_id = ctx.graph_id;

        self.fwd.clear();
        self.bwd.clear();
        self.meetings.clear();
        self.enum_state.reset();
        self.zero_hop_pending = false;
        self.emitted = 0;
        self.reset_arena(ctx);

        // Only nullable DFAs need `node_name` lookups (non-nullable DFAs produce 0 edges for a
        // nonexistent endpoint).
        let start_state = self.dfa.start_state;
        let nullable = self.dfa.is_final_state[start_state as usize];
        if nullable
            && (!self.provider.node_exists(end_id)?
                || (start_id != end_id && !self.provider.node_exists(start_id)?))
        {
            return Ok(());
        }

        let k = self.k;
        // `found` counts walks (`WALKS`) or distinct lengths (`GROUPS`) selected so far.
        let mut found: u64 = 0;
        {
            let arena = Self::arena(&self.path_var, &mut self.local_arena, ctx);
            let PathArena::BidirectionalDag {
                fwd_states,
                bwd_states,
                fwd_stack,
                active_bridge,
                ..
            } = arena
            else {
                unreachable!()
            };
            self.fwd.push_root(fwd_states, start_id, start_state);
            self.fwd.seal_layer::<GROUPS>(fwd_states, k);
            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    self.bwd.push_root(bwd_states, end_id, s as u32);
                }
            }
            self.bwd.seal_layer::<GROUPS>(bwd_states, k);

            if start_id == end_id && nullable {
                fwd_stack.push((0, NO_EDGE));
                *active_bridge = None;
                self.zero_hop_pending = true;
                found = 1;
            }
        }

        if found < k {
            let mut fwd_deg: u64 = 0;
            for t in &self.dfa.from_to_connections[start_state as usize] {
                fwd_deg = fwd_deg
                    .saturating_add(self.provider.degree_hint(start_id, t.label_id, t.inverse)?);
            }
            let mut bwd_deg: u64 = 0;
            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    for t in &self.dfa.reverse_connections[s] {
                        bwd_deg = bwd_deg.saturating_add(
                            self.provider.degree_hint(end_id, t.label_id, t.inverse)?,
                        );
                    }
                }
            }
            if fwd_deg == 0 || bwd_deg == 0 {
                return Ok(());
            }
            self.fwd.work = fwd_deg;
            self.bwd.work = bwd_deg;
        }

        let mut next_len: u32 = 1;
        while found < k {
            ctx.check_interrupted()?;
            let arena = Self::arena(&self.path_var, &mut self.local_arena, ctx);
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

            let (a, b) = (self.fwd.depth(), self.bwd.depth());
            while next_len <= a + b && found < k {
                let fa = a.min(next_len);
                let fb = next_len - fa;
                let walks = meet_layers(
                    &self.fwd,
                    fwd_states,
                    &self.bwd,
                    bwd_states,
                    fa,
                    fb,
                    &mut self.pairs,
                );
                if walks > 0 {
                    // Each walk is cut at its vertex `x` at position `fa`: emit it as
                    // `(prefix to x's predecessor, bridge edge into x, x -> end)` or, when
                    // `fa == 0`, as `(start, bridge edge out of x, x's successor -> end)`.
                    for &(fi, bi) in &self.pairs {
                        if fa >= 1 {
                            let mut e = fwd_states[fi as usize].first_edge;
                            while e != NO_EDGE {
                                let pe = fwd_edges[e as usize];
                                self.meetings.push(MeetBridge {
                                    fwd_idx: pe.prev_state,
                                    bwd_idx: bi,
                                    bridge: BidirBridge::new(
                                        pe.edge_id(),
                                        pe.label_id(graph_id),
                                        pe.inverse(),
                                    ),
                                });
                                e = pe.next_edge;
                            }
                        } else {
                            let mut e = bwd_states[bi as usize].first_edge;
                            while e != NO_EDGE {
                                let pe = bwd_edges[e as usize];
                                self.meetings.push(MeetBridge {
                                    fwd_idx: fi,
                                    bwd_idx: pe.prev_state,
                                    bridge: BidirBridge::new(
                                        pe.edge_id(),
                                        pe.label_id(graph_id),
                                        !pe.inverse(),
                                    ),
                                });
                                e = pe.next_edge;
                            }
                        }
                    }
                    found = found.saturating_add(if GROUPS { 1 } else { walks });
                }
                next_len += 1;
            }
            if found >= k {
                break;
            }

            // Every length `<= a + b` is tested; an exhausted side means no longer walk can
            // still be part of the answer (see module docs).
            if self.fwd.last_layer_len() == 0 || self.bwd.last_layer_len() == 0 {
                break;
            }

            let fwd_cost = self
                .fwd
                .work
                .saturating_add(self.fwd.last_layer_len() as u64);
            let bwd_cost = self
                .bwd
                .work
                .saturating_add(self.bwd.last_layer_len() as u64);
            if fwd_cost <= bwd_cost {
                self.fwd.expand::<GROUPS>(
                    fwd_states,
                    fwd_edges,
                    &self.dfa.from_to_connections,
                    &self.provider,
                    k,
                )?;
            } else {
                self.bwd.expand::<GROUPS>(
                    bwd_states,
                    bwd_edges,
                    &self.dfa.reverse_connections,
                    &self.provider,
                    k,
                )?;
            }
        }
        Ok(())
    }

    #[inline]
    fn write_path_id(&self, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl<const GROUPS: bool> BindingIdIter for BidirShortestKCheck<GROUPS> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.searched = false;
        self.zero_hop_pending = false;
        self.emitted = 0;
        self.meetings.clear();
        self.enum_state.reset();
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if !self.searched {
            self.searched = true;
            self.run_search(ctx)?;
        }
        if !GROUPS && self.emitted >= self.k {
            return Ok(false);
        }

        if self.zero_hop_pending {
            self.zero_hop_pending = false;
            self.emitted += 1;
            self.write_path_id(ctx);
            return Ok(true);
        }

        ctx.check_interrupted()?;
        let arena = Self::arena(&self.path_var, &mut self.local_arena, ctx);
        if advance_bidir_meetings(arena, &self.meetings, &mut self.enum_state) {
            self.emitted += 1;
            self.write_path_id(ctx);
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
        let name = if GROUPS {
            "PathShortestKGroupsWalksCheck"
        } else {
            "PathShortestKWalksCheck"
        };
        PlanNode::new(name)
            .with_details(format!("{} [bidirectional]", self.description))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
