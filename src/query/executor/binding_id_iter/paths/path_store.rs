use std::sync::Arc;

use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::catalog::{GraphPath, PathStep, Value};

/// Sentinel `path_id` stored in a zeroed 4-byte `BindingId` slot (means `NULL` / no path).
pub const NO_PATH_ID: u32 = 0;

/// Sentinel parent index for root nodes in [`ChainNode`] arenas.
pub const NO_NODE: u32 = u32::MAX;

/// Sentinel edge index in [`DagState`] / [`PredEdge`] linked lists.
pub const NO_EDGE: u32 = u32::MAX;

const U48_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
const INV_BIT_U64: u64 = 1u64 << 63;
/// DFA states use 31 bits: the low 16 in the top of `node_and_state`, the high 15 in bits 48..63
/// of `edge_and_inv` (bit 63 is the inverse flag).
const STATE_LO_BITS: u32 = 16;
const STATE_HI_MASK: u64 = 0x7FFF;
const MAX_CHAIN_STATE: u32 = (1 << 31) - 1;
const _: () = assert!(
    crate::query::executor::binding_id_iter::paths::automaton::MAX_DFA_STATES
        <= MAX_CHAIN_STATE as usize
);
const INV_BIT_U32: u32 = 1u32 << 31;

/// Compact 24-byte search node in a parent-pointer path arena (down from 40 bytes).
///
/// Packs 48-bit `node_id` and the low 16 bits of `dfa_state` into `node_and_state`, 48-bit
/// `edge_id`, the high 15 bits of `dfa_state` and 1-bit `inverse` into `edge_and_inv`, and raw
/// `label_id: u32` (graph_id is supplied lazily at materialization time) alongside `parent: u32`.
#[derive(Debug, Clone, Copy)]
pub struct ChainNode {
    node_and_state: u64,
    edge_and_inv: u64,
    label_id: u32,
    pub parent: u32,
}

const _: () = assert!(std::mem::size_of::<ChainNode>() == 24);

impl ChainNode {
    #[inline]
    pub fn new(
        node_id: u64,
        edge_id: u64,
        label_id: LabelId,
        inverse: bool,
        dfa_state: u32,
        parent: u32,
    ) -> Self {
        debug_assert!(node_id <= U48_MASK);
        debug_assert!(edge_id <= U48_MASK);
        debug_assert!(
            dfa_state <= MAX_CHAIN_STATE,
            "DFA state {dfa_state} does not fit in ChainNode"
        );
        Self {
            node_and_state: (node_id & U48_MASK) | (((dfa_state & 0xFFFF) as u64) << 48),
            edge_and_inv: (edge_id & U48_MASK)
                | (((dfa_state >> STATE_LO_BITS) as u64 & STATE_HI_MASK) << 48)
                | if inverse { INV_BIT_U64 } else { 0 },
            label_id: label_id.id,
            parent,
        }
    }

    #[inline]
    pub fn root(node_id: u64, dfa_state: u32) -> Self {
        debug_assert!(node_id <= U48_MASK);
        debug_assert!(
            dfa_state <= MAX_CHAIN_STATE,
            "DFA state {dfa_state} does not fit in ChainNode"
        );
        Self {
            node_and_state: (node_id & U48_MASK) | (((dfa_state & 0xFFFF) as u64) << 48),
            edge_and_inv: ((dfa_state >> STATE_LO_BITS) as u64 & STATE_HI_MASK) << 48,
            label_id: 0,
            parent: NO_NODE,
        }
    }

    #[inline]
    pub const fn node_id(self) -> u64 {
        self.node_and_state & U48_MASK
    }

    #[inline]
    pub const fn dfa_state(self) -> u32 {
        let lo = (self.node_and_state >> 48) as u32;
        let hi = ((self.edge_and_inv >> 48) & STATE_HI_MASK) as u32;
        (hi << STATE_LO_BITS) | lo
    }

    #[inline]
    pub const fn edge_id(self) -> u64 {
        self.edge_and_inv & U48_MASK
    }

    #[inline]
    pub const fn inverse(self) -> bool {
        (self.edge_and_inv & INV_BIT_U64) != 0
    }

    #[inline]
    pub const fn label_id(self, graph_id: u32) -> LabelId {
        LabelId::new(self.label_id, graph_id)
    }
}

/// Crossing edge connecting the forward and backward frontiers in bidirectional BFS.
#[derive(Debug, Clone, Copy)]
pub struct BidirBridge {
    edge_and_inv: u64,
    label_id: u32,
}

impl BidirBridge {
    #[inline]
    pub const fn new(edge_id: u64, label_id: LabelId, inverse: bool) -> Self {
        Self {
            edge_and_inv: (edge_id & U48_MASK) | if inverse { INV_BIT_U64 } else { 0 },
            label_id: label_id.id,
        }
    }

    #[inline]
    pub const fn edge_id(self) -> u64 {
        self.edge_and_inv & U48_MASK
    }

    #[inline]
    pub const fn inverse(self) -> bool {
        (self.edge_and_inv & INV_BIT_U64) != 0
    }

    #[inline]
    pub const fn label_id(self, graph_id: u32) -> LabelId {
        LabelId::new(self.label_id, graph_id)
    }
}

/// Compact 20-byte predecessor linked-list edge in a shortest-path DAG arena (down from 32 bytes).
///
/// Packs 48-bit `edge_id` across `(edge_lo, edge_hi_and_inv)` with `inverse` in bit 31, alongside
/// raw `label_id: u32`, `prev_state: u32`, and `next_edge: u32` (4-byte aligned, zero padding).
#[derive(Debug, Clone, Copy)]
pub struct PredEdge {
    pub prev_state: u32,
    edge_lo: u32,
    edge_hi_and_inv: u32,
    label_id: u32,
    pub next_edge: u32,
}

const _: () = assert!(std::mem::size_of::<PredEdge>() == 20);

impl PredEdge {
    #[inline]
    pub fn new(prev_state: u32, edge_id: u64, label_id: LabelId, inverse: bool) -> Self {
        debug_assert!(edge_id <= U48_MASK);
        Self {
            prev_state,
            edge_lo: edge_id as u32,
            edge_hi_and_inv: ((edge_id >> 32) as u32 & 0xFFFF)
                | if inverse { INV_BIT_U32 } else { 0 },
            label_id: label_id.id,
            next_edge: NO_EDGE,
        }
    }

    #[inline]
    pub const fn edge_id(self) -> u64 {
        (self.edge_lo as u64) | (((self.edge_hi_and_inv & 0xFFFF) as u64) << 32)
    }

    #[inline]
    pub const fn inverse(self) -> bool {
        (self.edge_hi_and_inv & INV_BIT_U32) != 0
    }

    #[inline]
    pub const fn label_id(self, graph_id: u32) -> LabelId {
        LabelId::new(self.label_id, graph_id)
    }
}

/// Single `(node_id, dfa_state)` vertex in a shortest-path DAG arena.
#[derive(Debug, Clone, Copy)]
pub struct DagState {
    pub node_id: u64,
    pub dfa_state: u32,
    pub dist: u32,
    pub first_edge: u32,
    pub last_edge: u32,
}

/// Arena slot backing a single active path variable in [`PathStore`].
#[derive(Debug, Default)]
pub enum PathArena {
    #[default]
    Empty,
    Chain {
        nodes: Vec<ChainNode>,
        active_idx: u32,
        reversed: bool,
    },
    Bidirectional {
        fwd: Vec<ChainNode>,
        bwd: Vec<ChainNode>,
        meet_fwd: u32,
        meet_bwd: u32,
        bridge: Option<BidirBridge>,
        reversed: bool,
    },
    Dag {
        states: Vec<DagState>,
        edges: Vec<PredEdge>,
        /// Active DFS stack `(state_idx, pred_edge_idx)` from target (index 0) back to root.
        active_stack: Vec<(u32, u32)>,
        reversed: bool,
    },
    BidirectionalDag {
        fwd_states: Vec<DagState>,
        fwd_edges: Vec<PredEdge>,
        bwd_states: Vec<DagState>,
        bwd_edges: Vec<PredEdge>,
        fwd_stack: Vec<(u32, u32)>,
        bwd_stack: Vec<(u32, u32)>,
        active_bridge: Option<BidirBridge>,
        reversed: bool,
    },
}

impl PathArena {
    /// Materializes the currently active path in this arena into a [`GraphPath`] in canonical
    /// `from -> ... -> to` order.
    pub fn materialize(&self, graph_id: u32) -> Option<GraphPath> {
        match self {
            Self::Empty => None,
            Self::Chain {
                nodes,
                active_idx,
                reversed,
            } => {
                if *active_idx == NO_NODE || (*active_idx as usize) >= nodes.len() {
                    return None;
                }
                if !*reversed {
                    let mut steps = Vec::new();
                    let mut cur = *active_idx;
                    let start_id;
                    loop {
                        let entry = nodes[cur as usize];
                        if entry.parent == NO_NODE {
                            start_id = entry.node_id();
                            break;
                        }
                        steps.push(PathStep {
                            edge_id: EdgeId::new(entry.edge_id(), graph_id),
                            label_id: entry.label_id(graph_id),
                            inverse: entry.inverse(),
                            node_id: NodeId::new(entry.node_id(), graph_id),
                        });
                        cur = entry.parent;
                    }
                    steps.reverse();
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                } else {
                    let mut steps = Vec::new();
                    let mut cur = *active_idx;
                    let start_id = nodes[cur as usize].node_id();
                    while nodes[cur as usize].parent != NO_NODE {
                        let entry = nodes[cur as usize];
                        let next_node = nodes[entry.parent as usize].node_id();
                        steps.push(PathStep {
                            edge_id: EdgeId::new(entry.edge_id(), graph_id),
                            label_id: entry.label_id(graph_id),
                            inverse: !entry.inverse(),
                            node_id: NodeId::new(next_node, graph_id),
                        });
                        cur = entry.parent;
                    }
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                }
            }
            Self::Bidirectional {
                fwd,
                bwd,
                meet_fwd,
                meet_bwd,
                bridge,
                reversed,
            } => {
                if *meet_fwd == NO_NODE || (*meet_fwd as usize) >= fwd.len() {
                    return None;
                }

                // 0-length path
                let Some(br) = *bridge else {
                    let start = NodeId::new(fwd[*meet_fwd as usize].node_id(), graph_id);
                    return Some(GraphPath::new(start, Vec::new()));
                };

                // 1. Forward prefix: start -> ... -> fwd[meet_fwd]
                let mut steps = Vec::new();
                let mut cur = *meet_fwd;
                let start_id;
                loop {
                    let entry = fwd[cur as usize];
                    if entry.parent == NO_NODE {
                        start_id = entry.node_id();
                        break;
                    }
                    steps.push(PathStep {
                        edge_id: EdgeId::new(entry.edge_id(), graph_id),
                        label_id: entry.label_id(graph_id),
                        inverse: entry.inverse(),
                        node_id: NodeId::new(entry.node_id(), graph_id),
                    });
                    cur = entry.parent;
                }
                steps.reverse();

                // 2. Bridge edge: fwd[meet_fwd] -> bwd[meet_bwd]
                if *meet_bwd == NO_NODE || (*meet_bwd as usize) >= bwd.len() {
                    return None;
                }
                steps.push(PathStep {
                    edge_id: EdgeId::new(br.edge_id(), graph_id),
                    label_id: br.label_id(graph_id),
                    inverse: br.inverse(),
                    node_id: NodeId::new(bwd[*meet_bwd as usize].node_id(), graph_id),
                });

                // 3. Backward suffix: bwd[meet_bwd] -> ... -> end
                let mut cur_b = *meet_bwd;
                while bwd[cur_b as usize].parent != NO_NODE {
                    let entry = bwd[cur_b as usize];
                    let next_node = bwd[entry.parent as usize].node_id();
                    steps.push(PathStep {
                        edge_id: EdgeId::new(entry.edge_id(), graph_id),
                        label_id: entry.label_id(graph_id),
                        inverse: !entry.inverse(),
                        node_id: NodeId::new(next_node, graph_id),
                    });
                    cur_b = entry.parent;
                }

                let path = GraphPath::new(NodeId::new(start_id, graph_id), steps);
                Some(if *reversed { path.reverse() } else { path })
            }
            Self::Dag {
                states,
                edges,
                active_stack,
                reversed,
            } => {
                if active_stack.is_empty() {
                    return None;
                }
                if !*reversed {
                    let root_idx = active_stack.last().unwrap().0;
                    let start_id = states[root_idx as usize].node_id;
                    let mut steps = Vec::with_capacity(active_stack.len().saturating_sub(1));
                    for &(st_idx, edge_idx) in active_stack[..active_stack.len() - 1].iter().rev() {
                        let e = edges[edge_idx as usize];
                        steps.push(PathStep {
                            edge_id: EdgeId::new(e.edge_id(), graph_id),
                            label_id: e.label_id(graph_id),
                            inverse: e.inverse(),
                            node_id: NodeId::new(states[st_idx as usize].node_id, graph_id),
                        });
                    }
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                } else {
                    let start_id = states[active_stack[0].0 as usize].node_id;
                    let mut steps = Vec::with_capacity(active_stack.len().saturating_sub(1));
                    for win in active_stack.windows(2) {
                        let (_, edge_idx) = win[0];
                        let (next_st_idx, _) = win[1];
                        let e = edges[edge_idx as usize];
                        steps.push(PathStep {
                            edge_id: EdgeId::new(e.edge_id(), graph_id),
                            label_id: e.label_id(graph_id),
                            inverse: !e.inverse(),
                            node_id: NodeId::new(states[next_st_idx as usize].node_id, graph_id),
                        });
                    }
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                }
            }
            Self::BidirectionalDag {
                fwd_states,
                fwd_edges,
                bwd_states,
                bwd_edges,
                fwd_stack,
                bwd_stack,
                active_bridge,
                reversed,
            } => {
                if fwd_stack.is_empty() {
                    return None;
                }
                let root_idx = fwd_stack.last().unwrap().0;
                let start_id = fwd_states[root_idx as usize].node_id;

                // 0-length path
                let Some(br) = *active_bridge else {
                    return Some(GraphPath::new(NodeId::new(start_id, graph_id), Vec::new()));
                };
                if bwd_stack.is_empty() {
                    return None;
                }

                let total_steps =
                    fwd_stack.len().saturating_sub(1) + 1 + bwd_stack.len().saturating_sub(1);
                let mut steps = Vec::with_capacity(total_steps);

                // 1. Forward prefix: start -> ... -> fwd_states[meet_fwd]
                for &(st_idx, edge_idx) in fwd_stack[..fwd_stack.len() - 1].iter().rev() {
                    let e = fwd_edges[edge_idx as usize];
                    steps.push(PathStep {
                        edge_id: EdgeId::new(e.edge_id(), graph_id),
                        label_id: e.label_id(graph_id),
                        inverse: e.inverse(),
                        node_id: NodeId::new(fwd_states[st_idx as usize].node_id, graph_id),
                    });
                }

                // 2. Bridge edge: fwd_states[meet_fwd] -> bwd_states[meet_bwd]
                steps.push(PathStep {
                    edge_id: EdgeId::new(br.edge_id(), graph_id),
                    label_id: br.label_id(graph_id),
                    inverse: br.inverse(),
                    node_id: NodeId::new(bwd_states[bwd_stack[0].0 as usize].node_id, graph_id),
                });

                // 3. Backward suffix: bwd_states[meet_bwd] -> ... -> end
                for win in bwd_stack.windows(2) {
                    let (_, edge_idx) = win[0];
                    let (next_st_idx, _) = win[1];
                    let e = bwd_edges[edge_idx as usize];
                    steps.push(PathStep {
                        edge_id: EdgeId::new(e.edge_id(), graph_id),
                        label_id: e.label_id(graph_id),
                        inverse: !e.inverse(),
                        node_id: NodeId::new(bwd_states[next_st_idx as usize].node_id, graph_id),
                    });
                }

                let path = GraphPath::new(NodeId::new(start_id, graph_id), steps);
                Some(if *reversed { path.reverse() } else { path })
            }
        }
    }
}

/// Safe, per-query path arena manager owned by [`crate::query::context::ExecutionContext`].
///
/// Path iterators write their search states directly into their assigned arena slot and emit only
/// a 4-byte `path_id` (`slot + 1`) into `BindingId`. `BGPIter` materializes a `Value::Path`
/// lazily only for rows that survive every downstream join in the BGP.
#[derive(Debug, Default)]
pub struct PathStore {
    slots: Vec<PathArena>,
}

impl PathStore {
    pub fn new() -> Self {
        Self { slots: Vec::new() }
    }

    #[inline]
    pub const fn path_id_for_slot(slot: usize) -> u32 {
        (slot as u32) + 1
    }

    fn ensure_len(&mut self, slot: usize) {
        if slot >= self.slots.len() {
            self.slots.resize_with(slot + 1, PathArena::default);
        }
    }

    /// Prepares `slot` as a cleared [`PathArena::Chain`], reusing existing vector capacity.
    pub fn reset_chain(&mut self, slot: usize, reversed: bool) {
        self.ensure_len(slot);
        match &mut self.slots[slot] {
            PathArena::Chain {
                nodes,
                active_idx,
                reversed: rev,
            } => {
                nodes.clear();
                *active_idx = NO_NODE;
                *rev = reversed;
            }
            other => {
                *other = PathArena::Chain {
                    nodes: Vec::new(),
                    active_idx: NO_NODE,
                    reversed,
                };
            }
        }
    }

    /// Prepares `slot` as a cleared [`PathArena::Bidirectional`], reusing existing vector capacity.
    pub fn reset_bidirectional(&mut self, slot: usize, reversed: bool) {
        self.ensure_len(slot);
        match &mut self.slots[slot] {
            PathArena::Bidirectional {
                fwd,
                bwd,
                meet_fwd,
                meet_bwd,
                bridge,
                reversed: rev,
            } => {
                fwd.clear();
                bwd.clear();
                *meet_fwd = NO_NODE;
                *meet_bwd = NO_NODE;
                *bridge = None;
                *rev = reversed;
            }
            other => {
                *other = PathArena::Bidirectional {
                    fwd: Vec::new(),
                    bwd: Vec::new(),
                    meet_fwd: NO_NODE,
                    meet_bwd: NO_NODE,
                    bridge: None,
                    reversed,
                };
            }
        }
    }

    /// Prepares `slot` as a cleared [`PathArena::Dag`], reusing existing vector capacity.
    pub fn reset_dag(&mut self, slot: usize, reversed: bool) {
        self.ensure_len(slot);
        match &mut self.slots[slot] {
            PathArena::Dag {
                states,
                edges,
                active_stack,
                reversed: rev,
            } => {
                states.clear();
                edges.clear();
                active_stack.clear();
                *rev = reversed;
            }
            other => {
                *other = PathArena::Dag {
                    states: Vec::new(),
                    edges: Vec::new(),
                    active_stack: Vec::new(),
                    reversed,
                };
            }
        }
    }

    /// Prepares `slot` as a cleared [`PathArena::BidirectionalDag`], reusing existing capacity.
    pub fn reset_bidirectional_dag(&mut self, slot: usize, reversed: bool) {
        self.ensure_len(slot);
        match &mut self.slots[slot] {
            PathArena::BidirectionalDag {
                fwd_states,
                fwd_edges,
                bwd_states,
                bwd_edges,
                fwd_stack,
                bwd_stack,
                active_bridge,
                reversed: rev,
            } => {
                fwd_states.clear();
                fwd_edges.clear();
                bwd_states.clear();
                bwd_edges.clear();
                fwd_stack.clear();
                bwd_stack.clear();
                *active_bridge = None;
                *rev = reversed;
            }
            other => {
                *other = PathArena::BidirectionalDag {
                    fwd_states: Vec::new(),
                    fwd_edges: Vec::new(),
                    bwd_states: Vec::new(),
                    bwd_edges: Vec::new(),
                    fwd_stack: Vec::new(),
                    bwd_stack: Vec::new(),
                    active_bridge: None,
                    reversed,
                };
            }
        }
    }

    #[inline]
    pub fn slot_mut(&mut self, slot: usize) -> &mut PathArena {
        self.ensure_len(slot);
        &mut self.slots[slot]
    }

    /// Materializes the path referenced by `path_id` into `Value::Path`, or `Value::Null` if
    /// `path_id == NO_PATH_ID` or the slot has no active path.
    pub fn materialize(&self, path_id: u32, graph_id: u32) -> Value {
        if path_id == NO_PATH_ID {
            return Value::Null;
        }
        let slot = (path_id - 1) as usize;
        let Some(arena) = self.slots.get(slot) else {
            return Value::Null;
        };
        match arena.materialize(graph_id) {
            Some(path) => Value::Path(Arc::new(path)),
            None => Value::Null,
        }
    }
}

#[cfg(test)]
mod chain_node_tests {
    use super::*;

    #[test]
    fn dfa_state_round_trips_beyond_16_bits() {
        for state in [0, 1, 0xFFFF, 0x1_0000, 0x1_2345, MAX_CHAIN_STATE] {
            for inverse in [false, true] {
                let n = ChainNode::new(U48_MASK, U48_MASK, LabelId::new(7, 0), inverse, state, 3);
                assert_eq!(n.dfa_state(), state);
                assert_eq!(n.inverse(), inverse);
                assert_eq!(n.node_id(), U48_MASK);
                assert_eq!(n.edge_id(), U48_MASK);
                assert_eq!(ChainNode::root(42, state).dfa_state(), state);
            }
        }
    }
}
