use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::automaton::{RpqDfa, SingleLabelClosure};
use crate::query::executor::binding_id_iter::paths::index_provider::{
    PathIndexProvider, SortedLabelCursor, WideAltBptCursor,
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
/// - No `dfa_state` in frontier or `visited` — uses an adaptive 1-bit-per-node [`NodeVisitedSet`].
/// - Every newly discovered node is immediately a shortest-path solution (no `is_final_state`
///   or `reached_final` checks).
/// - Sorts each BFS level by `node_id` and streams lazily through a single [`SortedLabelCursor`]
///   so consecutive nodes share pinned leaf pages without root-to-leaf B+Tree descents.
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

    cur_idx: Vec<(u64, u32)>,
    next_idx: Vec<(u64, u32)>,
    pending_idx: Vec<(u64, u32)>,
    cur_nodes: Vec<u64>,
    next_nodes: Vec<u64>,
    pending_nodes: Vec<u64>,
    cur_pos: usize,
    pending_pos: usize,

    visited: NodeVisitedSet,
    first_next: bool,
    cursor: Option<SortedLabelCursor>,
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
            cur_idx: Vec::new(),
            next_idx: Vec::new(),
            pending_idx: Vec::new(),
            cur_nodes: Vec::new(),
            next_nodes: Vec::new(),
            pending_nodes: Vec::new(),
            cur_pos: 0,
            pending_pos: 0,
            visited: NodeVisitedSet::new(upper),
            first_next: false,
            cursor: None,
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
        self.cur_idx.clear();
        self.next_idx.clear();
        self.pending_idx.clear();
        self.cur_nodes.clear();
        self.next_nodes.clear();
        self.pending_nodes.clear();
        self.cur_pos = 0;
        self.pending_pos = 0;
        self.visited.reset(self.provider.node_id_upper_bound());
        self.cursor = None;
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
            self.cur_idx.push((start_node_id, 0));
        } else {
            self.cur_nodes.push(start_node_id);
        }

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if MATERIALIZE_PATH {
            if self.pending_pos < self.pending_idx.len() {
                let (reached_id, idx) = self.pending_idx[self.pending_pos];
                self.pending_pos += 1;
                self.write_end_and_path_id(reached_id, idx, ctx);
                return Ok(true);
            }
        } else if self.pending_pos < self.pending_nodes.len() {
            let reached_id = self.pending_nodes[self.pending_pos];
            self.pending_pos += 1;
            self.write_end_and_path_id(reached_id, NO_NODE, ctx);
            return Ok(true);
        }

        if self.first_next {
            self.first_next = false;
            if self.slc.nullable {
                let start_node_id = if MATERIALIZE_PATH {
                    let Some(&(nid, _)) = self.cur_idx.first() else {
                        return Ok(false);
                    };
                    nid
                } else {
                    let Some(&nid) = self.cur_nodes.first() else {
                        return Ok(false);
                    };
                    nid
                };

                if !self.provider.node_exists(start_node_id)? {
                    self.cur_idx.clear();
                    self.cur_nodes.clear();
                    return Ok(false);
                }
                self.write_end_and_path_id(start_node_id, 0, ctx);
                return Ok(true);
            }
        }

        loop {
            ctx.check_interrupted()?;

            let cur_len = if MATERIALIZE_PATH {
                self.cur_idx.len()
            } else {
                self.cur_nodes.len()
            };

            if self.cur_pos >= cur_len {
                self.cursor = None;
                if MATERIALIZE_PATH {
                    self.cur_idx.clear();
                    std::mem::swap(&mut self.cur_idx, &mut self.next_idx);
                    if self.cur_idx.is_empty() {
                        return Ok(false);
                    }
                    if self.cur_idx.len() >= 2 {
                        self.cur_idx.sort_unstable_by_key(|&(nid, _)| nid);
                    }
                } else {
                    self.cur_nodes.clear();
                    std::mem::swap(&mut self.cur_nodes, &mut self.next_nodes);
                    if self.cur_nodes.is_empty() {
                        return Ok(false);
                    }
                    if self.cur_nodes.len() >= 2 {
                        self.cur_nodes.sort_unstable();
                    }
                }
                self.cur_pos = 0;
            }

            if self.cursor.is_none() {
                let (first_u, last_u) = if MATERIALIZE_PATH {
                    (self.cur_idx[0].0, self.cur_idx[self.cur_idx.len() - 1].0)
                } else {
                    (self.cur_nodes[0], self.cur_nodes[self.cur_nodes.len() - 1])
                };
                self.cursor = Some(self.provider.sorted_label_cursor(
                    self.slc.label_id,
                    self.slc.inverse,
                    first_u,
                    last_u,
                )?);
            }

            let cursor = self.cursor.as_mut().unwrap();
            self.pending_pos = 0;

            if MATERIALIZE_PATH {
                self.pending_idx.clear();
                let slot = self.path_var.as_ref().unwrap().id;
                let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) else {
                    unreachable!()
                };
                let label_id = self.slc.label_id;
                let inverse = self.slc.inverse;
                let visited = &mut self.visited;
                let next_idx_buf = &mut self.next_idx;
                let pending = &mut self.pending_idx;
                cursor.scan_one_leaf::<true, _, _, _>(
                    &self.cur_idx,
                    &mut self.cur_pos,
                    |&(u, _)| u,
                    |&(_, cur_chain_idx), v, edge_id| {
                        if visited.insert(v) {
                            let next_idx = nodes.len() as u32;
                            nodes.push(ChainNode::new(
                                v,
                                edge_id,
                                label_id,
                                inverse,
                                0,
                                cur_chain_idx,
                            ));
                            next_idx_buf.push((v, next_idx));
                            pending.push((v, next_idx));
                        }
                        true
                    },
                )?;
                if !self.pending_idx.is_empty() {
                    let (reached_id, idx) = self.pending_idx[0];
                    self.pending_pos = 1;
                    self.write_end_and_path_id(reached_id, idx, ctx);
                    return Ok(true);
                }
            } else {
                self.pending_nodes.clear();
                let visited = &mut self.visited;
                let next_nodes_buf = &mut self.next_nodes;
                let pending = &mut self.pending_nodes;
                cursor.scan_one_leaf::<true, _, _, _>(
                    &self.cur_nodes,
                    &mut self.cur_pos,
                    |&u| u,
                    |_, v, _| {
                        if visited.insert(v) {
                            next_nodes_buf.push(v);
                            pending.push(v);
                        }
                        true
                    },
                )?;
                if !self.pending_nodes.is_empty() {
                    let reached_id = self.pending_nodes[0];
                    self.pending_pos = 1;
                    self.write_end_and_path_id(reached_id, NO_NODE, ctx);
                    return Ok(true);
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

#[derive(Debug, Clone, Copy)]
struct BfsLevelEntry {
    dfa_state: u32,
    idx: u32,
    node_id: u64,
}

/// Lazy Volcano BFS enumerator for `ANY` / `ANY SHORTEST` walks with one bound endpoint (`start`)
/// and one unbound endpoint (`end`).
///
/// - Sorts each BFS level by `(dfa_state, node_id)` and sweeps each `(dfa_state, transition)` run
///   through a single [`SortedLabelCursor`] for leaf-page locality without root-to-leaf descents.
/// - Pauses mid-cursor and resumes on the next `next()` call (`LIMIT k` short-circuits immediately).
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

    cur_level: Vec<BfsLevelEntry>,
    next_level: Vec<BfsLevelEntry>,
    pending: Vec<(u64, u32)>,
    pending_pos: usize,
    run_start: usize,
    run_end: usize,
    run_offset: usize,
    current_transition: usize,
    cursor: Option<SortedLabelCursor>,
    wide_cursor: Option<WideAltBptCursor>,

    visited: ProductVisitedSet,
    reached_final: NodeVisitedSet,
    first_next: bool,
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
            cur_level: Vec::new(),
            next_level: Vec::new(),
            pending: Vec::new(),
            pending_pos: 0,
            run_start: 0,
            run_end: 0,
            run_offset: 0,
            current_transition: 0,
            cursor: None,
            wide_cursor: None,
            visited: ProductVisitedSet::new(upper, num_states),
            reached_final: NodeVisitedSet::new(upper),
            first_next: false,
        }
    }

    #[inline]
    fn setup_run_end(&mut self) {
        let s = self.cur_level[self.run_start].dfa_state;
        let mut end = self.run_start + 1;
        while end < self.cur_level.len() && self.cur_level[end].dfa_state == s {
            end += 1;
        }
        self.run_end = end;
        self.run_offset = 0;
        self.current_transition = 0;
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
        self.cur_level.clear();
        self.next_level.clear();
        self.pending.clear();
        self.pending_pos = 0;
        self.visited.reset(upper);
        if MULTIPLE_FINAL {
            self.reached_final.reset(upper);
        }
        self.cursor = None;
        self.wide_cursor = None;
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
            self.cur_level.push(BfsLevelEntry {
                dfa_state: self.dfa.start_state,
                idx: 0,
                node_id: start_node_id,
            });
        } else {
            self.cur_level.push(BfsLevelEntry {
                dfa_state: self.dfa.start_state,
                idx: NO_NODE,
                node_id: start_node_id,
            });
        }
        self.run_start = 0;
        self.run_end = 1;
        self.run_offset = 0;

        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.pending_pos < self.pending.len() {
            let (reached_id, idx) = self.pending[self.pending_pos];
            self.pending_pos += 1;
            self.write_end_and_path_id(reached_id, idx, ctx);
            return Ok(true);
        }

        if self.first_next {
            self.first_next = false;
            let Some(&root) = self.cur_level.first() else {
                return Ok(false);
            };
            let start_node_id = root.node_id;

            // Only nullable DFAs need a `node_name` existence check (non-nullable DFAs naturally
            // produce 0 neighbors for a nonexistent node without an extra B+Tree lookup).
            if self.dfa.is_final_state[self.dfa.start_state as usize] {
                if !self.provider.node_exists(start_node_id)? {
                    self.cur_level.clear();
                    self.run_start = 0;
                    self.run_end = 0;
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

            if self.run_start >= self.cur_level.len() {
                self.cursor = None;
                self.wide_cursor = None;
                self.cur_level.clear();
                std::mem::swap(&mut self.cur_level, &mut self.next_level);
                if self.cur_level.is_empty() {
                    return Ok(false);
                }
                if self.cur_level.len() >= 2 {
                    self.cur_level
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }
                self.run_start = 0;
                self.setup_run_end();
            }

            let run_state = self.cur_level[self.run_start].dfa_state;
            let transitions = &self.dfa.from_to_connections[run_state as usize];

            if self.current_transition >= transitions.len() {
                self.cursor = None;
                self.wide_cursor = None;
                self.run_start = self.run_end;
                if self.run_start < self.cur_level.len() {
                    self.setup_run_end();
                }
                continue;
            }

            let run_len = self.run_end - self.run_start;
            if self.run_offset >= run_len {
                self.cursor = None;
                if self.wide_cursor.take().is_some() {
                    self.current_transition = transitions.len();
                } else {
                    self.current_transition += 1;
                }
                self.run_offset = 0;
                continue;
            }

            // Cold B+Tree wide-alternation fusion: when a DFA state has k >= 3 same-direction
            // transitions and none are hot in CSR, scan `from_to_label_edge` / `to_label_from_edge`
            // once per frontier instead of opening k separate `label_from_to_edge` cursors.
            if self.wide_cursor.is_none()
                && self.cursor.is_none()
                && self.current_transition == 0
                && self.run_offset == 0
                && transitions.len() >= 3
            {
                let first_u = self.cur_level[self.run_start].node_id;
                let last_u = self.cur_level[self.run_end - 1].node_id;
                self.wide_cursor =
                    self.provider
                        .try_wide_alt_cursor(transitions, first_u, last_u, run_len)?;
            }

            if let Some(wc) = self.wide_cursor.as_mut() {
                let inverse = transitions[0].inverse;
                let is_final_state = &self.dfa.is_final_state;
                self.pending.clear();
                self.pending_pos = 0;

                let run = &self.cur_level[self.run_start..self.run_end];
                let visited = &mut self.visited;
                let reached_final = &mut self.reached_final;
                let next_level = &mut self.next_level;
                let pending = &mut self.pending;

                if MATERIALIZE_PATH {
                    let slot = self.path_var.as_ref().unwrap().id;
                    let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) else {
                        unreachable!()
                    };
                    wc.scan_one_leaf(
                        run,
                        &mut self.run_offset,
                        |e| e.node_id,
                        |entry, v, edge_id, label_id, target_state| {
                            if visited.insert((v, target_state)) {
                                let next_idx = nodes.len() as u32;
                                nodes.push(ChainNode::new(
                                    v,
                                    edge_id,
                                    label_id,
                                    inverse,
                                    target_state,
                                    entry.idx,
                                ));
                                next_level.push(BfsLevelEntry {
                                    dfa_state: target_state,
                                    idx: next_idx,
                                    node_id: v,
                                });
                                if is_final_state[target_state as usize]
                                    && (!MULTIPLE_FINAL || reached_final.insert(v))
                                {
                                    pending.push((v, next_idx));
                                }
                            }
                            true
                        },
                    )?;
                } else {
                    wc.scan_one_leaf(
                        run,
                        &mut self.run_offset,
                        |e| e.node_id,
                        |_, v, _, _, target_state| {
                            if visited.insert((v, target_state)) {
                                next_level.push(BfsLevelEntry {
                                    dfa_state: target_state,
                                    idx: NO_NODE,
                                    node_id: v,
                                });
                                if is_final_state[target_state as usize]
                                    && (!MULTIPLE_FINAL || reached_final.insert(v))
                                {
                                    pending.push((v, NO_NODE));
                                }
                            }
                            true
                        },
                    )?;
                }

                if !self.pending.is_empty() {
                    let (reached_id, idx) = self.pending[0];
                    self.pending_pos = 1;
                    self.write_end_and_path_id(reached_id, idx, ctx);
                    return Ok(true);
                }
                continue;
            }

            let t = transitions[self.current_transition];
            if self.cursor.is_none() {
                let first_u = self.cur_level[self.run_start].node_id;
                let last_u = self.cur_level[self.run_end - 1].node_id;
                self.cursor = Some(self.provider.sorted_label_cursor(
                    t.label_id,
                    t.inverse,
                    first_u,
                    last_u,
                )?);
            }

            let cursor = self.cursor.as_mut().unwrap();
            let target_is_final = self.dfa.is_final_state[t.to as usize];
            self.pending.clear();
            self.pending_pos = 0;

            let run = &self.cur_level[self.run_start..self.run_end];
            let visited = &mut self.visited;
            let reached_final = &mut self.reached_final;
            let next_level = &mut self.next_level;
            let pending = &mut self.pending;

            if MATERIALIZE_PATH {
                let slot = self.path_var.as_ref().unwrap().id;
                let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(slot) else {
                    unreachable!()
                };
                cursor.scan_one_leaf::<true, _, _, _>(
                    run,
                    &mut self.run_offset,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        if visited.insert((v, t.to)) {
                            let next_idx = nodes.len() as u32;
                            nodes.push(ChainNode::new(
                                v, edge_id, t.label_id, t.inverse, t.to, entry.idx,
                            ));
                            next_level.push(BfsLevelEntry {
                                dfa_state: t.to,
                                idx: next_idx,
                                node_id: v,
                            });
                            if target_is_final && (!MULTIPLE_FINAL || reached_final.insert(v)) {
                                pending.push((v, next_idx));
                            }
                        }
                        true
                    },
                )?;
            } else {
                cursor.scan_one_leaf::<true, _, _, _>(
                    run,
                    &mut self.run_offset,
                    |e| e.node_id,
                    |_, v, _| {
                        if visited.insert((v, t.to)) {
                            next_level.push(BfsLevelEntry {
                                dfa_state: t.to,
                                idx: NO_NODE,
                                node_id: v,
                            });
                            if target_is_final && (!MULTIPLE_FINAL || reached_final.insert(v)) {
                                pending.push((v, NO_NODE));
                            }
                        }
                        true
                    },
                )?;
            }

            if !self.pending.is_empty() {
                let (reached_id, idx) = self.pending[0];
                self.pending_pos = 1;
                self.write_end_and_path_id(reached_id, idx, ctx);
                return Ok(true);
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
    fwd_frontier_entry: Vec<BfsLevelEntry>,
    bwd_frontier_entry: Vec<BfsLevelEntry>,
    next_frontier_entry: Vec<BfsLevelEntry>,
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
            fwd_frontier_entry: Vec::new(),
            bwd_frontier_entry: Vec::new(),
            next_frontier_entry: Vec::new(),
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

        let fwd_deg = self
            .provider
            .degree_hint(start_id, slc.label_id, slc.inverse)?;
        if fwd_deg == 0 {
            return Ok(false);
        }
        let bwd_deg = self
            .provider
            .degree_hint(end_id, slc.label_id, !slc.inverse)?;
        if bwd_deg == 0 {
            return Ok(false);
        }
        // Hub-to-hub 1-hop short-circuit: avoid scanning a large hub adjacency list when a
        // direct edge already exists between two high-degree endpoints.
        if fwd_deg >= 64
            && bwd_deg >= 64
            && let Some(edge_id) =
                self.provider
                    .find_direct_edge(start_id, end_id, slc.label_id, slc.inverse)?
        {
            ctx.path_store.reset_bidirectional(slot, self.reversed);
            if let PathArena::Bidirectional {
                fwd,
                bwd,
                meet_fwd,
                meet_bwd,
                bridge,
                ..
            } = ctx.path_store.slot_mut(slot)
            {
                fwd.push(ChainNode::root(start_id, 0));
                bwd.push(ChainNode::root(end_id, 0));
                *meet_fwd = 0;
                *meet_bwd = 0;
                *bridge = Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
            }
            return Ok(true);
        }

        let upper = self.provider.node_id_upper_bound();
        ctx.path_store.reset_bidirectional(slot, self.reversed);
        self.fwd_nodes.reset(upper);
        self.bwd_nodes.reset(upper);
        self.fwd_frontier_entry.clear();
        self.bwd_frontier_entry.clear();

        {
            let PathArena::Bidirectional { fwd, bwd, .. } = ctx.path_store.slot_mut(slot) else {
                unreachable!()
            };
            fwd.push(ChainNode::root(start_id, 0));
            self.fwd_nodes.insert(start_id);
            self.fwd_frontier_entry.push(BfsLevelEntry {
                dfa_state: 0,
                idx: 0,
                node_id: start_id,
            });

            bwd.push(ChainNode::root(end_id, 0));
            self.bwd_nodes.insert(end_id);
            self.bwd_frontier_entry.push(BfsLevelEntry {
                dfa_state: 0,
                idx: 0,
                node_id: end_id,
            });
        }

        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;

        while !self.fwd_frontier_entry.is_empty() && !self.bwd_frontier_entry.is_empty() {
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

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_entry.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_entry.len() as u64);

            if expand_fwd {
                self.next_frontier_entry.clear();
                if self.fwd_frontier_entry.len() >= 2 {
                    self.fwd_frontier_entry
                        .sort_unstable_by_key(|e| e.node_id);
                }
                let first_u = self.fwd_frontier_entry[0].node_id;
                let last_u = self.fwd_frontier_entry[self.fwd_frontier_entry.len() - 1].node_id;
                let mut cursor = self.provider.sorted_label_cursor(
                    slc.label_id,
                    slc.inverse,
                    first_u,
                    last_u,
                )?;
                let fwd_nodes = &mut self.fwd_nodes;
                let bwd_nodes = &self.bwd_nodes;
                let next_frontier = &mut self.next_frontier_entry;
                let found = cursor.scan_all_sorted::<true, _, _, _>(
                    &self.fwd_frontier_entry,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        fwd_work += 1;
                        if bwd_nodes.contains(v) {
                            let bwd_idx = bwd
                                .iter()
                                .rposition(|e| e.node_id() == v)
                                .expect("bwd_nodes state must exist in bwd arena")
                                as u32;
                            *meet_fwd = entry.idx;
                            *meet_bwd = bwd_idx;
                            *bridge = Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                            return false;
                        }
                        if fwd_nodes.insert(v) {
                            let new_idx = fwd.len() as u32;
                            fwd.push(ChainNode::new(
                                v,
                                edge_id,
                                slc.label_id,
                                slc.inverse,
                                0,
                                entry.idx,
                            ));
                            next_frontier.push(BfsLevelEntry {
                                dfa_state: 0,
                                idx: new_idx,
                                node_id: v,
                            });
                        }
                        true
                    },
                )?;
                if found {
                    return Ok(true);
                }
                std::mem::swap(&mut self.fwd_frontier_entry, &mut self.next_frontier_entry);
            } else {
                self.next_frontier_entry.clear();
                let bwd_inv = !slc.inverse;
                if self.bwd_frontier_entry.len() >= 2 {
                    self.bwd_frontier_entry
                        .sort_unstable_by_key(|e| e.node_id);
                }
                let first_u = self.bwd_frontier_entry[0].node_id;
                let last_u = self.bwd_frontier_entry[self.bwd_frontier_entry.len() - 1].node_id;
                let mut cursor = self.provider.sorted_label_cursor(
                    slc.label_id,
                    bwd_inv,
                    first_u,
                    last_u,
                )?;
                let fwd_nodes = &self.fwd_nodes;
                let bwd_nodes = &mut self.bwd_nodes;
                let next_frontier = &mut self.next_frontier_entry;
                let found = cursor.scan_all_sorted::<true, _, _, _>(
                    &self.bwd_frontier_entry,
                    |e| e.node_id,
                    |entry, v, edge_id| {
                        bwd_work += 1;
                        if fwd_nodes.contains(v) {
                            let fwd_idx = fwd
                                .iter()
                                .rposition(|e| e.node_id() == v)
                                .expect("fwd_nodes state must exist in fwd arena")
                                as u32;
                            *meet_fwd = fwd_idx;
                            *meet_bwd = entry.idx;
                            *bridge = Some(BidirBridge::new(edge_id, slc.label_id, slc.inverse));
                            return false;
                        }
                        if bwd_nodes.insert(v) {
                            let new_idx = bwd.len() as u32;
                            bwd.push(ChainNode::new(
                                v,
                                edge_id,
                                slc.label_id,
                                bwd_inv,
                                0,
                                entry.idx,
                            ));
                            next_frontier.push(BfsLevelEntry {
                                dfa_state: 0,
                                idx: new_idx,
                                node_id: v,
                            });
                        }
                        true
                    },
                )?;
                if found {
                    return Ok(true);
                }
                std::mem::swap(&mut self.bwd_frontier_entry, &mut self.next_frontier_entry);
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

        let fwd_deg = self
            .provider
            .degree_hint(start_id, slc.label_id, slc.inverse)?;
        if fwd_deg == 0 {
            return Ok(false);
        }
        let bwd_deg = self
            .provider
            .degree_hint(end_id, slc.label_id, !slc.inverse)?;
        if bwd_deg == 0 {
            return Ok(false);
        }
        if fwd_deg >= 64
            && bwd_deg >= 64
            && self
                .provider
                .find_direct_edge(start_id, end_id, slc.label_id, slc.inverse)?
                .is_some()
        {
            return Ok(true);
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

        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;

        while !self.fwd_frontier_u64.is_empty() && !self.bwd_frontier_u64.is_empty() {
            ctx.check_interrupted()?;

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_u64.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_u64.len() as u64);

            if expand_fwd {
                self.next_frontier_u64.clear();
                if self.fwd_frontier_u64.len() >= 2 {
                    self.fwd_frontier_u64.sort_unstable();
                }
                let first_u = self.fwd_frontier_u64[0];
                let last_u = self.fwd_frontier_u64[self.fwd_frontier_u64.len() - 1];
                let mut cursor = self.provider.sorted_label_cursor(
                    slc.label_id,
                    slc.inverse,
                    first_u,
                    last_u,
                )?;
                let fwd_nodes = &mut self.fwd_nodes;
                let bwd_nodes = &self.bwd_nodes;
                let next_frontier = &mut self.next_frontier_u64;
                if cursor.scan_all_sorted::<true, _, _, _>(
                    &self.fwd_frontier_u64,
                    |&u| u,
                    |_, v, _| {
                        fwd_work += 1;
                        if bwd_nodes.contains(v) {
                            return false;
                        }
                        if fwd_nodes.insert(v) {
                            next_frontier.push(v);
                        }
                        true
                    },
                )? {
                    return Ok(true);
                }
                std::mem::swap(&mut self.fwd_frontier_u64, &mut self.next_frontier_u64);
            } else {
                self.next_frontier_u64.clear();
                let bwd_inv = !slc.inverse;
                if self.bwd_frontier_u64.len() >= 2 {
                    self.bwd_frontier_u64.sort_unstable();
                }
                let first_u = self.bwd_frontier_u64[0];
                let last_u = self.bwd_frontier_u64[self.bwd_frontier_u64.len() - 1];
                let mut cursor = self.provider.sorted_label_cursor(
                    slc.label_id,
                    bwd_inv,
                    first_u,
                    last_u,
                )?;
                let fwd_nodes = &self.fwd_nodes;
                let bwd_nodes = &mut self.bwd_nodes;
                let next_frontier = &mut self.next_frontier_u64;
                if cursor.scan_all_sorted::<true, _, _, _>(
                    &self.bwd_frontier_u64,
                    |&u| u,
                    |_, v, _| {
                        bwd_work += 1;
                        if fwd_nodes.contains(v) {
                            return false;
                        }
                        if bwd_nodes.insert(v) {
                            next_frontier.push(v);
                        }
                        true
                    },
                )? {
                    return Ok(true);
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

        let mut fwd_deg: u64 = 0;
        for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
            fwd_deg = fwd_deg.saturating_add(
                self.provider
                    .degree_hint(start_id, t.label_id, t.inverse)?,
            );
        }
        if fwd_deg == 0 {
            return Ok(false);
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
        if bwd_deg == 0 {
            return Ok(false);
        }
        if fwd_deg >= 64 && bwd_deg >= 64 {
            for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
                if self.dfa.is_final_state[t.to as usize]
                    && let Some(edge_id) =
                        self.provider
                            .find_direct_edge(start_id, end_id, t.label_id, t.inverse)?
                {
                    ctx.path_store.reset_bidirectional(slot, self.reversed);
                    if let PathArena::Bidirectional {
                        fwd,
                        bwd,
                        meet_fwd,
                        meet_bwd,
                        bridge,
                        ..
                    } = ctx.path_store.slot_mut(slot)
                    {
                        fwd.push(ChainNode::root(start_id, self.dfa.start_state));
                        bwd.push(ChainNode::root(end_id, t.to));
                        *meet_fwd = 0;
                        *meet_bwd = 0;
                        *bridge = Some(BidirBridge::new(edge_id, t.label_id, t.inverse));
                    }
                    return Ok(true);
                }
            }
        }

        let upper = self.provider.node_id_upper_bound();
        ctx.path_store.reset_bidirectional(slot, self.reversed);
        self.fwd_visited.reset(upper);
        self.bwd_visited.reset(upper);
        self.fwd_frontier_entry.clear();
        self.bwd_frontier_entry.clear();

        {
            let PathArena::Bidirectional { fwd, bwd, .. } = ctx.path_store.slot_mut(slot) else {
                unreachable!()
            };

            fwd.push(ChainNode::root(start_id, self.dfa.start_state));
            self.fwd_visited.insert((start_id, self.dfa.start_state));
            self.fwd_frontier_entry.push(BfsLevelEntry {
                dfa_state: self.dfa.start_state,
                idx: 0,
                node_id: start_id,
            });

            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    let s = s as u32;
                    let idx = bwd.len() as u32;
                    bwd.push(ChainNode::root(end_id, s));
                    self.bwd_visited.insert((end_id, s));
                    self.bwd_frontier_entry.push(BfsLevelEntry {
                        dfa_state: s,
                        idx,
                        node_id: end_id,
                    });
                }
            }
        }

        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;

        while !self.fwd_frontier_entry.is_empty() && !self.bwd_frontier_entry.is_empty() {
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

            let expand_fwd = fwd_work.saturating_add(self.fwd_frontier_entry.len() as u64)
                <= bwd_work.saturating_add(self.bwd_frontier_entry.len() as u64);

            if expand_fwd {
                self.next_frontier_entry.clear();
                if self.fwd_frontier_entry.len() >= 2 {
                    self.fwd_frontier_entry
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let mut pos = 0;
                while pos < self.fwd_frontier_entry.len() {
                    let s = self.fwd_frontier_entry[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.fwd_frontier_entry.len()
                        && self.fwd_frontier_entry[pos].dfa_state == s
                    {
                        pos += 1;
                    }
                    let run = &self.fwd_frontier_entry[run_start..pos];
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
                        let next_frontier = &mut self.next_frontier_entry;
                        let found = cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                fwd_work += 1;
                                let next_st = (v, t.to);
                                if bwd_visited.contains(next_st) {
                                    let bwd_idx = bwd
                                        .iter()
                                        .rposition(|e| e.node_id() == v && e.dfa_state() == t.to)
                                        .expect("bwd_visited state must exist in bwd arena")
                                        as u32;
                                    *meet_fwd = entry.idx;
                                    *meet_bwd = bwd_idx;
                                    *bridge =
                                        Some(BidirBridge::new(edge_id, t.label_id, t.inverse));
                                    return false;
                                }
                                if fwd_visited.insert(next_st) {
                                    let new_idx = fwd.len() as u32;
                                    fwd.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, entry.idx,
                                    ));
                                    next_frontier.push(BfsLevelEntry {
                                        dfa_state: t.to,
                                        idx: new_idx,
                                        node_id: v,
                                    });
                                }
                                true
                            },
                        )?;
                        if found {
                            return Ok(true);
                        }
                    }
                }
                std::mem::swap(&mut self.fwd_frontier_entry, &mut self.next_frontier_entry);
            } else {
                self.next_frontier_entry.clear();
                if self.bwd_frontier_entry.len() >= 2 {
                    self.bwd_frontier_entry
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let mut pos = 0;
                while pos < self.bwd_frontier_entry.len() {
                    let s = self.bwd_frontier_entry[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.bwd_frontier_entry.len()
                        && self.bwd_frontier_entry[pos].dfa_state == s
                    {
                        pos += 1;
                    }
                    let run = &self.bwd_frontier_entry[run_start..pos];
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
                        let next_frontier = &mut self.next_frontier_entry;
                        let found = cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                bwd_work += 1;
                                let next_st = (v, t.to);
                                if fwd_visited.contains(next_st) {
                                    let fwd_idx = fwd
                                        .iter()
                                        .rposition(|e| e.node_id() == v && e.dfa_state() == t.to)
                                        .expect("fwd_visited state must exist in fwd arena")
                                        as u32;
                                    *meet_fwd = fwd_idx;
                                    *meet_bwd = entry.idx;
                                    // `t.inverse` is the backward direction from `u -> v`,
                                    // so the forward direction `v -> u` is `!t.inverse`.
                                    *bridge =
                                        Some(BidirBridge::new(edge_id, t.label_id, !t.inverse));
                                    return false;
                                }
                                if bwd_visited.insert(next_st) {
                                    let new_idx = bwd.len() as u32;
                                    bwd.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, entry.idx,
                                    ));
                                    next_frontier.push(BfsLevelEntry {
                                        dfa_state: t.to,
                                        idx: new_idx,
                                        node_id: v,
                                    });
                                }
                                true
                            },
                        )?;
                        if found {
                            return Ok(true);
                        }
                    }
                }
                std::mem::swap(&mut self.bwd_frontier_entry, &mut self.next_frontier_entry);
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

        let mut fwd_deg: u64 = 0;
        for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
            fwd_deg = fwd_deg.saturating_add(
                self.provider
                    .degree_hint(start_id, t.label_id, t.inverse)?,
            );
        }
        if fwd_deg == 0 {
            return Ok(false);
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
        if bwd_deg == 0 {
            return Ok(false);
        }
        if fwd_deg >= 64 && bwd_deg >= 64 {
            for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
                if self.dfa.is_final_state[t.to as usize]
                    && self
                        .provider
                        .find_direct_edge(start_id, end_id, t.label_id, t.inverse)?
                        .is_some()
                {
                    return Ok(true);
                }
            }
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

        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;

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
                    let first_u = run[0].0;
                    let last_u = run[run.len() - 1].0;

                    for t in &self.dfa.from_to_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let fwd_visited = &mut self.fwd_visited;
                        let bwd_visited = &self.bwd_visited;
                        let next_frontier = &mut self.next_frontier_st;
                        if cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |&(u, _)| u,
                            |_, v, _| {
                                fwd_work += 1;
                                let next_st = (v, t.to);
                                if bwd_visited.contains(next_st) {
                                    return false;
                                }
                                if fwd_visited.insert(next_st) {
                                    next_frontier.push(next_st);
                                }
                                true
                            },
                        )? {
                            return Ok(true);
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
                    let first_u = run[0].0;
                    let last_u = run[run.len() - 1].0;

                    for t in &self.dfa.reverse_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let fwd_visited = &self.fwd_visited;
                        let bwd_visited = &mut self.bwd_visited;
                        let next_frontier = &mut self.next_frontier_st;
                        if cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |&(u, _)| u,
                            |_, v, _| {
                                bwd_work += 1;
                                let next_st = (v, t.to);
                                if fwd_visited.contains(next_st) {
                                    return false;
                                }
                                if bwd_visited.insert(next_st) {
                                    next_frontier.push(next_st);
                                }
                                true
                            },
                        )? {
                            return Ok(true);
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
