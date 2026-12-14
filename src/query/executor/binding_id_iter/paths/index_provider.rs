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
    last_node: u64,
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

    /// Returns the next `(reached_node_id, edge_id)` skipping consecutive parallel edges to the
    /// same `reached_node_id`. Because `Record<22>` is ordered `[Label | Start | Reached | Edge]`,
    /// parallel edges with identical `(Label, Start, Reached)` are always contiguous; skipping them
    /// in a single register compare avoids redundant hash lookups in `ANY` / `ANY SHORTEST WALKS`.
    #[inline]
    pub fn next_distinct_node(&mut self) -> Result<Option<(u64, u64)>> {
        if self.exhausted {
            return Ok(None);
        }
        loop {
            match self.inner.next() {
                Some(Ok(rec)) => {
                    let reached_node = decode_u48(&rec[10..16]);
                    if reached_node == self.last_node {
                        continue;
                    }
                    self.last_node = reached_node;
                    let edge_id = decode_u48(&rec[16..22]);
                    return Ok(Some((reached_node, edge_id)));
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

    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}

/// Monotonic leapfrog B+Tree cursor over a single `(label_id, inverse)` range spanning
/// `[first_node_id ..= last_node_id]`.
///
/// Designed for sorted BFS frontiers (`u_0 < u_1 < u_2 < ...`): uses `BptIter::seek_and_peek`
/// so consecutive nodes stay on the pinned leaf page (0 buffer-pool lookups) or cached parent
/// directory (1 lookup), and reuses the lookahead record when adjacent nodes are back-to-back.
pub struct SortedLabelCursor {
    inner: BptIter<22>,
    label_b: [u8; 4],
    graph_id: u32,
    current_node: u64,
    last_reached: u64,
    buffered: Option<Record<22>>,
    exhausted: bool,
}

impl std::fmt::Debug for SortedLabelCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SortedLabelCursor")
            .field("current_node", &self.current_node)
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl SortedLabelCursor {
    /// Positions the cursor at `node_id` (must be called in strictly increasing `node_id` order).
    #[inline]
    pub fn seek_node(&mut self, node_id: u64) -> Result<()> {
        self.current_node = node_id;
        self.last_reached = u64::MAX;

        if let Some(rec) = self.buffered {
            let rec_node = decode_u48(&rec[4..10]);
            if rec_node >= node_id {
                // Either already positioned on `node_id`'s first edge (`==`), or `node_id` has
                // no edges (`>`) and `rec` remains lookahead for a future node. Zero B+Tree calls!
                return Ok(());
            }
            self.buffered = None;
        }

        if self.exhausted {
            return Ok(());
        }

        let node_b = NodeId::new(node_id, self.graph_id).to_6_bytes();
        let mut target = [0u8; 22];
        target[0..4].copy_from_slice(&self.label_b);
        target[4..10].copy_from_slice(&node_b);

        match self.inner.seek_and_peek(&Record::new(target))? {
            Some(rec) => {
                // Consume the peeked slot so subsequent `inner.next()` yields strictly after `rec`.
                let _ = self.inner.next();
                self.buffered = Some(rec);
            }
            None => {
                self.exhausted = true;
            }
        }
        Ok(())
    }

    /// Returns the next `(reached_node_id, edge_id)` for the currently sought `current_node`,
    /// preserving all parallel edges (required by `ALL SHORTEST WALKS` / `SHORTEST k` / `TRAILS`).
    #[inline]
    pub fn next_edge(&mut self) -> Result<Option<(u64, u64)>> {
        let rec = if let Some(r) = self.buffered.take() {
            r
        } else if self.exhausted {
            return Ok(None);
        } else {
            match self.inner.next() {
                Some(Ok(r)) => r,
                Some(Err(e)) => {
                    self.exhausted = true;
                    return Err(e);
                }
                None => {
                    self.exhausted = true;
                    return Ok(None);
                }
            }
        };

        let start_node = decode_u48(&rec[4..10]);
        if start_node != self.current_node {
            self.buffered = Some(rec);
            return Ok(None);
        }

        let reached = decode_u48(&rec[10..16]);
        let edge_id = decode_u48(&rec[16..22]);
        Ok(Some((reached, edge_id)))
    }

    /// Returns the next `(reached_node_id, edge_id)` for the currently sought `current_node`,
    /// skipping consecutive duplicate parallel edges to the same `reached_node_id`.
    #[inline]
    pub fn next_distinct_node(&mut self) -> Result<Option<(u64, u64)>> {
        loop {
            let rec = if let Some(r) = self.buffered.take() {
                r
            } else if self.exhausted {
                return Ok(None);
            } else {
                match self.inner.next() {
                    Some(Ok(r)) => r,
                    Some(Err(e)) => {
                        self.exhausted = true;
                        return Err(e);
                    }
                    None => {
                        self.exhausted = true;
                        return Ok(None);
                    }
                }
            };

            let start_node = decode_u48(&rec[4..10]);
            if start_node != self.current_node {
                self.buffered = Some(rec);
                return Ok(None);
            }

            let reached = decode_u48(&rec[10..16]);
            if reached == self.last_reached {
                continue;
            }
            self.last_reached = reached;
            let edge_id = decode_u48(&rec[16..22]);
            return Ok(Some((reached, edge_id)));
        }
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

    #[inline]
    pub fn node_id_upper_bound(&self) -> u64 {
        self.catalog.node_id_upper_bound()
    }

    /// Opens a leapfrog [`SortedLabelCursor`] for a sorted frontier spanning `[first_node..=last_node]`.
    pub fn sorted_label_cursor(
        &self,
        label_id: LabelId,
        inverse: bool,
        first_node: u64,
        last_node: u64,
    ) -> Result<SortedLabelCursor> {
        let label_b = label_id.to_4_bytes();
        let first_b = NodeId::new(first_node, self.catalog.graph_id).to_6_bytes();
        let last_b = NodeId::new(last_node, self.catalog.graph_id).to_6_bytes();

        let mut min = [0u8; 22];
        min[0..4].copy_from_slice(&label_b);
        min[4..10].copy_from_slice(&first_b);

        let mut max = [0xFFu8; 22];
        max[0..4].copy_from_slice(&label_b);
        max[4..10].copy_from_slice(&last_b);

        let tree = if !inverse {
            &self.catalog.label_from_to_edge
        } else {
            &self.catalog.label_to_from_edge
        };

        let inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        Ok(SortedLabelCursor {
            inner,
            label_b,
            graph_id: self.catalog.graph_id,
            current_node: u64::MAX,
            last_reached: u64::MAX,
            buffered: None,
            exhausted: false,
        })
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
            last_node: u64::MAX,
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
