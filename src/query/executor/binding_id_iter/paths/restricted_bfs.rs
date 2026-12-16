use std::collections::VecDeque;

use crate::catalog::Value;
use crate::catalog::ids::NodeId;
use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::executor::binding_id_iter::paths::{FxHashMap, FxHashSet};
use crate::query::executor::binding_id_iter::paths::automaton::RpqDfa;
use crate::query::executor::binding_id_iter::paths::index_provider::{
    PathIndexProvider, PathNeighborIter,
};
use crate::query::executor::binding_id_iter::paths::path_store::{
    BidirBridge, ChainNode, NO_NODE, PathArena, PathStore,
};
use crate::query::explain::{OperatorKind, PlanEstimate, PlanNode};
use crate::query::logical::path::PathSelector;
use crate::query::logical::pattern::VarOr;
use crate::query::var::Var;

pub const RESTRICT_TRAILS: u8 = 0;
pub const RESTRICT_SIMPLE: u8 = 1;
pub const RESTRICT_ACYCLIC: u8 = 2;

#[inline]
fn resolve_endpoint(target: &VarOr<NodeId>, ctx: &ExecutionContext) -> u64 {
    match target {
        VarOr::Term(nid) => nid.id,
        VarOr::Var(v) => ctx.binding_id.read6(v.binding_id_pos),
    }
}

#[inline]
fn is_trail(nodes: &[ChainNode], mut cur_idx: u32, new_edge_id: u64) -> bool {
    loop {
        let entry = nodes[cur_idx as usize];
        if entry.parent == NO_NODE {
            return true;
        }
        if entry.edge_id() == new_edge_id {
            return false;
        }
        cur_idx = entry.parent;
    }
}

#[inline]
fn repeats_node(nodes: &[ChainNode], mut cur_idx: u32, new_node_id: u64) -> bool {
    loop {
        let entry = nodes[cur_idx as usize];
        if entry.node_id() == new_node_id {
            return true;
        }
        if entry.parent == NO_NODE {
            return false;
        }
        cur_idx = entry.parent;
    }
}

#[derive(Debug, Clone, Copy)]
struct WalkFrontierEntry {
    dfa_state: u32,
    idx: u32,
    node_id: u64,
}

#[derive(Debug, Clone, Copy)]
enum WalkPrecheckResult {
    /// No walk exists at all between `(start, start_state)` and `(end, accepting_states)`.
    Unreachable,
    /// `Any` / `AnyShortest` found a shortest walk that already satisfies `RESTRICTOR` and
    /// wrote it directly to `ctx` (if `path_var` is present).
    EmittedShortcut,
    /// At least one walk exists; proceed to Stage 3 restricted BFS with `bwd_map` pruning.
    ProceedToRestricted,
}

#[inline]
fn all_u64_distinct(items: &[u64]) -> bool {
    let n = items.len();
    if n <= 16 {
        for i in 0..n {
            let x = items[i];
            for &y in &items[i + 1..] {
                if x == y {
                    return false;
                }
            }
        }
        true
    } else {
        let mut seen = FxHashSet::default();
        seen.reserve(n);
        items.iter().all(|&x| seen.insert(x))
    }
}

/// Checks whether a reconstructed walk `(fwd[..=meet_fwd], bridge, bwd[meet_bwd..])` already
/// satisfies `RESTRICTOR` (`TRAILS`, `SIMPLE`, or `ACYCLIC`).
fn bidir_walk_satisfies_restrictor<const RESTRICTOR: u8>(
    fwd: &[ChainNode],
    bwd: &[ChainNode],
    meet_fwd: u32,
    meet_bwd: u32,
    bridge: BidirBridge,
    nodes_buf: &mut Vec<u64>,
    edges_buf: &mut Vec<u64>,
) -> bool {
    nodes_buf.clear();
    edges_buf.clear();

    // 1. Forward prefix: start -> ... -> fwd[meet_fwd]
    let mut cur = meet_fwd;
    loop {
        let entry = fwd[cur as usize];
        nodes_buf.push(entry.node_id());
        if entry.parent == NO_NODE {
            break;
        }
        edges_buf.push(entry.edge_id());
        cur = entry.parent;
    }
    nodes_buf.reverse();

    // 2. Bridge edge: fwd[meet_fwd] -> bwd[meet_bwd]
    edges_buf.push(bridge.edge_id());
    nodes_buf.push(bwd[meet_bwd as usize].node_id());

    // 3. Backward suffix: bwd[meet_bwd] -> ... -> end
    let mut cur_b = meet_bwd;
    while bwd[cur_b as usize].parent != NO_NODE {
        let entry = bwd[cur_b as usize];
        edges_buf.push(entry.edge_id());
        nodes_buf.push(bwd[entry.parent as usize].node_id());
        cur_b = entry.parent;
    }

    match RESTRICTOR {
        RESTRICT_TRAILS => all_u64_distinct(edges_buf),
        RESTRICT_ACYCLIC => all_u64_distinct(nodes_buf),
        RESTRICT_SIMPLE => {
            let len = nodes_buf.len();
            if len <= 2 {
                // 0-hop or 1-hop (including 1-hop self-loop A->A closing at start) is always simple.
                return true;
            }
            // All nodes before the final node must be pairwise distinct...
            if !all_u64_distinct(&nodes_buf[..len - 1]) {
                return false;
            }
            // ...and the final node may only repeat `nodes_buf[0]` (closing a simple cycle).
            let last = nodes_buf[len - 1];
            !nodes_buf[1..len - 1].contains(&last)
        }
        _ => unreachable!(),
    }
}

/// Checks whether extending `cur_idx` along `(new_node_id, new_edge_id)` into `target_is_final`
/// satisfies the compile-time `RESTRICTOR`. Returns `Some(add_to_open)` if valid, or `None` if
/// pruned.
#[inline]
fn check_restrictor<const RESTRICTOR: u8>(
    nodes: &[ChainNode],
    cur_idx: u32,
    start_node_id: u64,
    new_node_id: u64,
    new_edge_id: u64,
    target_is_final: bool,
) -> Option<bool> {
    match RESTRICTOR {
        RESTRICT_TRAILS => is_trail(nodes, cur_idx, new_edge_id).then_some(true),
        RESTRICT_ACYCLIC => (!repeats_node(nodes, cur_idx, new_node_id)).then_some(true),
        RESTRICT_SIMPLE => {
            if !repeats_node(nodes, cur_idx, new_node_id) {
                Some(true)
            } else if target_is_final && new_node_id == start_node_id {
                // Simple path allows closing a cycle at the start node, but cannot extend past it.
                Some(false)
            } else {
                None
            }
        }
        _ => unreachable!(),
    }
}

fn restrictor_label<const RESTRICTOR: u8>() -> &'static str {
    match RESTRICTOR {
        RESTRICT_TRAILS => "Trails",
        RESTRICT_SIMPLE => "Simple",
        RESTRICT_ACYCLIC => "Acyclic",
        _ => unreachable!(),
    }
}

#[derive(Debug)]
enum EnumSelectorState {
    Any { reached: FxHashSet<u64> },
    All,
    AllShortest { optimal_dist: FxHashMap<u64, u32> },
    ShortestK { k: u64, counts: FxHashMap<u64, u64> },
    ShortestKGroups { k: u64, groups: FxHashMap<u64, (u64, u32)> },
}

impl EnumSelectorState {
    fn from_selector(selector: PathSelector) -> Self {
        match selector {
            PathSelector::Any | PathSelector::AnyShortest => Self::Any {
                reached: FxHashSet::default(),
            },
            PathSelector::All => Self::All,
            PathSelector::AllShortest => Self::AllShortest {
                optimal_dist: FxHashMap::default(),
            },
            PathSelector::ShortestK(k) => Self::ShortestK {
                k,
                counts: FxHashMap::default(),
            },
            PathSelector::ShortestKGroups(k) => Self::ShortestKGroups {
                k,
                groups: FxHashMap::default(),
            },
        }
    }

    fn clear(&mut self) {
        match self {
            Self::Any { reached } => reached.clear(),
            Self::All => {}
            Self::AllShortest { optimal_dist } => optimal_dist.clear(),
            Self::ShortestK { counts, .. } => counts.clear(),
            Self::ShortestKGroups { groups, .. } => groups.clear(),
        }
    }

    /// Because BFS visits paths in strictly non-decreasing length order, each selector can decide
    /// immediately on discovery whether `(target_node, dist)` should be emitted.
    #[inline]
    fn accept(&mut self, target_node: u64, dist: u32) -> bool {
        match self {
            Self::Any { reached } => reached.insert(target_node),
            Self::All => true,
            Self::AllShortest { optimal_dist } => {
                let best = *optimal_dist.entry(target_node).or_insert(dist);
                dist == best
            }
            Self::ShortestK { k, counts } => {
                let c = counts.entry(target_node).or_insert(0);
                if *c < *k {
                    *c += 1;
                    true
                } else {
                    false
                }
            }
            Self::ShortestKGroups { k, groups } => match groups.get_mut(&target_node) {
                None => {
                    groups.insert(target_node, (1, dist));
                    true
                }
                Some((num_groups, last_dist)) => {
                    if dist == *last_dist {
                        true
                    } else if *num_groups < *k {
                        *num_groups += 1;
                        *last_dist = dist;
                        true
                    } else {
                        false
                    }
                }
            },
        }
    }
}

#[derive(Debug)]
enum CheckSelectorState {
    Any,
    All,
    AllShortest { optimal_dist: Option<u32> },
    ShortestK { k: u64, returned: u64 },
    ShortestKGroups { k: u64, groups: Option<(u64, u32)> },
}

impl CheckSelectorState {
    fn from_selector(selector: PathSelector) -> Self {
        match selector {
            PathSelector::Any | PathSelector::AnyShortest => Self::Any,
            PathSelector::All => Self::All,
            PathSelector::AllShortest => Self::AllShortest { optimal_dist: None },
            PathSelector::ShortestK(k) => Self::ShortestK { k, returned: 0 },
            PathSelector::ShortestKGroups(k) => Self::ShortestKGroups { k, groups: None },
        }
    }

    fn reset(&mut self) {
        match self {
            Self::Any | Self::All => {}
            Self::AllShortest { optimal_dist } => *optimal_dist = None,
            Self::ShortestK { returned, .. } => *returned = 0,
            Self::ShortestKGroups { groups, .. } => *groups = None,
        }
    }

    /// Returns `true` if expanding a frontier state at `cur_dist` (whose children will be at
    /// `cur_dist + 1`) can no longer yield any valid solution for `end_id`.
    #[inline]
    fn can_stop_before_expanding(&self, cur_dist: u32) -> bool {
        let next_dist = cur_dist + 1;
        match self {
            Self::Any | Self::All => false,
            Self::AllShortest { optimal_dist } => {
                optimal_dist.is_some_and(|best| next_dist > best)
            }
            Self::ShortestK { k, returned } => *returned >= *k,
            Self::ShortestKGroups { k, groups } => {
                groups.is_some_and(|(num_groups, last_dist)| num_groups >= *k && next_dist > last_dist)
            }
        }
    }

    /// Returns `true` if a newly discovered state at `next_dist` could still be extended to
    /// distance >= `next_dist + 1` and yield a valid solution. Once `ALL SHORTEST` finds its
    /// optimal distance `d` or `SHORTEST k GROUPS` reaches its `k`-th group at distance `d`, no
    /// depth-`d` state ever needs to be pushed into `open`.
    #[inline]
    fn should_enqueue(&self, next_dist: u32) -> bool {
        match self {
            Self::Any | Self::All => true,
            Self::AllShortest { optimal_dist } => optimal_dist.is_none(),
            Self::ShortestK { k, returned } => *returned < *k,
            Self::ShortestKGroups { k, groups } => {
                groups.is_none_or(|(num_groups, last_dist)| num_groups < *k || next_dist < last_dist)
            }
        }
    }

    /// Returns an inclusive upper bound on any still-useful solution length, if known.
    #[inline]
    fn max_useful_dist(&self) -> Option<u32> {
        match self {
            Self::Any | Self::All | Self::ShortestK { .. } => None,
            Self::AllShortest { optimal_dist } => *optimal_dist,
            Self::ShortestKGroups { k, groups } => groups.and_then(|(num_groups, last_dist)| {
                if num_groups >= *k {
                    Some(last_dist)
                } else {
                    None
                }
            }),
        }
    }

    /// Evaluates a match reaching `end_id` at `dist`. Returns `(emit, stop_search_after)`.
    #[inline]
    fn accept(&mut self, dist: u32) -> (bool, bool) {
        match self {
            Self::Any => (true, true),
            Self::All => (true, false),
            Self::AllShortest { optimal_dist } => match *optimal_dist {
                None => {
                    *optimal_dist = Some(dist);
                    (true, dist == 0)
                }
                Some(best) if dist == best => (true, false),
                Some(_) => (false, true),
            },
            Self::ShortestK { k, returned } => {
                if *returned < *k {
                    *returned += 1;
                    (true, *returned >= *k)
                } else {
                    (false, true)
                }
            }
            Self::ShortestKGroups { k, groups } => match *groups {
                None => {
                    *groups = Some((1, dist));
                    (true, false)
                }
                Some((_num_groups, last_dist)) if dist == last_dist => (true, false),
                Some((num_groups, _)) if num_groups < *k => {
                    *groups = Some((num_groups + 1, dist));
                    (true, false)
                }
                Some(_) => (false, true),
            },
        }
    }
}

/// Lazy Volcano BFS enumerator for GQL `TRAILS`, `SIMPLE`, and `ACYCLIC` paths with one bound
/// endpoint (`start`) and one unbound endpoint (`end`).
///
/// Supports `ANY`, `ANY SHORTEST`, `ALL`, `ALL SHORTEST`, `SHORTEST k`, and `SHORTEST k GROUPS`
/// with zero buffering (pauses mid-B+Tree scan across `next()` calls) and lazy `Value::Path`
/// materialization via `ctx.path_store`.
#[derive(Debug)]
pub struct RestrictedBfsEnum<const RESTRICTOR: u8> {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: Var,
    path_var: Option<Var>,
    reversed: bool,
    selector: EnumSelectorState,
    description: String,
    estimate: Option<PlanEstimate>,

    // Lazy BFS state
    local_nodes: Vec<ChainNode>,
    open: VecDeque<(u32, u32)>, // (chain_node_idx, dist)
    start_node_id: u64,
    first_next: bool,
    current_transition: usize,
    neighbor_iter: Option<PathNeighborIter>,
    edge_buf: Vec<(u64, u64)>,
    edge_pos: usize,
}

impl<const RESTRICTOR: u8> RestrictedBfsEnum<RESTRICTOR> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: Var,
        path_var: Option<Var>,
        reversed: bool,
        selector: PathSelector,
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
            selector: EnumSelectorState::from_selector(selector),
            description,
            estimate,
            local_nodes: Vec::new(),
            open: VecDeque::new(),
            start_node_id: 0,
            first_next: false,
            current_transition: 0,
            neighbor_iter: None,
            edge_buf: Vec::new(),
            edge_pos: 0,
        }
    }

    #[inline]
    fn write_end_and_path(&self, reached_id: u64, node_idx: u32, ctx: &mut ExecutionContext) {
        let b6 = NodeId::new(reached_id, ctx.graph_id).to_6_bytes();
        ctx.binding_id.write_bytes::<6>(self.end.binding_id_pos, &b6);
        if let Some(pv) = &self.path_var {
            if let PathArena::Chain { active_idx, .. } = ctx.path_store.slot_mut(pv.id) {
                *active_idx = node_idx;
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }
}

impl<const RESTRICTOR: u8> BindingIdIter for RestrictedBfsEnum<RESTRICTOR> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.open.clear();
        self.selector.clear();
        self.neighbor_iter = None;
        self.edge_buf.clear();
        self.edge_pos = 0;
        self.current_transition = 0;
        self.first_next = true;

        self.start_node_id = resolve_endpoint(&self.start, ctx);
        let root = ChainNode::root(self.start_node_id, self.dfa.start_state);

        if let Some(pv) = &self.path_var {
            ctx.path_store.reset_chain(pv.id, self.reversed);
            if let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(pv.id) {
                nodes.push(root);
            }
        } else {
            self.local_nodes.clear();
            self.local_nodes.push(root);
        }

        self.open.push_back((0, 0));
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.first_next {
            self.first_next = false;
            if self.open.is_empty() {
                return Ok(false);
            }
            if self.dfa.is_final_state[self.dfa.start_state as usize] {
                if !self.provider.node_exists(self.start_node_id)? {
                    self.open.clear();
                    return Ok(false);
                }
                if self.selector.accept(self.start_node_id, 0) {
                    self.write_end_and_path(self.start_node_id, 0, ctx);
                    return Ok(true);
                }
            }
        }

        while let Some(&(cur_idx, cur_dist)) = self.open.front() {
            ctx.check_interrupted()?;

            let cur = if let Some(pv) = &self.path_var {
                match ctx.path_store.slot_mut(pv.id) {
                    PathArena::Chain { nodes, .. } => nodes[cur_idx as usize],
                    _ => unreachable!(),
                }
            } else {
                self.local_nodes[cur_idx as usize]
            };

            let transitions = &self.dfa.from_to_connections[cur.dfa_state() as usize];
            let next_dist = cur_dist + 1;

            loop {
                if self.edge_pos >= self.edge_buf.len() {
                    self.edge_buf.clear();
                    self.edge_pos = 0;
                    if let Some(iter) = self.neighbor_iter.as_mut() {
                        if !iter.fill_next_batch(&mut self.edge_buf)? {
                            self.neighbor_iter = None;
                            self.current_transition += 1;
                            continue;
                        }
                    } else {
                        if self.current_transition >= transitions.len() {
                            self.open.pop_front();
                            self.current_transition = 0;
                            break;
                        }
                        let t = transitions[self.current_transition];
                        self.neighbor_iter = self.provider.neighbors_first_batch(
                            cur.node_id(),
                            t.label_id,
                            t.inverse,
                            &mut self.edge_buf,
                        )?;
                        if self.edge_buf.is_empty() {
                            self.neighbor_iter = None;
                            self.current_transition += 1;
                            continue;
                        }
                    }
                }

                let t = transitions[self.current_transition];
                let target_is_final = self.dfa.is_final_state[t.to as usize];
                let mut found: Option<(u64, u32)> = None;

                {
                    let nodes: &mut Vec<ChainNode> = if let Some(pv) = &self.path_var {
                        match ctx.path_store.slot_mut(pv.id) {
                            PathArena::Chain { nodes, .. } => nodes,
                            _ => unreachable!(),
                        }
                    } else {
                        &mut self.local_nodes
                    };

                    while self.edge_pos < self.edge_buf.len() {
                        let (v, edge_id) = self.edge_buf[self.edge_pos];
                        self.edge_pos += 1;

                        let Some(add_to_open) = check_restrictor::<RESTRICTOR>(
                            nodes,
                            cur_idx,
                            self.start_node_id,
                            v,
                            edge_id,
                            target_is_final,
                        ) else {
                            continue;
                        };

                        let new_idx = nodes.len() as u32;
                        nodes.push(ChainNode::new(
                            v, edge_id, t.label_id, t.inverse, t.to, cur_idx,
                        ));

                        if add_to_open {
                            self.open.push_back((new_idx, next_dist));
                        }

                        if target_is_final && self.selector.accept(v, next_dist) {
                            found = Some((v, new_idx));
                            break;
                        }
                    }
                }

                if let Some((reached_id, idx)) = found {
                    if self.edge_pos >= self.edge_buf.len() && self.neighbor_iter.is_none() {
                        self.current_transition += 1;
                    }
                    self.write_end_and_path(reached_id, idx, ctx);
                    return Ok(true);
                }

                if self.neighbor_iter.is_none() {
                    self.current_transition += 1;
                }
            }
        }

        Ok(false)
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
        PlanNode::new(format!("Path{}Enum", restrictor_label::<RESTRICTOR>()))
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}

/// Lazy Volcano BFS checker for GQL `TRAILS`, `SIMPLE`, and `ACYCLIC` paths when both `start` and
/// `end` endpoints are bound.
///
/// Uses a work-balanced bidirectional walk pre-check (`SortedLabelCursor`) to:
/// 1. Reject unreachable `(start, end)` pairs in `O(b^(d/2))` without exploring restricted paths.
/// 2. Short-circuit `ANY` / `ANY SHORTEST` immediately when the shortest walk already satisfies
///    `RESTRICTOR` (guaranteed shortest since `Restricted ⊆ Walks`).
/// 3. Supply exact backward walk distances (`bwd_map`) and admissible A* lower bounds
///    (`next_dist + h(v, s) <= max_len`) to prune dead-end and over-budget branches during
///    restricted BFS.
#[derive(Debug)]
pub struct RestrictedBfsCheck<const RESTRICTOR: u8> {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    dfa_inv: Option<RpqDfa>,
    max_finite_hops: Option<u32>,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    flipped: bool,
    initial_fwd_deg: u64,
    initial_bwd_deg: u64,
    selector: CheckSelectorState,
    description: String,
    estimate: Option<PlanEstimate>,

    local_nodes: Vec<ChainNode>,
    open: VecDeque<(u32, u32)>,
    start_node_id: u64,
    end_node_id: u64,
    first_next: bool,
    precheck_done: bool,
    current_transition: usize,
    neighbor_iter: Option<PathNeighborIter>,
    edge_buf: Vec<(u64, u64)>,
    edge_pos: usize,

    // Reusable buffers for Stage 2 bidirectional walk pre-check & Stage 3 backward pruning
    known_best_len: Option<u32>,
    walk_fwd: Vec<ChainNode>,
    walk_bwd: Vec<ChainNode>,
    walk_fwd_visited: FxHashMap<(u64, u32), u32>,
    /// `(node_id, dfa_state) -> (bwd_arena_idx, bwd_dist)`.
    bwd_map: FxHashMap<(u64, u32), (u32, u32)>,
    walk_fwd_frontier: Vec<WalkFrontierEntry>,
    walk_bwd_frontier: Vec<WalkFrontierEntry>,
    walk_next_frontier: Vec<WalkFrontierEntry>,
    bwd_completed_depth: u32,
    bwd_complete: bool,
    bwd_mid_level_aborted: bool,
    walk_nodes_buf: Vec<u64>,
    walk_edges_buf: Vec<u64>,
}

impl<const RESTRICTOR: u8> RestrictedBfsCheck<RESTRICTOR> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        provider: PathIndexProvider,
        dfa: RpqDfa,
        start: VarOr<NodeId>,
        end: VarOr<NodeId>,
        path_var: Option<Var>,
        reversed: bool,
        selector: PathSelector,
        description: String,
        estimate: Option<PlanEstimate>,
    ) -> Self {
        let max_finite_hops = dfa.max_finite_hops();
        Self {
            provider,
            dfa,
            dfa_inv: None,
            max_finite_hops,
            start,
            end,
            path_var,
            reversed,
            flipped: false,
            initial_fwd_deg: u64::MAX,
            initial_bwd_deg: u64::MAX,
            selector: CheckSelectorState::from_selector(selector),
            description,
            estimate,
            local_nodes: Vec::new(),
            open: VecDeque::new(),
            start_node_id: 0,
            end_node_id: 0,
            first_next: false,
            precheck_done: false,
            current_transition: 0,
            neighbor_iter: None,
            edge_buf: Vec::new(),
            edge_pos: 0,
            known_best_len: None,
            walk_fwd: Vec::new(),
            walk_bwd: Vec::new(),
            walk_fwd_visited: FxHashMap::default(),
            bwd_map: FxHashMap::default(),
            walk_fwd_frontier: Vec::new(),
            walk_bwd_frontier: Vec::new(),
            walk_next_frontier: Vec::new(),
            bwd_completed_depth: 0,
            bwd_complete: false,
            bwd_mid_level_aborted: false,
            walk_nodes_buf: Vec::new(),
            walk_edges_buf: Vec::new(),
        }
    }

    /// Attaches the reversed-language DFA so [`RestrictedBfsCheck::begin`] can dynamically flip
    /// search direction when `start` is a high-degree hub and `end` is low-degree.
    pub fn with_inv_dfa(mut self, dfa_inv: RpqDfa) -> Self {
        self.dfa_inv = Some(dfa_inv);
        self
    }

    #[inline]
    fn write_path(&self, node_idx: u32, ctx: &mut ExecutionContext) {
        if let Some(pv) = &self.path_var {
            if let PathArena::Chain { active_idx, .. } = ctx.path_store.slot_mut(pv.id) {
                *active_idx = node_idx;
            }
            let pid = PathStore::path_id_for_slot(pv.id);
            ctx.binding_id
                .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
        }
    }

    /// Stage 2: work-balanced bidirectional walk BFS over the `(node, dfa_state)` product graph
    /// using `SortedLabelCursor::scan_all_sorted`.
    ///
    /// - Proves unreachability (including finite-hop `fwd_depth + bwd_depth >= max_finite_hops`)
    ///   without expanding restricted paths.
    /// - Short-circuits `Any` / `AnyShortest` when the shortest walk already satisfies `RESTRICTOR`.
    /// - Populates `self.bwd_map` / `self.bwd_completed_depth` / `self.bwd_complete` and tightens
    ///   `self.known_best_len` for Stage 3 restricted search.
    fn run_walk_precheck(&mut self, ctx: &mut ExecutionContext) -> Result<WalkPrecheckResult> {
        self.walk_fwd.clear();
        self.walk_bwd.clear();
        self.walk_fwd_visited.clear();
        self.bwd_map.clear();
        self.walk_fwd_frontier.clear();
        self.walk_bwd_frontier.clear();
        self.walk_next_frontier.clear();
        self.bwd_completed_depth = 0;
        self.bwd_complete = false;
        self.bwd_mid_level_aborted = false;
        self.known_best_len = None;

        let dfa = if self.flipped {
            self.dfa_inv.as_ref().expect("flipped requires dfa_inv")
        } else {
            &self.dfa
        };
        let active_reversed = self.reversed ^ self.flipped;

        let (fwd_deg, bwd_deg) = if self.initial_fwd_deg != u64::MAX {
            (self.initial_fwd_deg, self.initial_bwd_deg)
        } else {
            let mut f: u64 = 0;
            for t in &dfa.from_to_connections[dfa.start_state as usize] {
                f = f.saturating_add(self.provider.degree_hint(
                    self.start_node_id,
                    t.label_id,
                    t.inverse,
                )?);
            }
            let mut b: u64 = 0;
            for (s, &is_acc) in dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    for t in &dfa.reverse_connections[s] {
                        b = b.saturating_add(self.provider.degree_hint(
                            self.end_node_id,
                            t.label_id,
                            t.inverse,
                        )?);
                    }
                }
            }
            (f, b)
        };

        if fwd_deg == 0 || bwd_deg == 0 {
            self.bwd_complete = true;
            return Ok(WalkPrecheckResult::Unreachable);
        }

        // Hub-to-hub 1-hop short-circuit for `ANY` / `ANY SHORTEST`: any 1-edge path between two
        // distinct endpoints trivially satisfies TRAILS, SIMPLE, and ACYCLIC.
        if matches!(self.selector, CheckSelectorState::Any)
            && self.start_node_id != self.end_node_id
            && fwd_deg >= 64
            && bwd_deg >= 64
        {
            for t in &dfa.from_to_connections[dfa.start_state as usize] {
                if dfa.is_final_state[t.to as usize]
                    && let Some(edge_id) = self.provider.find_direct_edge(
                        self.start_node_id,
                        self.end_node_id,
                        t.label_id,
                        t.inverse,
                    )?
                {
                    if let Some(pv) = &self.path_var {
                        ctx.path_store.reset_bidirectional(pv.id, active_reversed);
                        if let PathArena::Bidirectional {
                            fwd,
                            bwd,
                            meet_fwd,
                            meet_bwd,
                            bridge: slot_bridge,
                            ..
                        } = ctx.path_store.slot_mut(pv.id)
                        {
                            fwd.push(ChainNode::root(self.start_node_id, dfa.start_state));
                            bwd.push(ChainNode::root(self.end_node_id, t.to));
                            *meet_fwd = 0;
                            *meet_bwd = 0;
                            *slot_bridge = Some(BidirBridge::new(edge_id, t.label_id, t.inverse));
                        }
                        let pid = PathStore::path_id_for_slot(pv.id);
                        ctx.binding_id
                            .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
                    }
                    self.open.clear();
                    return Ok(WalkPrecheckResult::EmittedShortcut);
                }
            }
        }

        // Seed forward root: (start_node_id, start_state)
        self.walk_fwd
            .push(ChainNode::root(self.start_node_id, dfa.start_state));
        self.walk_fwd_visited
            .insert((self.start_node_id, dfa.start_state), 0);
        self.walk_fwd_frontier.push(WalkFrontierEntry {
            dfa_state: dfa.start_state,
            idx: 0,
            node_id: self.start_node_id,
        });

        // Seed backward roots: (end_node_id, accepting_states) at bwd_dist = 0
        for (s, &is_acc) in dfa.is_final_state.iter().enumerate() {
            if is_acc {
                let s = s as u32;
                let idx = self.walk_bwd.len() as u32;
                self.walk_bwd.push(ChainNode::root(self.end_node_id, s));
                self.bwd_map.insert((self.end_node_id, s), (idx, 0));
                self.walk_bwd_frontier.push(WalkFrontierEntry {
                    dfa_state: s,
                    idx,
                    node_id: self.end_node_id,
                });
            }
        }

        if self.walk_bwd_frontier.is_empty() {
            self.bwd_complete = true;
            return Ok(WalkPrecheckResult::Unreachable);
        }

        let mut fwd_depth: u32 = 0;
        let mut bwd_depth: u32 = 0;
        let mut fwd_work: u64 = fwd_deg;
        let mut bwd_work: u64 = bwd_deg;
        let mut meeting: Option<(u32, u32, BidirBridge)> = None;

        while !self.walk_fwd_frontier.is_empty() && !self.walk_bwd_frontier.is_empty() {
            ctx.check_interrupted()?;

            if let Some(max_h) = self.max_finite_hops
                && fwd_depth.saturating_add(bwd_depth) >= max_h
            {
                // Every walk of length <= max_h has a vertex at forward depth <= fwd_depth and
                // backward depth <= bwd_depth; since no meeting occurred, none exists.
                return Ok(WalkPrecheckResult::Unreachable);
            }

            let expand_fwd = fwd_work.saturating_add(self.walk_fwd_frontier.len() as u64)
                <= bwd_work.saturating_add(self.walk_bwd_frontier.len() as u64);

            if expand_fwd {
                self.walk_next_frontier.clear();
                if self.walk_fwd_frontier.len() >= 2 {
                    self.walk_fwd_frontier
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let mut pos = 0;
                while pos < self.walk_fwd_frontier.len() && meeting.is_none() {
                    let s = self.walk_fwd_frontier[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.walk_fwd_frontier.len()
                        && self.walk_fwd_frontier[pos].dfa_state == s
                    {
                        pos += 1;
                    }
                    let run = &self.walk_fwd_frontier[run_start..pos];
                    let first_u = run[0].node_id;
                    let last_u = run[run.len() - 1].node_id;

                    for t in &dfa.from_to_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let fwd_arena = &mut self.walk_fwd;
                        let fwd_visited = &mut self.walk_fwd_visited;
                        let bwd_map = &self.bwd_map;
                        let next_frontier = &mut self.walk_next_frontier;
                        cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                fwd_work += 1;
                                let next_st = (v, t.to);
                                if let Some(&(bwd_idx, _)) = bwd_map.get(&next_st) {
                                    meeting = Some((
                                        entry.idx,
                                        bwd_idx,
                                        BidirBridge::new(edge_id, t.label_id, t.inverse),
                                    ));
                                    return false;
                                }
                                if let std::collections::hash_map::Entry::Vacant(slot) =
                                    fwd_visited.entry(next_st)
                                {
                                    let new_idx = fwd_arena.len() as u32;
                                    slot.insert(new_idx);
                                    fwd_arena.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, entry.idx,
                                    ));
                                    next_frontier.push(WalkFrontierEntry {
                                        dfa_state: t.to,
                                        idx: new_idx,
                                        node_id: v,
                                    });
                                }
                                true
                            },
                        )?;
                        if meeting.is_some() {
                            break;
                        }
                    }
                }
                if meeting.is_some() {
                    break;
                }
                std::mem::swap(&mut self.walk_fwd_frontier, &mut self.walk_next_frontier);
                fwd_depth += 1;
            } else {
                self.walk_next_frontier.clear();
                if self.walk_bwd_frontier.len() >= 2 {
                    self.walk_bwd_frontier
                        .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
                }

                let next_bwd_dist = bwd_depth + 1;
                let mut pos = 0;
                while pos < self.walk_bwd_frontier.len() && meeting.is_none() {
                    let s = self.walk_bwd_frontier[pos].dfa_state;
                    let run_start = pos;
                    pos += 1;
                    while pos < self.walk_bwd_frontier.len()
                        && self.walk_bwd_frontier[pos].dfa_state == s
                    {
                        pos += 1;
                    }
                    let run = &self.walk_bwd_frontier[run_start..pos];
                    let first_u = run[0].node_id;
                    let last_u = run[run.len() - 1].node_id;

                    for t in &dfa.reverse_connections[s as usize] {
                        let mut cursor = self.provider.sorted_label_cursor(
                            t.label_id,
                            t.inverse,
                            first_u,
                            last_u,
                        )?;
                        let bwd_arena = &mut self.walk_bwd;
                        let fwd_visited = &self.walk_fwd_visited;
                        let bwd_map = &mut self.bwd_map;
                        let next_frontier = &mut self.walk_next_frontier;
                        cursor.scan_all_sorted::<true, _, _, _>(
                            run,
                            |e| e.node_id,
                            |entry, v, edge_id| {
                                bwd_work += 1;
                                let next_st = (v, t.to);
                                if let Some(&fwd_idx) = fwd_visited.get(&next_st) {
                                    meeting = Some((
                                        fwd_idx,
                                        entry.idx,
                                        BidirBridge::new(edge_id, t.label_id, !t.inverse),
                                    ));
                                    return false;
                                }
                                if let std::collections::hash_map::Entry::Vacant(slot) =
                                    bwd_map.entry(next_st)
                                {
                                    let new_idx = bwd_arena.len() as u32;
                                    slot.insert((new_idx, next_bwd_dist));
                                    bwd_arena.push(ChainNode::new(
                                        v, edge_id, t.label_id, t.inverse, t.to, entry.idx,
                                    ));
                                    next_frontier.push(WalkFrontierEntry {
                                        dfa_state: t.to,
                                        idx: new_idx,
                                        node_id: v,
                                    });
                                }
                                true
                            },
                        )?;
                        if meeting.is_some() {
                            break;
                        }
                    }
                }
                if meeting.is_some() {
                    self.bwd_mid_level_aborted = true;
                    break;
                }
                std::mem::swap(&mut self.walk_bwd_frontier, &mut self.walk_next_frontier);
                bwd_depth = next_bwd_dist;
                self.bwd_completed_depth = bwd_depth;
                if self.walk_bwd_frontier.is_empty() {
                    self.bwd_complete = true;
                }
            }
        }

        let Some((meet_fwd_idx, meet_bwd_idx, bridge)) = meeting else {
            return Ok(WalkPrecheckResult::Unreachable);
        };

        let is_valid_restricted = bidir_walk_satisfies_restrictor::<RESTRICTOR>(
            &self.walk_fwd,
            &self.walk_bwd,
            meet_fwd_idx,
            meet_bwd_idx,
            bridge,
            &mut self.walk_nodes_buf,
            &mut self.walk_edges_buf,
        );
        let min_walk_len = self.walk_edges_buf.len() as u32;

        // Shortcut: `ANY` / `ANY SHORTEST` only needs a single shortest restricted path. Since
        // `Restricted ⊆ Walks`, a shortest walk that already satisfies `RESTRICTOR` is provably
        // optimal — emit immediately without entering Stage 3!
        if matches!(self.selector, CheckSelectorState::Any) && is_valid_restricted {
            if let Some(pv) = &self.path_var {
                ctx.path_store.reset_bidirectional(pv.id, active_reversed);
                if let PathArena::Bidirectional {
                    fwd,
                    bwd,
                    meet_fwd,
                    meet_bwd,
                    bridge: slot_bridge,
                    ..
                } = ctx.path_store.slot_mut(pv.id)
                {
                    std::mem::swap(fwd, &mut self.walk_fwd);
                    std::mem::swap(bwd, &mut self.walk_bwd);
                    *meet_fwd = meet_fwd_idx;
                    *meet_bwd = meet_bwd_idx;
                    *slot_bridge = Some(bridge);
                }
                let pid = PathStore::path_id_for_slot(pv.id);
                ctx.binding_id
                    .write_bytes::<4>(pv.binding_id_pos, &pid.to_be_bytes());
            }
            self.open.clear();
            return Ok(WalkPrecheckResult::EmittedShortcut);
        }

        // For `ALL SHORTEST`, if the shortest walk is already a valid restricted path, its length
        // is guaranteed to be the optimal restricted distance even before Stage 3 finds a solution.
        if matches!(self.selector, CheckSelectorState::AllShortest { .. }) && is_valid_restricted {
            self.known_best_len = Some(min_walk_len);
        }

        // Bounded backward continuation before Stage 3: if backward BFS did not abort mid-level
        // and hasn't finished yet, advance a small budget to tighten `bwd_map` (and achieve
        // `bwd_complete = true` on small target components / bounded DFAs). Skip when `end` is a
        // massive hub relative to the tiny forward side (e.g. after a dynamic direction flip).
        if !self.bwd_complete
            && !self.bwd_mid_level_aborted
            && bwd_deg <= fwd_work.saturating_mul(8).max(1024)
        {
            let max_bwd_depth = match (self.max_finite_hops, self.known_best_len) {
                (Some(a), Some(b)) => a.min(b).saturating_sub(1),
                (Some(a), None) => a.saturating_sub(1),
                (None, Some(b)) => b.saturating_sub(1),
                (None, None) => u32::MAX,
            };
            let work_budget: u64 = if self.max_finite_hops.is_some() || self.known_best_len.is_some()
            {
                65_536
            } else {
                16_384
            };
            self.expand_bwd_bounded(ctx, bwd_depth, max_bwd_depth, bwd_work, work_budget)?;
        }

        Ok(WalkPrecheckResult::ProceedToRestricted)
    }

    /// Continues backward walk BFS from `self.walk_bwd_frontier` up to `max_bwd_depth` or
    /// `work_budget` edges so Stage 3 gets tighter `bwd_map` lower bounds (and full
    /// co-reachability pruning whenever the backward component fits inside the budget).
    fn expand_bwd_bounded(
        &mut self,
        ctx: &mut ExecutionContext,
        mut bwd_depth: u32,
        max_bwd_depth: u32,
        mut bwd_work: u64,
        work_budget: u64,
    ) -> Result<()> {
        while !self.walk_bwd_frontier.is_empty() && bwd_depth < max_bwd_depth {
            if bwd_work >= work_budget {
                break;
            }
            ctx.check_interrupted()?;

            self.walk_next_frontier.clear();
            if self.walk_bwd_frontier.len() >= 2 {
                self.walk_bwd_frontier
                    .sort_unstable_by_key(|e| (e.dfa_state, e.node_id));
            }

            let next_bwd_dist = bwd_depth + 1;
            let mut aborted = false;
            let mut pos = 0;
            while pos < self.walk_bwd_frontier.len() && !aborted {
                let s = self.walk_bwd_frontier[pos].dfa_state;
                let run_start = pos;
                pos += 1;
                while pos < self.walk_bwd_frontier.len()
                    && self.walk_bwd_frontier[pos].dfa_state == s
                {
                    pos += 1;
                }
                let run = &self.walk_bwd_frontier[run_start..pos];
                let first_u = run[0].node_id;
                let last_u = run[run.len() - 1].node_id;

                let dfa = if self.flipped {
                    self.dfa_inv.as_ref().expect("flipped requires dfa_inv")
                } else {
                    &self.dfa
                };
                for t in &dfa.reverse_connections[s as usize] {
                    let mut cursor = self.provider.sorted_label_cursor(
                        t.label_id,
                        t.inverse,
                        first_u,
                        last_u,
                    )?;
                    let bwd_map = &mut self.bwd_map;
                    let next_frontier = &mut self.walk_next_frontier;
                    cursor.scan_all_sorted::<true, _, _, _>(
                        run,
                        |e| e.node_id,
                        |_, v, _| {
                            bwd_work += 1;
                            if bwd_work > work_budget {
                                aborted = true;
                                return false;
                            }
                            let next_st = (v, t.to);
                            if let std::collections::hash_map::Entry::Vacant(slot) =
                                bwd_map.entry(next_st)
                            {
                                slot.insert((NO_NODE, next_bwd_dist));
                                next_frontier.push(WalkFrontierEntry {
                                    dfa_state: t.to,
                                    idx: NO_NODE,
                                    node_id: v,
                                });
                            }
                            true
                        },
                    )?;
                    if aborted {
                        break;
                    }
                }
            }
            if aborted {
                break;
            }
            std::mem::swap(&mut self.walk_bwd_frontier, &mut self.walk_next_frontier);
            bwd_depth = next_bwd_dist;
            self.bwd_completed_depth = bwd_depth;
            if self.walk_bwd_frontier.is_empty() {
                self.bwd_complete = true;
            }
        }
        Ok(())
    }

    #[inline]
    fn effective_max_len(&self) -> Option<u32> {
        let mut bound = self.max_finite_hops;
        for b in [self.known_best_len, self.selector.max_useful_dist()]
            .into_iter()
            .flatten()
        {
            bound = Some(bound.map_or(b, |cur| cur.min(b)));
        }
        bound
    }
}

impl<const RESTRICTOR: u8> BindingIdIter for RestrictedBfsCheck<RESTRICTOR> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.open.clear();
        self.selector.reset();
        self.neighbor_iter = None;
        self.edge_buf.clear();
        self.edge_pos = 0;
        self.current_transition = 0;
        self.first_next = true;
        self.precheck_done = false;
        self.known_best_len = None;
        self.bwd_completed_depth = 0;
        self.bwd_complete = false;
        self.bwd_mid_level_aborted = false;
        self.flipped = false;
        self.initial_fwd_deg = u64::MAX;
        self.initial_bwd_deg = u64::MAX;

        self.start_node_id = resolve_endpoint(&self.start, ctx);
        self.end_node_id = resolve_endpoint(&self.end, ctx);

        if self.start_node_id != self.end_node_id {
            let mut fwd_deg: u64 = 0;
            for t in &self.dfa.from_to_connections[self.dfa.start_state as usize] {
                fwd_deg = fwd_deg.saturating_add(self.provider.degree_hint(
                    self.start_node_id,
                    t.label_id,
                    t.inverse,
                )?);
            }
            let mut bwd_deg: u64 = 0;
            for (s, &is_acc) in self.dfa.is_final_state.iter().enumerate() {
                if is_acc {
                    for t in &self.dfa.reverse_connections[s] {
                        bwd_deg = bwd_deg.saturating_add(self.provider.degree_hint(
                            self.end_node_id,
                            t.label_id,
                            t.inverse,
                        )?);
                    }
                }
            }
            // Dynamically flip Stage 2 & Stage 3 to start from the low-degree endpoint when
            // `start` is a high-degree hub and `end` is substantially lower degree.
            if self.dfa_inv.is_some() && fwd_deg >= 32 && bwd_deg.saturating_mul(4) < fwd_deg {
                self.flipped = true;
                std::mem::swap(&mut self.start_node_id, &mut self.end_node_id);
                std::mem::swap(&mut fwd_deg, &mut bwd_deg);
            }
            self.initial_fwd_deg = fwd_deg;
            self.initial_bwd_deg = bwd_deg;
        }

        let active_start_state = if self.flipped {
            self.dfa_inv
                .as_ref()
                .expect("flipped requires dfa_inv")
                .start_state
        } else {
            self.dfa.start_state
        };
        let active_reversed = self.reversed ^ self.flipped;
        let root = ChainNode::root(self.start_node_id, active_start_state);

        if let Some(pv) = &self.path_var {
            ctx.path_store.reset_chain(pv.id, active_reversed);
            if let PathArena::Chain { nodes, .. } = ctx.path_store.slot_mut(pv.id) {
                nodes.push(root);
            }
        } else {
            self.local_nodes.clear();
            self.local_nodes.push(root);
        }

        self.open.push_back((0, 0));
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.first_next {
            self.first_next = false;
            if self.open.is_empty() {
                return Ok(false);
            }
            if self.start_node_id == self.end_node_id {
                if self.dfa.is_final_state[self.dfa.start_state as usize] {
                    if !self.provider.node_exists(self.start_node_id)? {
                        self.open.clear();
                        self.precheck_done = true;
                        return Ok(false);
                    }
                    let (emit, stop) = self.selector.accept(0);
                    // An ACYCLIC path can never revisit start, so no length >= 1 path can exist.
                    if stop || RESTRICTOR == RESTRICT_ACYCLIC {
                        self.open.clear();
                        self.precheck_done = true;
                    }
                    if emit {
                        self.write_path(0, ctx);
                        return Ok(true);
                    }
                } else if RESTRICTOR == RESTRICT_ACYCLIC {
                    self.open.clear();
                    self.precheck_done = true;
                    return Ok(false);
                }
            }
        }

        if !self.precheck_done {
            self.precheck_done = true;
            if self.open.is_empty() {
                return Ok(false);
            }
            match self.run_walk_precheck(ctx)? {
                WalkPrecheckResult::Unreachable => {
                    self.open.clear();
                    return Ok(false);
                }
                WalkPrecheckResult::EmittedShortcut => {
                    return Ok(true);
                }
                WalkPrecheckResult::ProceedToRestricted => {}
            }
        }

        while let Some(&(cur_idx, cur_dist)) = self.open.front() {
            ctx.check_interrupted()?;

            if self.selector.can_stop_before_expanding(cur_dist) {
                self.open.clear();
                self.neighbor_iter = None;
                return Ok(false);
            }
            let max_len = self.effective_max_len();
            if max_len.is_some_and(|limit| cur_dist + 1 > limit) {
                self.open.clear();
                self.neighbor_iter = None;
                return Ok(false);
            }

            let cur = if let Some(pv) = &self.path_var {
                match ctx.path_store.slot_mut(pv.id) {
                    PathArena::Chain { nodes, .. } => nodes[cur_idx as usize],
                    _ => unreachable!(),
                }
            } else {
                self.local_nodes[cur_idx as usize]
            };

            let dfa = if self.flipped {
                self.dfa_inv.as_ref().expect("flipped requires dfa_inv")
            } else {
                &self.dfa
            };
            let transitions = &dfa.from_to_connections[cur.dfa_state() as usize];
            let next_dist = cur_dist + 1;

            loop {
                if self.edge_pos >= self.edge_buf.len() {
                    self.edge_buf.clear();
                    self.edge_pos = 0;
                    if let Some(iter) = self.neighbor_iter.as_mut() {
                        if !iter.fill_next_batch(&mut self.edge_buf)? {
                            self.neighbor_iter = None;
                            self.current_transition += 1;
                            continue;
                        }
                    } else {
                        if self.current_transition >= transitions.len() {
                            self.open.pop_front();
                            self.current_transition = 0;
                            break;
                        }
                        let t = transitions[self.current_transition];
                        self.neighbor_iter = self.provider.neighbors_first_batch(
                            cur.node_id(),
                            t.label_id,
                            t.inverse,
                            &mut self.edge_buf,
                        )?;
                        if self.edge_buf.is_empty() {
                            self.neighbor_iter = None;
                            self.current_transition += 1;
                            continue;
                        }
                    }
                }

                let t = transitions[self.current_transition];
                let target_is_final = dfa.is_final_state[t.to as usize];
                let mut found: Option<(u32, bool)> = None;
                let mut stop_now = false;
                let bwd_complete = self.bwd_complete;
                let bwd_fallback_h = self.bwd_completed_depth.saturating_add(1);
                let bwd_map = &self.bwd_map;

                {
                    let nodes: &mut Vec<ChainNode> = if let Some(pv) = &self.path_var {
                        match ctx.path_store.slot_mut(pv.id) {
                            PathArena::Chain { nodes, .. } => nodes,
                            _ => unreachable!(),
                        }
                    } else {
                        &mut self.local_nodes
                    };

                    while self.edge_pos < self.edge_buf.len() {
                        let (v, edge_id) = self.edge_buf[self.edge_pos];
                        self.edge_pos += 1;

                        let is_solution = v == self.end_node_id && target_is_final;

                        // Backward co-reachability & admissible A* walk-distance lower bound:
                        // every valid restricted path is a walk, so any `(v, t.to)` that cannot
                        // reach `(end, F)` (or whose walk lower bound exceeds `max_len`) is pruned.
                        if !is_solution {
                            let h = match bwd_map.get(&(v, t.to)) {
                                Some(&(_, d)) => d,
                                None if bwd_complete => continue,
                                None => bwd_fallback_h,
                            };
                            if max_len.is_some_and(|limit| next_dist.saturating_add(h) > limit) {
                                continue;
                            }
                        }

                        // For SIMPLE and ACYCLIC, a path can never pass through `end_node_id` as an
                        // interior node and later return to it, so prune immediately when hitting
                        // `end_node_id` in a non-final state (and never expand past it if final).
                        if (RESTRICTOR == RESTRICT_SIMPLE || RESTRICTOR == RESTRICT_ACYCLIC)
                            && v == self.end_node_id
                            && !target_is_final
                        {
                            continue;
                        }

                        let can_enqueue_level = self.selector.should_enqueue(next_dist);
                        if !can_enqueue_level && !is_solution {
                            continue;
                        }

                        let Some(mut add_to_open) = check_restrictor::<RESTRICTOR>(
                            nodes,
                            cur_idx,
                            self.start_node_id,
                            v,
                            edge_id,
                            target_is_final,
                        ) else {
                            continue;
                        };

                        if !can_enqueue_level
                            || ((RESTRICTOR == RESTRICT_SIMPLE || RESTRICTOR == RESTRICT_ACYCLIC)
                                && v == self.end_node_id)
                        {
                            add_to_open = false;
                        }

                        if is_solution {
                            let (emit, stop) = self.selector.accept(next_dist);
                            if !emit && !add_to_open {
                                if stop {
                                    stop_now = true;
                                    break;
                                }
                                continue;
                            }
                            let new_idx = nodes.len() as u32;
                            nodes.push(ChainNode::new(
                                v, edge_id, t.label_id, t.inverse, t.to, cur_idx,
                            ));
                            if add_to_open && !stop && self.selector.should_enqueue(next_dist) {
                                self.open.push_back((new_idx, next_dist));
                            }
                            if emit {
                                found = Some((new_idx, stop));
                                break;
                            } else if stop {
                                stop_now = true;
                                break;
                            }
                        } else if add_to_open {
                            let new_idx = nodes.len() as u32;
                            nodes.push(ChainNode::new(
                                v, edge_id, t.label_id, t.inverse, t.to, cur_idx,
                            ));
                            self.open.push_back((new_idx, next_dist));
                        }
                    }
                }

                if let Some((idx, stop)) = found {
                    if stop {
                        self.open.clear();
                        self.neighbor_iter = None;
                        self.edge_buf.clear();
                        self.edge_pos = 0;
                    } else if self.edge_pos >= self.edge_buf.len() && self.neighbor_iter.is_none() {
                        self.current_transition += 1;
                    }
                    self.write_path(idx, ctx);
                    return Ok(true);
                }
                if stop_now {
                    self.open.clear();
                    self.neighbor_iter = None;
                    self.edge_buf.clear();
                    self.edge_pos = 0;
                    return Ok(false);
                }

                if self.neighbor_iter.is_none() {
                    self.current_transition += 1;
                }
            }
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
        let dir = if self.reversed { "reverse" } else { "forward" };
        PlanNode::new(format!("Path{}Check", restrictor_label::<RESTRICTOR>()))
            .with_details(format!("{} [{}]", self.description, dir))
            .with_kind(OperatorKind::Generic)
            .with_estimate(self.estimate)
    }
}
