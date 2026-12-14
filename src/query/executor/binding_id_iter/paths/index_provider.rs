use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::catalog::ids::{LabelId, NodeId};
use crate::error::Result;
use crate::storage::bplus_tree::{BptIter, Record};

#[inline]
fn decode_u48(bytes: &[u8]) -> u64 {
    ((bytes[0] as u64) << 40)
        | ((bytes[1] as u64) << 32)
        | ((bytes[2] as u64) << 24)
        | ((bytes[3] as u64) << 16)
        | ((bytes[4] as u64) << 8)
        | (bytes[5] as u64)
}

/// Zero-allocation streaming cursor over edges matching `(node_id, label_id, direction)`.
/// Yields `(reached_node_id, edge_id)` directly from B+Tree leaf pages.
pub struct PathNeighborIter {
    inner: BptIter<22>,
    exhausted: bool,
}

impl std::fmt::Debug for PathNeighborIter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PathNeighborIter")
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl PathNeighborIter {
    /// Returns the next `(reached_node_id, edge_id)` or `None` when exhausted.
    #[inline]
    pub fn next_edge(&mut self) -> Result<Option<(u64, u64)>> {
        if self.exhausted {
            return Ok(None);
        }
        match self.inner.next() {
            Some(Ok(rec)) => {
                // Record<22>: [Label(4B) | StartNode(6B) | ReachedNode(6B) | Edge(6B)]
                let reached_node = decode_u48(&rec[10..16]);
                let edge_id = decode_u48(&rec[16..22]);
                Ok(Some((reached_node, edge_id)))
            }
            Some(Err(e)) => {
                self.exhausted = true;
                Err(e)
            }
            None => {
                self.exhausted = true;
                Ok(None)
            }
        }
    }

    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}

/// Streaming cursor over distinct starting nodes incident to a `(label_id, direction)` transition.
/// Because `StartNode` is the second key column immediately after `LabelId`, B+Tree order yields
/// starting nodes in sorted ascending order, allowing O(1) consecutive deduplication.
pub struct StartNodeIter {
    inner: BptIter<22>,
    last_node: Option<u64>,
    exhausted: bool,
}

impl std::fmt::Debug for StartNodeIter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartNodeIter")
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl StartNodeIter {
    #[inline]
    pub fn next_node(&mut self) -> Result<Option<u64>> {
        if self.exhausted {
            return Ok(None);
        }
        loop {
            match self.inner.next() {
                Some(Ok(rec)) => {
                    let start_node = decode_u48(&rec[4..10]);
                    if self.last_node != Some(start_node) {
                        self.last_node = Some(start_node);
                        return Ok(Some(start_node));
                    }
                }
                Some(Err(e)) => {
                    self.exhausted = true;
                    return Err(e);
                }
                None => {
                    self.exhausted = true;
                    return Ok(None);
                }
            }
        }
    }
}

/// Streaming cursor over all node IDs in `node_name` (used only for nullable unfixed paths).
pub struct AllNodesIter {
    inner: BptIter<15>,
    exhausted: bool,
}

impl std::fmt::Debug for AllNodesIter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AllNodesIter")
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl AllNodesIter {
    #[inline]
    pub fn next_node(&mut self) -> Result<Option<u64>> {
        if self.exhausted {
            return Ok(None);
        }
        match self.inner.next() {
            Some(Ok(rec)) => Ok(Some(decode_u48(&rec[0..6]))),
            Some(Err(e)) => {
                self.exhausted = true;
                Err(e)
            }
            None => {
                self.exhausted = true;
                Ok(None)
            }
        }
    }
}

/// Streaming B+Tree index provider shared by RPQ path iterators.
#[derive(Debug, Clone)]
pub struct PathIndexProvider {
    catalog: Arc<GraphCatalog>,
}

impl PathIndexProvider {
    pub fn new(catalog: Arc<GraphCatalog>) -> Self {
        Self { catalog }
    }

    #[inline]
    pub fn node_exists(&self, node_id: u64) -> Result<bool> {
        self.catalog
            .node_exists(NodeId::new(node_id, self.catalog.graph_id))
    }

    /// Opens a streaming cursor over all edges incident to `node_id` with `label_id` in the
    /// requested direction (`inverse == false`: outgoing `node -> reached`; `true`: incoming `node <- reached`).
    pub fn neighbors(
        &self,
        node_id: u64,
        label_id: LabelId,
        inverse: bool,
    ) -> Result<PathNeighborIter> {
        let label_b = label_id.to_4_bytes();
        let node_b = NodeId::new(node_id, self.catalog.graph_id).to_6_bytes();

        let mut min = [0u8; 22];
        min[0..4].copy_from_slice(&label_b);
        min[4..10].copy_from_slice(&node_b);

        let mut max = [0xFFu8; 22];
        max[0..4].copy_from_slice(&label_b);
        max[4..10].copy_from_slice(&node_b);

        let tree = if !inverse {
            &self.catalog.label_from_to_edge
        } else {
            &self.catalog.label_to_from_edge
        };

        let inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        Ok(PathNeighborIter {
            inner,
            exhausted: false,
        })
    }

    /// Opens a streaming cursor over distinct starting nodes that have at least one edge matching
    /// `(label_id, inverse)`.
    pub fn start_nodes(&self, label_id: LabelId, inverse: bool) -> Result<StartNodeIter> {
        let label_b = label_id.to_4_bytes();

        let mut min = [0u8; 22];
        min[0..4].copy_from_slice(&label_b);

        let mut max = [0xFFu8; 22];
        max[0..4].copy_from_slice(&label_b);

        let tree = if !inverse {
            &self.catalog.label_from_to_edge
        } else {
            &self.catalog.label_to_from_edge
        };

        let inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        Ok(StartNodeIter {
            inner,
            last_node: None,
            exhausted: false,
        })
    }

    /// Opens a streaming cursor over all node IDs in the graph (used for nullable unfixed RPQs).
    pub fn all_nodes(&self) -> Result<AllNodesIter> {
        let inner = self
            .catalog
            .node_name
            .get_range(&Record::zero(), &Record::max_value())?;
        Ok(AllNodesIter {
            inner,
            exhausted: false,
        })
    }
}
