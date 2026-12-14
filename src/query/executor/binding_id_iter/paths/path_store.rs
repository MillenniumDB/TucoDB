use std::sync::Arc;

use crate::catalog::ids::{EdgeId, LabelId, NodeId};
use crate::catalog::{GraphPath, PathStep, Value};

/// Sentinel `path_id` stored in a zeroed 4-byte `BindingId` slot (means `NULL` / no path).
pub const NO_PATH_ID: u32 = 0;

/// Sentinel parent index for root nodes in [`ChainNode`] arenas.
pub const NO_NODE: u32 = u32::MAX;

/// Sentinel edge index in [`DagState`] / [`PredEdge`] linked lists.
pub const NO_EDGE: u32 = u32::MAX;

/// Single search node in a parent-pointer path arena (used by `AnyWalksBfsEnum`,
/// `AnyWalksBfsCheck`, and future `Simple` / `Acyclic` / `Trails` iterators).
#[derive(Debug, Clone, Copy)]
pub struct ChainNode {
    pub node_id: u64,
    pub edge_id: u64,
    pub label_id: LabelId,
    /// Direction of the transition that reached `node_id` from `parent`.
    pub inverse: bool,
    pub dfa_state: u32,
    pub parent: u32,
}

/// Crossing edge connecting the forward and backward frontiers in bidirectional BFS.
#[derive(Debug, Clone, Copy)]
pub struct BidirBridge {
    pub edge_id: u64,
    pub label_id: LabelId,
    /// Forward direction from `fwd[meet_fwd]` to `bwd[meet_bwd]`.
    pub inverse: bool,
}

/// Predecessor linked-list edge in a shortest-path DAG arena.
#[derive(Debug, Clone, Copy)]
pub struct PredEdge {
    pub prev_state: u32,
    pub edge_id: u64,
    pub label_id: LabelId,
    /// Direction of the transition from `prev_state` to the state owning this predecessor list.
    pub inverse: bool,
    pub next_edge: u32,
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
                            start_id = entry.node_id;
                            break;
                        }
                        steps.push(PathStep {
                            edge_id: EdgeId::new(entry.edge_id, graph_id),
                            label_id: entry.label_id,
                            inverse: entry.inverse,
                            node_id: NodeId::new(entry.node_id, graph_id),
                        });
                        cur = entry.parent;
                    }
                    steps.reverse();
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                } else {
                    let mut steps = Vec::new();
                    let mut cur = *active_idx;
                    let start_id = nodes[cur as usize].node_id;
                    while nodes[cur as usize].parent != NO_NODE {
                        let entry = nodes[cur as usize];
                        let next_node = nodes[entry.parent as usize].node_id;
                        steps.push(PathStep {
                            edge_id: EdgeId::new(entry.edge_id, graph_id),
                            label_id: entry.label_id,
                            inverse: !entry.inverse,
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
                    let start = NodeId::new(fwd[*meet_fwd as usize].node_id, graph_id);
                    return Some(GraphPath::new(start, Vec::new()));
                };

                // 1. Forward prefix: start -> ... -> fwd[meet_fwd]
                let mut steps = Vec::new();
                let mut cur = *meet_fwd;
                let start_id;
                loop {
                    let entry = fwd[cur as usize];
                    if entry.parent == NO_NODE {
                        start_id = entry.node_id;
                        break;
                    }
                    steps.push(PathStep {
                        edge_id: EdgeId::new(entry.edge_id, graph_id),
                        label_id: entry.label_id,
                        inverse: entry.inverse,
                        node_id: NodeId::new(entry.node_id, graph_id),
                    });
                    cur = entry.parent;
                }
                steps.reverse();

                // 2. Bridge edge: fwd[meet_fwd] -> bwd[meet_bwd]
                if *meet_bwd == NO_NODE || (*meet_bwd as usize) >= bwd.len() {
                    return None;
                }
                steps.push(PathStep {
                    edge_id: EdgeId::new(br.edge_id, graph_id),
                    label_id: br.label_id,
                    inverse: br.inverse,
                    node_id: NodeId::new(bwd[*meet_bwd as usize].node_id, graph_id),
                });

                // 3. Backward suffix: bwd[meet_bwd] -> ... -> end
                let mut cur_b = *meet_bwd;
                while bwd[cur_b as usize].parent != NO_NODE {
                    let entry = bwd[cur_b as usize];
                    let next_node = bwd[entry.parent as usize].node_id;
                    steps.push(PathStep {
                        edge_id: EdgeId::new(entry.edge_id, graph_id),
                        label_id: entry.label_id,
                        inverse: !entry.inverse,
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
                            edge_id: EdgeId::new(e.edge_id, graph_id),
                            label_id: e.label_id,
                            inverse: e.inverse,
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
                            edge_id: EdgeId::new(e.edge_id, graph_id),
                            label_id: e.label_id,
                            inverse: !e.inverse,
                            node_id: NodeId::new(states[next_st_idx as usize].node_id, graph_id),
                        });
                    }
                    Some(GraphPath::new(NodeId::new(start_id, graph_id), steps))
                }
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
