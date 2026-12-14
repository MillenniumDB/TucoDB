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
    ChainNode, NO_NODE, PathArena, PathStore,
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
                if self.neighbor_iter.is_none() {
                    if self.current_transition >= transitions.len() {
                        self.open.pop_front();
                        self.current_transition = 0;
                        break;
                    }
                    let t = transitions[self.current_transition];
                    self.neighbor_iter =
                        Some(self.provider.neighbors(cur.node_id(), t.label_id, t.inverse)?);
                }

                let t = transitions[self.current_transition];
                let target_is_final = self.dfa.is_final_state[t.to as usize];
                let mut found: Option<(u64, u32)> = None;

                if let Some(iter) = self.neighbor_iter.as_mut() {
                    let nodes: &mut Vec<ChainNode> = if let Some(pv) = &self.path_var {
                        match ctx.path_store.slot_mut(pv.id) {
                            PathArena::Chain { nodes, .. } => nodes,
                            _ => unreachable!(),
                        }
                    } else {
                        &mut self.local_nodes
                    };

                    while let Some((v, edge_id)) = iter.next_edge()? {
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
                    self.write_end_and_path(reached_id, idx, ctx);
                    return Ok(true);
                }

                self.neighbor_iter = None;
                self.current_transition += 1;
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
/// `end` endpoints are bound. Supports early termination once `Any` / `AllShortest` / `ShortestK` /
/// `ShortestKGroups` budgets are satisfied.
#[derive(Debug)]
pub struct RestrictedBfsCheck<const RESTRICTOR: u8> {
    provider: PathIndexProvider,
    dfa: RpqDfa,
    start: VarOr<NodeId>,
    end: VarOr<NodeId>,
    path_var: Option<Var>,
    reversed: bool,
    selector: CheckSelectorState,
    description: String,
    estimate: Option<PlanEstimate>,

    local_nodes: Vec<ChainNode>,
    open: VecDeque<(u32, u32)>,
    start_node_id: u64,
    end_node_id: u64,
    first_next: bool,
    current_transition: usize,
    neighbor_iter: Option<PathNeighborIter>,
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
        Self {
            provider,
            dfa,
            start,
            end,
            path_var,
            reversed,
            selector: CheckSelectorState::from_selector(selector),
            description,
            estimate,
            local_nodes: Vec::new(),
            open: VecDeque::new(),
            start_node_id: 0,
            end_node_id: 0,
            first_next: false,
            current_transition: 0,
            neighbor_iter: None,
        }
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
}

impl<const RESTRICTOR: u8> BindingIdIter for RestrictedBfsCheck<RESTRICTOR> {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.open.clear();
        self.selector.reset();
        self.neighbor_iter = None;
        self.current_transition = 0;
        self.first_next = true;

        self.start_node_id = resolve_endpoint(&self.start, ctx);
        self.end_node_id = resolve_endpoint(&self.end, ctx);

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
            if self.start_node_id == self.end_node_id {
                if self.dfa.is_final_state[self.dfa.start_state as usize] {
                    if !self.provider.node_exists(self.start_node_id)? {
                        self.open.clear();
                        return Ok(false);
                    }
                    let (emit, stop) = self.selector.accept(0);
                    // An ACYCLIC path can never revisit start, so no length >= 1 path can exist.
                    if stop || RESTRICTOR == RESTRICT_ACYCLIC {
                        self.open.clear();
                    }
                    if emit {
                        self.write_path(0, ctx);
                        return Ok(true);
                    }
                } else if RESTRICTOR == RESTRICT_ACYCLIC {
                    self.open.clear();
                    return Ok(false);
                }
            }
        }

        while let Some(&(cur_idx, cur_dist)) = self.open.front() {
            ctx.check_interrupted()?;

            if self.selector.can_stop_before_expanding(cur_dist) {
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

            let transitions = &self.dfa.from_to_connections[cur.dfa_state() as usize];
            let next_dist = cur_dist + 1;

            loop {
                if self.neighbor_iter.is_none() {
                    if self.current_transition >= transitions.len() {
                        self.open.pop_front();
                        self.current_transition = 0;
                        break;
                    }
                    let t = transitions[self.current_transition];
                    self.neighbor_iter =
                        Some(self.provider.neighbors(cur.node_id(), t.label_id, t.inverse)?);
                }

                let t = transitions[self.current_transition];
                let target_is_final = self.dfa.is_final_state[t.to as usize];
                let mut found: Option<(u32, bool)> = None;
                let mut stop_now = false;

                if let Some(iter) = self.neighbor_iter.as_mut() {
                    let nodes: &mut Vec<ChainNode> = if let Some(pv) = &self.path_var {
                        match ctx.path_store.slot_mut(pv.id) {
                            PathArena::Chain { nodes, .. } => nodes,
                            _ => unreachable!(),
                        }
                    } else {
                        &mut self.local_nodes
                    };

                    while let Some((v, edge_id)) = iter.next_edge()? {
                        let is_solution = v == self.end_node_id && target_is_final;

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
                    }
                    self.write_path(idx, ctx);
                    return Ok(true);
                }
                if stop_now {
                    self.open.clear();
                    self.neighbor_iter = None;
                    return Ok(false);
                }

                self.neighbor_iter = None;
                self.current_transition += 1;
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
