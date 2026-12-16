use std::cell::RefCell;
use std::sync::Arc;

use crate::catalog::ids::{LabelId, NodeId};
use crate::catalog::{CsrAdj, CsrEdges, GraphCatalog};
use crate::error::Result;
use crate::query::executor::binding_id_iter::paths::automaton::RpqTransition;
use crate::storage::bplus_tree::{BptIter, Record};

/// Edge budget per `SortedLabelCursor::scan_one_leaf` call on CSR-backed cursors.
/// Keeps lazy `LIMIT k` queries responsive even when scanning a high-degree hub.
const CSR_LAZY_BATCH_EDGES: usize = 256;

/// Max entries kept in a single `PathIndexProvider`'s lock-free local CSR cache.
const LOCAL_CSR_MAX_SLOTS: usize = 16;

#[inline]
fn decode_u32_be(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[inline]
fn decode_u48(bytes: &[u8]) -> u64 {
    ((bytes[0] as u64) << 40)
        | ((bytes[1] as u64) << 32)
        | ((bytes[2] as u64) << 24)
        | ((bytes[3] as u64) << 16)
        | ((bytes[4] as u64) << 8)
        | (bytes[5] as u64)
}

struct BptNeighborCursor {
    inner: BptIter<22>,
    heat_catalog: Option<Arc<GraphCatalog>>,
    label_id: LabelId,
    inverse: bool,
    scanned_edges: u64,
    buf: Vec<(u64, u64)>,
    pos: usize,
    eof: bool,
}

impl BptNeighborCursor {
    /// Drains the next pinned B+Tree leaf page into `out` under a single `RwLock::read()` guard.
    #[inline]
    fn fill_next_leaf_into(&mut self, out: &mut Vec<(u64, u64)>) -> Result<bool> {
        out.clear();
        if self.eof {
            return Ok(false);
        }
        while out.is_empty() {
            let mut hit_max = false;
            let Some(()) = self.inner.scan_pinned_leaf(|scanner| {
                while let Some(rec) = scanner.peek_record() {
                    // Record<22>: [Label(4B) | StartNode(6B) | ReachedNode(6B) | Edge(6B)]
                    out.push((decode_u48(&rec[10..16]), decode_u48(&rec[16..22])));
                    scanner.advance();
                }
                hit_max = scanner.exceeded_max();
            })?
            else {
                self.eof = true;
                return Ok(false);
            };
            self.scanned_edges += out.len() as u64;
            if hit_max {
                self.eof = true;
                if out.is_empty() {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    #[inline]
    fn refill(&mut self) -> Result<bool> {
        self.pos = 0;
        let mut buf = std::mem::take(&mut self.buf);
        let res = self.fill_next_leaf_into(&mut buf);
        self.buf = buf;
        res
    }
}

impl Drop for BptNeighborCursor {
    fn drop(&mut self) {
        if let Some(ref catalog) = self.heat_catalog
            && self.scanned_edges > 0
        {
            catalog
                .csr_cache
                .record_scan(self.label_id, self.inverse, self.scanned_edges);
        }
    }
}

enum NeighborBackend {
    Csr {
        csr: Arc<CsrAdj>,
        idx: usize,
        end: usize,
    },
    Bpt(Box<BptNeighborCursor>),
}

/// Zero-allocation streaming cursor over edges matching `(node_id, label_id, direction)`.
/// Yields `(reached_node_id, edge_id)` from either an in-memory CSR slice or B+Tree leaf pages.
pub struct PathNeighborIter {
    backend: NeighborBackend,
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
    /// Fills `out` with the next batch of `(reached_node_id, edge_id)` pairs (one pinned B+Tree
    /// leaf page, or up to `CSR_LAZY_BATCH_EDGES` CSR edges), reusing `out`'s allocation.
    /// Returns `Ok(true)` if `out` is non-empty, `Ok(false)` when exhausted.
    #[inline]
    pub fn fill_next_batch(&mut self, out: &mut Vec<(u64, u64)>) -> Result<bool> {
        out.clear();
        if self.exhausted {
            return Ok(false);
        }
        match &mut self.backend {
            NeighborBackend::Csr { csr, idx, end } => {
                if *idx >= *end {
                    self.exhausted = true;
                    return Ok(false);
                }
                let batch_end = (*idx + CSR_LAZY_BATCH_EDGES).min(*end);
                let neighbors = csr.neighbors();
                match csr.edges() {
                    CsrEdges::U32(es) => {
                        for i in *idx..batch_end {
                            out.push((neighbors[i] as u64, es[i] as u64));
                        }
                    }
                    CsrEdges::U64(es) => {
                        for i in *idx..batch_end {
                            out.push((neighbors[i] as u64, es[i]));
                        }
                    }
                }
                *idx = batch_end;
                if *idx >= *end {
                    self.exhausted = true;
                }
                Ok(!out.is_empty())
            }
            NeighborBackend::Bpt(bpt) => match bpt.fill_next_leaf_into(out) {
                Ok(true) => Ok(true),
                Ok(false) => {
                    self.exhausted = true;
                    Ok(false)
                }
                Err(e) => {
                    self.exhausted = true;
                    Err(e)
                }
            },
        }
    }

    /// Returns the next `(reached_node_id, edge_id)` or `None` when exhausted.
    #[inline]
    pub fn next_edge(&mut self) -> Result<Option<(u64, u64)>> {
        if self.exhausted {
            return Ok(None);
        }
        match &mut self.backend {
            NeighborBackend::Csr { csr, idx, end } => {
                if *idx >= *end {
                    self.exhausted = true;
                    return Ok(None);
                }
                let i = *idx;
                *idx = i + 1;
                let reached_node = csr.neighbors()[i] as u64;
                let edge_id = csr.edges().get_u64(i);
                Ok(Some((reached_node, edge_id)))
            }
            NeighborBackend::Bpt(bpt) => {
                if bpt.pos >= bpt.buf.len() {
                    match bpt.refill() {
                        Ok(true) => {}
                        Ok(false) => {
                            self.exhausted = true;
                            return Ok(None);
                        }
                        Err(e) => {
                            self.exhausted = true;
                            return Err(e);
                        }
                    }
                }
                let pair = bpt.buf[bpt.pos];
                bpt.pos += 1;
                Ok(Some(pair))
            }
        }
    }

    /// Returns the next `(reached_node_id, edge_id)` skipping consecutive parallel edges to the
    /// same `reached_node_id`. Because records are ordered `[Label | Start | Reached | Edge]`,
    /// parallel edges with identical `(Label, Start, Reached)` are always contiguous.
    #[inline]
    pub fn next_distinct_node(&mut self) -> Result<Option<(u64, u64)>> {
        if self.exhausted {
            return Ok(None);
        }
        match &mut self.backend {
            NeighborBackend::Csr { csr, idx, end } => {
                let neighbors = csr.neighbors();
                let edges = csr.edges();
                while *idx < *end {
                    let i = *idx;
                    *idx = i + 1;
                    let reached_node = neighbors[i] as u64;
                    if reached_node == self.last_node {
                        continue;
                    }
                    self.last_node = reached_node;
                    return Ok(Some((reached_node, edges.get_u64(i))));
                }
                self.exhausted = true;
                Ok(None)
            }
            NeighborBackend::Bpt(bpt) => loop {
                if bpt.pos >= bpt.buf.len() {
                    match bpt.refill() {
                        Ok(true) => {}
                        Ok(false) => {
                            self.exhausted = true;
                            return Ok(None);
                        }
                        Err(e) => {
                            self.exhausted = true;
                            return Err(e);
                        }
                    }
                }
                while bpt.pos < bpt.buf.len() {
                    let (reached_node, edge_id) = bpt.buf[bpt.pos];
                    bpt.pos += 1;
                    if reached_node == self.last_node {
                        continue;
                    }
                    self.last_node = reached_node;
                    return Ok(Some((reached_node, edge_id)));
                }
            },
        }
    }

    #[inline]
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}

struct BptSortedLabelCursor {
    inner: BptIter<22>,
    label_id: LabelId,
    inverse: bool,
    label_b: [u8; 4],
    graph_id: u32,
    continuing_node: Option<u64>,
    last_reached: u64,
    exhausted: bool,
    heat_catalog: Option<Arc<GraphCatalog>>,
    scanned_edges: u64,
}

impl Drop for BptSortedLabelCursor {
    fn drop(&mut self) {
        if let Some(ref catalog) = self.heat_catalog
            && self.scanned_edges > 0
        {
            catalog
                .csr_cache
                .record_scan(self.label_id, self.inverse, self.scanned_edges);
        }
    }
}

impl BptSortedLabelCursor {
    #[inline]
    fn make_node_target(&self, node_id: u64) -> Record<22> {
        let node_b = NodeId::new(node_id, self.graph_id).to_6_bytes();
        let mut target = [0u8; 22];
        target[0..4].copy_from_slice(&self.label_b);
        target[4..10].copy_from_slice(&node_b);
        Record::new(target)
    }

    #[inline]
    fn scan_one_leaf<const DISTINCT_NODE: bool, T, FNode, FEdge>(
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
        let mut leaf_scanned: u64 = 0;

        let Some(stopped_early) = self.inner.scan_pinned_leaf(|scanner| {
            let last_rec = scanner.last_record();
            let leaf_last_node = if last_rec[0..4] == label_b {
                decode_u48(&last_rec[4..10])
            } else {
                u64::MAX
            };
            let mut has_peeked = false;

            while *pos < items.len() {
                let item = &items[*pos];
                let u = item_node(item);

                if *continuing_node == Some(u) {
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
                        has_peeked = true;
                        *pos += 1;
                        break;
                    }

                    let reached = decode_u48(&rec[10..16]);
                    let edge_id = decode_u48(&rec[16..22]);
                    scanner.advance();
                    leaf_scanned += 1;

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
            self.scanned_edges += leaf_scanned;
            self.continuing_node = None;
            self.exhausted = true;
            *pos = items.len();
            return Ok(false);
        };

        self.scanned_edges += leaf_scanned;
        Ok(stopped_early)
    }
}

enum SortedLabelBackend {
    Csr {
        csr: Arc<CsrAdj>,
        edge_idx: usize,
        edge_end: usize,
        continuing: bool,
        last_reached: u32,
    },
    Bpt(Box<BptSortedLabelCursor>),
}

/// Lazy pinned-leaf B+Tree cursor that fuses `k >= 3` same-direction transitions into a single
/// scan over `from_to_label_edge` (`!inverse`) or `to_label_from_edge` (`inverse`), filtering by
/// sorted target `(label_u32, target_state)` pairs.
pub struct WideAltBptCursor {
    inner: BptIter<22>,
    inverse: bool,
    graph_id: u32,
    continuing_node: Option<u64>,
    exhausted: bool,
    min_label: u32,
    max_label: u32,
    targets: Vec<(u32, u32)>,
    heat_catalog: Option<Arc<GraphCatalog>>,
    heat_counts: Vec<u64>,
}

impl std::fmt::Debug for WideAltBptCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WideAltBptCursor")
            .field("inverse", &self.inverse)
            .field("labels", &self.targets.len())
            .field("exhausted", &self.exhausted)
            .finish()
    }
}

impl Drop for WideAltBptCursor {
    fn drop(&mut self) {
        if let Some(ref catalog) = self.heat_catalog {
            for (i, &cnt) in self.heat_counts.iter().enumerate() {
                if cnt > 0 {
                    catalog.csr_cache.record_scan(
                        LabelId::new(self.targets[i].0, self.graph_id),
                        self.inverse,
                        cnt,
                    );
                }
            }
        }
    }
}

impl WideAltBptCursor {
    /// Processes one pinned B+Tree leaf page of consecutive sorted frontier items from
    /// `items[*pos..]`, invoking `on_edge(item, reached_node, edge_id, label_id, target_state)`
    /// for every matching edge.
    #[inline]
    pub fn scan_one_leaf<T, FNode, FEdge>(
        &mut self,
        items: &[T],
        pos: &mut usize,
        mut item_node: FNode,
        mut on_edge: FEdge,
    ) -> Result<bool>
    where
        FNode: FnMut(&T) -> u64,
        FEdge: FnMut(&T, u64, u64, LabelId, u32) -> bool,
    {
        if self.exhausted || *pos >= items.len() {
            *pos = items.len();
            return Ok(false);
        }

        if self.continuing_node.is_none() {
            let target_u = item_node(&items[*pos]);
            let mut t_rec = [0u8; 22];
            t_rec[0..6].copy_from_slice(&NodeId::new(target_u, self.graph_id).to_6_bytes());
            let target = Record::new(t_rec);
            if !self.inner.can_seek_in_current_leaf(&target)
                && self.inner.seek_and_peek(&target)?.is_none()
            {
                self.exhausted = true;
                *pos = items.len();
                return Ok(false);
            }
        }

        let inverse = self.inverse;
        let graph_id = self.graph_id;
        let min_label = self.min_label;
        let max_label = self.max_label;
        let targets = &self.targets;
        let heat_counts = &mut self.heat_counts;
        let continuing_node = &mut self.continuing_node;
        let exhausted = &mut self.exhausted;

        let Some(stopped_early) = self.inner.scan_pinned_leaf(|scanner| {
            let leaf_last_node = decode_u48(&scanner.last_record()[0..6]);
            let mut has_peeked = false;

            while *pos < items.len() {
                let item = &items[*pos];
                let u = item_node(item);

                if *continuing_node == Some(u) {
                    *continuing_node = None;
                } else {
                    if u > leaf_last_node {
                        break;
                    }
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
                    let rec_node = decode_u48(&scanner.current_record()[0..6]);
                    if rec_node > u {
                        *pos += 1;
                        continue;
                    }
                    if rec_node < u {
                        let mut t_rec = [0u8; 22];
                        t_rec[0..6].copy_from_slice(&NodeId::new(u, graph_id).to_6_bytes());
                        let Some(rec) = scanner.seek_in_leaf(&Record::new(t_rec)) else {
                            if scanner.exceeded_max() {
                                *exhausted = true;
                                *pos = items.len();
                            }
                            break;
                        };
                        if decode_u48(&rec[0..6]) > u {
                            *pos += 1;
                            continue;
                        }
                    }
                }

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

                    let rec_node = decode_u48(&rec[0..6]);
                    if rec_node != u {
                        has_peeked = true;
                        *pos += 1;
                        break;
                    }

                    // `from_to_label_edge`: [From(0..6) | To(6..12) | Label(12..16) | Edge(16..22)]
                    // `to_label_from_edge`: [To(0..6) | Label(6..10) | From(10..16) | Edge(16..22)]
                    let (reached, label_u32, edge_id) = if !inverse {
                        (
                            decode_u48(&rec[6..12]),
                            decode_u32_be(&rec[12..16]),
                            decode_u48(&rec[16..22]),
                        )
                    } else {
                        (
                            decode_u48(&rec[10..16]),
                            decode_u32_be(&rec[6..10]),
                            decode_u48(&rec[16..22]),
                        )
                    };
                    scanner.advance();

                    if label_u32 >= min_label
                        && label_u32 <= max_label
                        && let Ok(idx) = targets.binary_search_by_key(&label_u32, |&(l, _)| l)
                    {
                        if !heat_counts.is_empty() {
                            heat_counts[idx] += 1;
                        }
                        let target_state = targets[idx].1;
                        if !on_edge(
                            item,
                            reached,
                            edge_id,
                            LabelId::new(label_u32, graph_id),
                            target_state,
                        ) {
                            *continuing_node = Some(u);
                            return true;
                        }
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
}

/// Monotonic cursor over a single `(label_id, inverse)` range spanning `[first_node..=last_node]`.
///
/// Designed for sorted BFS frontiers (`u_0 < u_1 < u_2 < ...`):
/// - When the `(label_id, inverse)` slice is hot in `GraphCatalog::csr_cache`, scans raw
///   in-memory `&[u32]` CSR slices directly with zero lock or B+Tree decoding overhead.
/// - Otherwise falls back to a pinned-leaf B+Tree leapfrog cursor holding a single `RwLock::read()`
///   guard per 4 KB leaf page and recording scan heat for lazy CSR promotion.
pub struct SortedLabelCursor {
    backend: SortedLabelBackend,
}

impl std::fmt::Debug for SortedLabelCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.backend {
            SortedLabelBackend::Csr { continuing, .. } => f
                .debug_struct("SortedLabelCursor::Csr")
                .field("continuing", continuing)
                .finish(),
            SortedLabelBackend::Bpt(b) => f
                .debug_struct("SortedLabelCursor::Bpt")
                .field("continuing_node", &b.continuing_node)
                .field("exhausted", &b.exhausted)
                .finish(),
        }
    }
}

impl SortedLabelCursor {
    /// Processes one batch (one pinned leaf page for B+Tree, or up to `CSR_LAZY_BATCH_EDGES`
    /// edges for CSR) of consecutive items from `items[*pos..]`, advancing `*pos` past every
    /// completely scanned item.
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
        match &mut self.backend {
            SortedLabelBackend::Csr {
                csr,
                edge_idx,
                edge_end,
                continuing,
                last_reached,
            } => {
                if *pos >= items.len() {
                    return Ok(false);
                }
                let offsets = csr.offsets();
                let neighbors = csr.neighbors();
                let num_nodes = csr.num_nodes();
                let mut budget = CSR_LAZY_BATCH_EDGES;

                macro_rules! run_batch {
                    ($edges:expr) => {{
                        let edges = $edges;
                        while *pos < items.len() {
                            let item = &items[*pos];
                            let (mut i, end) = if *continuing {
                                *continuing = false;
                                (*edge_idx, *edge_end)
                            } else {
                                let u = item_node(item) as usize;
                                if u >= num_nodes {
                                    *pos += 1;
                                    continue;
                                }
                                let s = offsets[u] as usize;
                                let e = offsets[u + 1] as usize;
                                if s == e {
                                    *pos += 1;
                                    continue;
                                }
                                *last_reached = u32::MAX;
                                (s, e)
                            };

                            while i < end {
                                let v = neighbors[i];
                                let eid = edges[i] as u64;
                                i += 1;
                                if DISTINCT_NODE {
                                    if v == *last_reached {
                                        continue;
                                    }
                                    *last_reached = v;
                                }
                                if !on_edge(item, v as u64, eid) {
                                    *edge_idx = i;
                                    *edge_end = end;
                                    *continuing = true;
                                    return Ok(true);
                                }
                                budget = budget.saturating_sub(1);
                                if budget == 0 {
                                    if i < end {
                                        *edge_idx = i;
                                        *edge_end = end;
                                        *continuing = true;
                                    } else {
                                        *pos += 1;
                                    }
                                    return Ok(false);
                                }
                            }
                            *pos += 1;
                        }
                        Ok(false)
                    }};
                }

                match csr.edges() {
                    CsrEdges::U32(es) => run_batch!(es),
                    CsrEdges::U64(es) => run_batch!(es),
                }
            }
            SortedLabelBackend::Bpt(bpt) => {
                bpt.scan_one_leaf::<DISTINCT_NODE, _, _, _>(items, pos, item_node, on_edge)
            }
        }
    }

    /// Scans all edges for every item in `items` (strictly increasing `item_node`).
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
        match &mut self.backend {
            SortedLabelBackend::Csr { csr, .. } => {
                let offsets = csr.offsets();
                let neighbors = csr.neighbors();
                let num_nodes = csr.num_nodes();

                macro_rules! run_all {
                    ($edges:expr) => {{
                        let edges = $edges;
                        for item in items {
                            let u = item_node(item) as usize;
                            if u >= num_nodes {
                                continue;
                            }
                            let start = offsets[u] as usize;
                            let end = offsets[u + 1] as usize;
                            let mut last_v = u32::MAX;
                            for i in start..end {
                                let v = neighbors[i];
                                if DISTINCT_NODE {
                                    if v == last_v {
                                        continue;
                                    }
                                    last_v = v;
                                }
                                let eid = edges[i] as u64;
                                if !on_edge(item, v as u64, eid) {
                                    return Ok(true);
                                }
                            }
                        }
                        Ok(false)
                    }};
                }

                match csr.edges() {
                    CsrEdges::U32(es) => run_all!(es),
                    CsrEdges::U64(es) => run_all!(es),
                }
            }
            SortedLabelBackend::Bpt(bpt) => {
                let mut pos = 0;
                while pos < items.len() {
                    if bpt.scan_one_leaf::<DISTINCT_NODE, _, _, _>(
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
    }
}

struct BptStartNodeCursor {
    inner: BptIter<22>,
    last_node: Option<u64>,
    heat_catalog: Option<Arc<GraphCatalog>>,
    label_id: LabelId,
    inverse: bool,
    scanned_edges: u64,
    buf: Vec<u64>,
    pos: usize,
}

impl BptStartNodeCursor {
    fn refill(&mut self) -> Result<bool> {
        self.buf.clear();
        self.pos = 0;
        while self.buf.is_empty() {
            let mut leaf_scanned: u64 = 0;
            let last_node = &mut self.last_node;
            let buf = &mut self.buf;
            let Some(()) = self.inner.scan_pinned_leaf(|scanner| {
                while let Some(rec) = scanner.peek_record() {
                    let start_node = decode_u48(&rec[4..10]);
                    scanner.advance();
                    leaf_scanned += 1;
                    if *last_node != Some(start_node) {
                        *last_node = Some(start_node);
                        buf.push(start_node);
                    }
                }
            })?
            else {
                self.scanned_edges += leaf_scanned;
                return Ok(false);
            };
            self.scanned_edges += leaf_scanned;
        }
        Ok(true)
    }
}

impl Drop for BptStartNodeCursor {
    fn drop(&mut self) {
        if let Some(ref catalog) = self.heat_catalog
            && self.scanned_edges > 0
        {
            catalog
                .csr_cache
                .record_scan(self.label_id, self.inverse, self.scanned_edges);
        }
    }
}

enum StartNodeBackend {
    Csr {
        csr: Arc<CsrAdj>,
        node_idx: usize,
    },
    Bpt(Box<BptStartNodeCursor>),
}

/// Streaming cursor over distinct starting nodes incident to a `(label_id, direction)` transition.
pub struct StartNodeIter {
    backend: StartNodeBackend,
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
        match &mut self.backend {
            StartNodeBackend::Csr { csr, node_idx } => {
                let offsets = csr.offsets();
                let num_nodes = csr.num_nodes();
                while *node_idx < num_nodes {
                    let u = *node_idx;
                    *node_idx = u + 1;
                    if offsets[u] < offsets[u + 1] {
                        return Ok(Some(u as u64));
                    }
                }
                self.exhausted = true;
                Ok(None)
            }
            StartNodeBackend::Bpt(bpt) => {
                if bpt.pos >= bpt.buf.len() {
                    match bpt.refill() {
                        Ok(true) => {}
                        Ok(false) => {
                            self.exhausted = true;
                            return Ok(None);
                        }
                        Err(e) => {
                            self.exhausted = true;
                            return Err(e);
                        }
                    }
                }
                let node = bpt.buf[bpt.pos];
                bpt.pos += 1;
                Ok(Some(node))
            }
        }
    }
}

/// Streaming cursor over all node IDs in `node_name` (used only for nullable unfixed paths),
/// refilled one pinned leaf page at a time via `BptIter::scan_pinned_leaf`.
pub struct AllNodesIter {
    inner: BptIter<15>,
    buf: Vec<u64>,
    pos: usize,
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
    fn refill(&mut self) -> Result<bool> {
        self.buf.clear();
        self.pos = 0;
        while self.buf.is_empty() {
            let buf = &mut self.buf;
            let Some(()) = self.inner.scan_pinned_leaf(|scanner| {
                while let Some(rec) = scanner.peek_record() {
                    buf.push(decode_u48(&rec[0..6]));
                    scanner.advance();
                }
            })?
            else {
                return Ok(false);
            };
        }
        Ok(true)
    }

    #[inline]
    pub fn next_node(&mut self) -> Result<Option<u64>> {
        if self.exhausted {
            return Ok(None);
        }
        if self.pos >= self.buf.len() {
            match self.refill() {
                Ok(true) => {}
                Ok(false) => {
                    self.exhausted = true;
                    return Ok(None);
                }
                Err(e) => {
                    self.exhausted = true;
                    return Err(e);
                }
            }
        }
        let node = self.buf[self.pos];
        self.pos += 1;
        Ok(Some(node))
    }
}

#[derive(Debug, Default)]
struct LocalCsrCache {
    epoch: u64,
    slots: Vec<((u32, bool), Arc<CsrAdj>)>,
}

/// Streaming index provider shared by RPQ path iterators, backed by epoch-invalidated in-memory
/// CSR slices when hot and pinned-leaf B+Tree scans otherwise.
#[derive(Debug)]
pub struct PathIndexProvider {
    catalog: Arc<GraphCatalog>,
    use_csr: bool,
    local_csr: RefCell<LocalCsrCache>,
}

impl Clone for PathIndexProvider {
    fn clone(&self) -> Self {
        Self {
            catalog: self.catalog.clone(),
            use_csr: self.use_csr,
            local_csr: RefCell::new(LocalCsrCache::default()),
        }
    }
}

impl PathIndexProvider {
    pub fn new(catalog: Arc<GraphCatalog>) -> Self {
        Self {
            catalog,
            use_csr: true,
            local_csr: RefCell::new(LocalCsrCache::default()),
        }
    }

    /// Creates a provider that always reads directly from the B+Tree indexes (bypassing
    /// `csr_cache`). Useful for A/B benchmarking and differential tests.
    pub fn without_csr(catalog: Arc<GraphCatalog>) -> Self {
        Self {
            catalog,
            use_csr: false,
            local_csr: RefCell::new(LocalCsrCache::default()),
        }
    }

    #[inline]
    fn get_csr(&self, label_id: LabelId, inverse: bool) -> Result<Option<Arc<CsrAdj>>> {
        if !self.use_csr {
            return Ok(None);
        }
        let cur_epoch = self.catalog.csr_cache.epoch();
        let key = (label_id.id, inverse);

        // Lock-free fast path against this provider's local epoch-checked cache.
        {
            let local = self.local_csr.borrow();
            if local.epoch == cur_epoch {
                for (k, csr) in &local.slots {
                    if *k == key {
                        return Ok(Some(Arc::clone(csr)));
                    }
                }
            }
        }

        let (epoch, maybe_csr) =
            self.catalog
                .csr_cache
                .get_or_maybe_build(&self.catalog, label_id, inverse)?;
        if let Some(ref csr) = maybe_csr {
            let mut local = self.local_csr.borrow_mut();
            if local.epoch != epoch {
                local.slots.clear();
                local.epoch = epoch;
            }
            if !local.slots.iter().any(|(k, _)| *k == key) {
                if local.slots.len() >= LOCAL_CSR_MAX_SLOTS {
                    local.slots.remove(0);
                }
                local.slots.push((key, Arc::clone(csr)));
            }
        }
        Ok(maybe_csr)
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

    /// Returns a fast incident-edge degree hint for `(node_id, label_id, inverse)`:
    /// - On warm CSR: exact O(1) slice length (`~2 ns`).
    /// - On B+Tree: scans at most 64 records on the first leaf page, returning exact degree for
    ///   low-degree vertices (`<= 64`) or `10_000` for high-degree hubs.
    #[inline]
    pub fn degree_hint(&self, node_id: u64, label_id: LabelId, inverse: bool) -> Result<u64> {
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            return Ok(csr.range_of(node_id).len() as u64);
        }

        const HUB_CAP: u64 = 64;
        const HUB_ESTIMATE: u64 = 10_000;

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
        let mut inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        let Some(count) = inner.scan_pinned_leaf(|scanner| {
            let mut n: u64 = 0;
            while n < HUB_CAP && scanner.peek_record().is_some() {
                scanner.advance();
                n += 1;
            }
            if n >= HUB_CAP && scanner.peek_record().is_some() {
                HUB_ESTIMATE
            } else {
                n
            }
        })?
        else {
            return Ok(0);
        };
        Ok(count)
    }

    /// O(log deg) / O(log N) direct 1-hop edge probe between `start_id` and `end_id` along
    /// `(label_id, inverse)`. Returns `Ok(Some(edge_id))` if a matching edge exists.
    #[inline]
    pub fn find_direct_edge(
        &self,
        start_id: u64,
        end_id: u64,
        label_id: LabelId,
        inverse: bool,
    ) -> Result<Option<u64>> {
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            let range = csr.range_of(start_id);
            if range.is_empty() || end_id > u32::MAX as u64 {
                return Ok(None);
            }
            let slice = &csr.neighbors()[range.clone()];
            return Ok(slice
                .binary_search(&(end_id as u32))
                .ok()
                .map(|rel| csr.edges().get_u64(range.start + rel)));
        }

        let (from_id, to_id) = if !inverse {
            (start_id, end_id)
        } else {
            (end_id, start_id)
        };
        let from_b = NodeId::new(from_id, self.catalog.graph_id).to_6_bytes();
        let to_b = NodeId::new(to_id, self.catalog.graph_id).to_6_bytes();
        let label_b = label_id.to_4_bytes();

        // `from_to_label_edge`: [From(6B) | To(6B) | Label(4B) | Edge(6B)]
        let mut min = [0u8; 22];
        min[0..6].copy_from_slice(&from_b);
        min[6..12].copy_from_slice(&to_b);
        min[12..16].copy_from_slice(&label_b);

        let mut max = [0xFFu8; 22];
        max[0..6].copy_from_slice(&from_b);
        max[6..12].copy_from_slice(&to_b);
        max[12..16].copy_from_slice(&label_b);

        let mut iter = self
            .catalog
            .from_to_label_edge
            .get_range(&Record::new(min), &Record::new(max))?;
        Ok(iter.next().transpose()?.map(|rec| decode_u48(&rec[16..22])))
    }

    /// Opens a fused [`WideAltBptCursor`] for `k >= 3` same-direction transitions on a cold
    /// B+Tree when scanning `from_to_label_edge` / `to_label_from_edge` once is cheaper than `k`
    /// separate `label_from_to_edge` scans. Returns `Ok(None)` if CSR is already hot for any
    /// label, directions are mixed, `k < 3`, or the graph's average degree is too dense.
    pub fn try_wide_alt_cursor(
        &self,
        transitions: &[RpqTransition],
        first_node: u64,
        last_node: u64,
        run_len: usize,
    ) -> Result<Option<WideAltBptCursor>> {
        let k = transitions.len();
        if k < 3 {
            return Ok(None);
        }
        let inverse = transitions[0].inverse;
        if !transitions[1..].iter().all(|t| t.inverse == inverse) {
            return Ok(None);
        }
        // If any label is already hot in CSR, raw CSR slices beat node-keyed B+Tree scanning.
        if self.use_csr {
            for t in transitions {
                if self.get_csr(t.label_id, inverse)?.is_some() {
                    return Ok(None);
                }
            }
        }
        if run_len > 64 {
            let total_edges = self.catalog.edge_count_estimation().max(1);
            let total_nodes = self.catalog.node_count_estimation().max(1);
            let avg_total_deg = total_edges / total_nodes;
            if avg_total_deg > (k as u64) * 8 {
                let group_edges: u64 = transitions
                    .iter()
                    .map(|t| self.catalog.edges_with_label_count(t.label_id))
                    .sum();
                if group_edges.saturating_mul(3) < total_edges {
                    return Ok(None);
                }
            }
        }

        let mut targets: Vec<(u32, u32)> = transitions
            .iter()
            .map(|t| (t.label_id.id, t.to))
            .collect();
        targets.sort_unstable_by_key(|&(l, _)| l);
        let min_label = targets[0].0;
        let max_label = targets[targets.len() - 1].0;

        let graph_id = self.catalog.graph_id;
        let first_b = NodeId::new(first_node, graph_id).to_6_bytes();
        let last_b = NodeId::new(last_node, graph_id).to_6_bytes();

        let mut min = [0u8; 22];
        min[0..6].copy_from_slice(&first_b);
        let mut max = [0xFFu8; 22];
        max[0..6].copy_from_slice(&last_b);

        let tree = if !inverse {
            &self.catalog.from_to_label_edge
        } else {
            &self.catalog.to_label_from_edge
        };
        let inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        let heat_counts = if self.use_csr { vec![0u64; targets.len()] } else { Vec::new() };

        Ok(Some(WideAltBptCursor {
            inner,
            inverse,
            graph_id,
            continuing_node: None,
            exhausted: false,
            min_label,
            max_label,
            targets,
            heat_catalog: self.use_csr.then(|| self.catalog.clone()),
            heat_counts,
        }))
    }

    /// Opens a [`SortedLabelCursor`] for a sorted frontier spanning `[first_node..=last_node]`.
    pub fn sorted_label_cursor(
        &self,
        label_id: LabelId,
        inverse: bool,
        first_node: u64,
        last_node: u64,
    ) -> Result<SortedLabelCursor> {
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            return Ok(SortedLabelCursor {
                backend: SortedLabelBackend::Csr {
                    csr,
                    edge_idx: 0,
                    edge_end: 0,
                    continuing: false,
                    last_reached: u32::MAX,
                },
            });
        }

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
            backend: SortedLabelBackend::Bpt(Box::new(BptSortedLabelCursor {
                inner,
                label_id,
                inverse,
                label_b,
                graph_id: self.catalog.graph_id,
                continuing_node: None,
                last_reached: u64::MAX,
                exhausted: false,
                heat_catalog: self.use_csr.then(|| self.catalog.clone()),
                scanned_edges: 0,
            })),
        })
    }

    /// Fast zero-allocation neighbor read into caller's reusable `out` buffer:
    /// - For CSR or low-degree B+Tree vertices fitting on one leaf page (99%+ of vertices),
    ///   drains all edges into `out` under a single `RwLock::read()` with zero `Box` allocations
    ///   and returns `Ok(None)`.
    /// - For high-degree vertices spanning multiple leaves (or > `CSR_LAZY_BATCH_EDGES` CSR edges),
    ///   fills the first batch into `out` and returns `Ok(Some(continuation_iter))` so `LIMIT k`
    ///   stays lazy via [`PathNeighborIter::fill_next_batch`].
    #[inline]
    pub fn neighbors_first_batch(
        &self,
        node_id: u64,
        label_id: LabelId,
        inverse: bool,
        out: &mut Vec<(u64, u64)>,
    ) -> Result<Option<PathNeighborIter>> {
        out.clear();
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            let range = csr.range_of(node_id);
            if range.is_empty() {
                return Ok(None);
            }
            let batch_end = (range.start + CSR_LAZY_BATCH_EDGES).min(range.end);
            let neighbors = csr.neighbors();
            match csr.edges() {
                CsrEdges::U32(es) => {
                    for i in range.start..batch_end {
                        out.push((neighbors[i] as u64, es[i] as u64));
                    }
                }
                CsrEdges::U64(es) => {
                    for i in range.start..batch_end {
                        out.push((neighbors[i] as u64, es[i]));
                    }
                }
            }
            if batch_end < range.end {
                return Ok(Some(PathNeighborIter {
                    backend: NeighborBackend::Csr {
                        csr,
                        idx: batch_end,
                        end: range.end,
                    },
                    last_node: u64::MAX,
                    exhausted: false,
                }));
            }
            return Ok(None);
        }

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

        let mut inner = tree.get_range(&Record::new(min), &Record::new(max))?;
        let mut hit_max = false;
        let has_leaf = inner
            .scan_pinned_leaf(|scanner| {
                while let Some(rec) = scanner.peek_record() {
                    out.push((decode_u48(&rec[10..16]), decode_u48(&rec[16..22])));
                    scanner.advance();
                }
                hit_max = scanner.exceeded_max();
            })?
            .is_some();

        if !has_leaf || hit_max {
            if self.use_csr && !out.is_empty() {
                self.catalog
                    .csr_cache
                    .record_scan(label_id, inverse, out.len() as u64);
            }
            return Ok(None);
        }

        // Vertex continues onto subsequent leaf page(s): return a lazy continuation cursor.
        Ok(Some(PathNeighborIter {
            backend: NeighborBackend::Bpt(Box::new(BptNeighborCursor {
                inner,
                heat_catalog: self.use_csr.then(|| self.catalog.clone()),
                label_id,
                inverse,
                scanned_edges: out.len() as u64,
                buf: Vec::new(),
                pos: 0,
                eof: false,
            })),
            last_node: u64::MAX,
            exhausted: false,
        }))
    }

    /// Opens a streaming cursor over all edges incident to `node_id` with `label_id` in the
    /// requested direction (`inverse == false`: outgoing `node -> reached`; `true`: incoming `node <- reached`).
    pub fn neighbors(
        &self,
        node_id: u64,
        label_id: LabelId,
        inverse: bool,
    ) -> Result<PathNeighborIter> {
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            let range = csr.range_of(node_id);
            let exhausted = range.is_empty();
            return Ok(PathNeighborIter {
                backend: NeighborBackend::Csr {
                    csr,
                    idx: range.start,
                    end: range.end,
                },
                last_node: u64::MAX,
                exhausted,
            });
        }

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
            backend: NeighborBackend::Bpt(Box::new(BptNeighborCursor {
                inner,
                heat_catalog: self.use_csr.then(|| self.catalog.clone()),
                label_id,
                inverse,
                scanned_edges: 0,
                buf: Vec::new(),
                pos: 0,
                eof: false,
            })),
            last_node: u64::MAX,
            exhausted: false,
        })
    }

    /// Opens a streaming cursor over distinct starting nodes that have at least one edge matching
    /// `(label_id, inverse)`.
    pub fn start_nodes(&self, label_id: LabelId, inverse: bool) -> Result<StartNodeIter> {
        if let Some(csr) = self.get_csr(label_id, inverse)? {
            let exhausted = csr.num_nodes() == 0;
            return Ok(StartNodeIter {
                backend: StartNodeBackend::Csr { csr, node_idx: 0 },
                exhausted,
            });
        }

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
            backend: StartNodeBackend::Bpt(Box::new(BptStartNodeCursor {
                inner,
                last_node: None,
                heat_catalog: self.use_csr.then(|| self.catalog.clone()),
                label_id,
                inverse,
                scanned_edges: 0,
                buf: Vec::new(),
                pos: 0,
            })),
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
            buf: Vec::new(),
            pos: 0,
            exhausted: false,
        })
    }
}
