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
/// Designed for sorted BFS frontiers (`u_0 < u_1 < u_2 < ...`): holds a single `RwLock::read()`
/// guard per 4 KB leaf page via [`BptIter::scan_pinned_leaf`], seeking and decoding all matching
/// nodes on that leaf with zero per-edge lock overhead and zero `Record<22>` copies.
pub struct SortedLabelCursor {
    inner: BptIter<22>,
    label_b: [u8; 4],
    graph_id: u32,
    continuing_node: Option<u64>,
    last_reached: u64,
    exhausted: bool,
}

impl std::fmt::Debug for SortedLabelCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SortedLabelCursor")
            .field("continuing_node", &self.continuing_node)
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl SortedLabelCursor {
    #[inline]
    fn make_node_target(&self, node_id: u64) -> Record<22> {
        let node_b = NodeId::new(node_id, self.graph_id).to_6_bytes();
        let mut target = [0u8; 22];
        target[0..4].copy_from_slice(&self.label_b);
        target[4..10].copy_from_slice(&node_b);
        Record::new(target)
    }

    /// Processes as many consecutive items from `items[*pos..]` as fall on the next pinned leaf
    /// page under a **single** `RwLock::read()` guard, advancing `*pos` past every completely
    /// scanned item.
    ///
    /// - `DISTINCT_NODE == true`: skips consecutive parallel edges to the same `reached_node`.
    /// - `DISTINCT_NODE == false`: delivers every parallel `(reached_node, edge_id)`.
    /// - `item_node(&items[i])` MUST be strictly increasing in `i`.
    /// - `on_edge(item, reached_node, edge_id)` returns `true` to continue, or `false` to stop
    ///   immediately.
    ///
    /// Returns `Ok(true)` if `on_edge` requested early stop, `Ok(false)` otherwise.
    #[inline]
    pub fn scan_one_leaf<const DISTINCT_NODE: bool, T, FNode, FEdge>(
        &mut self,
        items: &[T],
        pos: &mut usize,
        mut item_node: FNode,
        mut on_edge: FEdge,
    ) -> Result<bool>
    where
        FNode: FnMut(&T) -> u64,
        FEdge: FnMut(&T, u64, u64) -> bool,
    {
        if self.exhausted || *pos >= items.len() {
            *pos = items.len();
            return Ok(false);
        }

        // If we are not continuing a node split across a leaf boundary, jump directly to the leaf
        // containing `items[*pos]` whenever it lies past the currently pinned leaf.
        if self.continuing_node.is_none() {
            let first_u = item_node(&items[*pos]);
            let target = self.make_node_target(first_u);
            if !self.inner.can_seek_in_current_leaf(&target)
                && self.inner.seek_and_peek(&target)?.is_none()
            {
                self.exhausted = true;
                *pos = items.len();
                return Ok(false);
            }
        }

        let label_b = self.label_b;
        let graph_id = self.graph_id;
        let continuing_node = &mut self.continuing_node;
        let last_reached = &mut self.last_reached;
        let exhausted = &mut self.exhausted;

        let Some(stopped_early) = self.inner.scan_pinned_leaf(|scanner| {
            let last_rec = scanner.last_record();
            let leaf_last_node = if last_rec[0..4] == label_b {
                decode_u48(&last_rec[4..10])
            } else {
                // Leaf extends into a subsequent label (> label_b), so every remaining record for
                // `label_b` lies on this leaf.
                u64::MAX
            };
            let mut has_peeked = false;

            while *pos < items.len() {
                let item = &items[*pos];
                let u = item_node(item);

                if *continuing_node == Some(u) {
                    // Resuming `u` after hitting a leaf boundary (or early stop): preserve
                    // `last_reached` so parallel edges split across leaves stay deduplicated.
                    *continuing_node = None;
                } else {
                    if u > leaf_last_node {
                        break;
                    }
                    *last_reached = u64::MAX;

                    if !has_peeked {
                        if scanner.peek_record().is_none() {
                            if scanner.exceeded_max() {
                                *exhausted = true;
                                *pos = items.len();
                            }
                            break;
                        }
                        has_peeked = true;
                    }

                    let rec_node = decode_u48(&scanner.current_record()[4..10]);
                    if rec_node > u {
                        *pos += 1;
                        continue;
                    }
                    if rec_node < u {
                        let node_b = NodeId::new(u, graph_id).to_6_bytes();
                        let mut target = [0u8; 22];
                        target[0..4].copy_from_slice(&label_b);
                        target[4..10].copy_from_slice(&node_b);
                        let Some(rec) = scanner.seek_in_leaf(&Record::new(target)) else {
                            if scanner.exceeded_max() {
                                *exhausted = true;
                                *pos = items.len();
                            }
                            break;
                        };
                        if decode_u48(&rec[4..10]) > u {
                            *pos += 1;
                            continue;
                        }
                    }
                }

                // Drain all edges for `u` residing on this pinned leaf.
                loop {
                    let rec = if has_peeked {
                        has_peeked = false;
                        scanner.current_record()
                    } else {
                        match scanner.peek_record() {
                            Some(r) => r,
                            None => {
                                if scanner.exceeded_max() {
                                    *exhausted = true;
                                    *pos = items.len();
                                } else {
                                    *continuing_node = Some(u);
                                }
                                return false;
                            }
                        }
                    };

                    let rec_node = decode_u48(&rec[4..10]);
                    if rec_node != u {
                        // Keep this slot decoded & unconsumed as lookahead for the next item.
                        has_peeked = true;
                        *pos += 1;
                        break;
                    }

                    let reached = decode_u48(&rec[10..16]);
                    let edge_id = decode_u48(&rec[16..22]);
                    scanner.advance();

                    if DISTINCT_NODE {
                        if reached == *last_reached {
                            continue;
                        }
                        *last_reached = reached;
                    }

                    if !on_edge(item, reached, edge_id) {
                        *continuing_node = Some(u);
                        return true;
                    }
                }
            }

            false
        })?
        else {
            self.continuing_node = None;
            self.exhausted = true;
            *pos = items.len();
            return Ok(false);
        };

        Ok(stopped_early)
    }

    /// Scans all edges for every item in `items` (strictly increasing `item_node`) across as many
    /// pinned leaves as needed, acquiring one `RwLock::read()` guard per touched leaf page.
    ///
    /// Returns `Ok(true)` if `on_edge` returned `false` (stopped early), `Ok(false)` otherwise.
    #[inline]
    pub fn scan_all_sorted<const DISTINCT_NODE: bool, T, FNode, FEdge>(
        &mut self,
        items: &[T],
        mut item_node: FNode,
        mut on_edge: FEdge,
    ) -> Result<bool>
    where
        FNode: FnMut(&T) -> u64,
        FEdge: FnMut(&T, u64, u64) -> bool,
    {
        let mut pos = 0;
        while pos < items.len() {
            if self.scan_one_leaf::<DISTINCT_NODE, _, _, _>(
                items,
                &mut pos,
                &mut item_node,
                &mut on_edge,
            )? {
                return Ok(true);
            }
        }
        Ok(false)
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
            continuing_node: None,
            last_reached: u64::MAX,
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
