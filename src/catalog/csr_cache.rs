use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use crate::catalog::GraphCatalog;
use crate::catalog::ids::LabelId;
use crate::error::Result;
use crate::storage::bplus_tree::Record;
use crate::storage::lock::{read_recover, write_recover};

/// Default memory budget for cached per-`(label_id, inverse)` CSR adjacency arrays (64 MiB).
pub const DEFAULT_MAX_CSR_BYTES: usize = 64 * 1024 * 1024;

/// Maximum dense node ID range eligible for CSR caching (16M nodes ≈ 64 MiB `offsets`).
const MAX_CSR_NODES: usize = 16_777_216;

/// Minimum accumulated B+Tree edges scanned before promoting a `(label_id, inverse)` pair to CSR.
const MIN_TRIGGER_EDGES: u64 = 512;

#[inline]
fn decode_u48(bytes: &[u8]) -> u64 {
    ((bytes[0] as u64) << 40)
        | ((bytes[1] as u64) << 32)
        | ((bytes[2] as u64) << 24)
        | ((bytes[3] as u64) << 16)
        | ((bytes[4] as u64) << 8)
        | (bytes[5] as u64)
}

/// Parallel edge-ID array stored separately from `neighbors` (SoA) so reachability-only and
/// endpoint-only traversals never pull edge IDs into CPU cache.
#[derive(Debug)]
pub enum CsrEdges {
    U32(Vec<u32>),
    U64(Vec<u64>),
}

impl CsrEdges {
    #[inline]
    pub fn get_u64(&self, idx: usize) -> u64 {
        match self {
            Self::U32(v) => v[idx] as u64,
            Self::U64(v) => v[idx],
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::U32(v) => v.capacity() * std::mem::size_of::<u32>(),
            Self::U64(v) => v.capacity() * std::mem::size_of::<u64>(),
        }
    }
}

/// Compact Compressed Sparse Row (CSR) adjacency array for a single `(label_id, inverse)` edge
/// index slice, built in one sequential pinned-leaf pass over `label_from_to_edge` or
/// `label_to_from_edge`.
///
/// Within each vertex `u`, `neighbors[offsets[u]..offsets[u + 1]]` is sorted in ascending order
/// (preserving the B+Tree `[Label | Start | Reached | Edge]` key order so consecutive parallel
/// edges to the same target are contiguous).
#[derive(Debug)]
pub struct CsrAdj {
    offsets: Vec<u32>,
    neighbors: Vec<u32>,
    edges: CsrEdges,
    bytes: usize,
}

impl CsrAdj {
    /// Number of node IDs covered by `offsets` (`0..num_nodes()`).
    #[inline]
    pub fn num_nodes(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// Returns the `[start..end)` range into `neighbors` and `edges` for `node_id`.
    #[inline]
    pub fn range_of(&self, node_id: u64) -> std::ops::Range<usize> {
        let u = node_id as usize;
        if u + 1 < self.offsets.len() {
            self.offsets[u] as usize..self.offsets[u + 1] as usize
        } else {
            0..0
        }
    }

    #[inline]
    pub fn offsets(&self) -> &[u32] {
        &self.offsets
    }

    #[inline]
    pub fn neighbors(&self) -> &[u32] {
        &self.neighbors
    }

    #[inline]
    pub fn edges(&self) -> &CsrEdges {
        &self.edges
    }

    #[inline]
    pub fn memory_bytes(&self) -> usize {
        self.bytes
    }

    /// Builds a CSR adjacency array for `(label_id, inverse)` in one sequential pinned-leaf scan.
    /// Returns `Ok(None)` if the graph exceeds compact CSR limits (`MAX_CSR_NODES`, `u32::MAX`
    /// node IDs/edges, or `max_bytes`), allowing callers to fall back transparently to B+Tree.
    fn build(
        catalog: &GraphCatalog,
        label_id: LabelId,
        inverse: bool,
        max_bytes: usize,
    ) -> Result<Option<Self>> {
        let edge_est = catalog.edges_with_label_count(label_id) as usize;
        let node_est = catalog.node_id_upper_bound() as usize;

        // Quick pre-flight budget check (offsets: 4B/node, neighbors: 4B/edge, edges: 4B/edge).
        if node_est > MAX_CSR_NODES {
            return Ok(None);
        }
        let est_bytes = node_est
            .saturating_mul(4)
            .saturating_add(edge_est.saturating_mul(8));
        if est_bytes > max_bytes {
            return Ok(None);
        }

        let label_b = label_id.to_4_bytes();
        let mut min = [0u8; 22];
        min[0..4].copy_from_slice(&label_b);
        let mut max = [0xFFu8; 22];
        max[0..4].copy_from_slice(&label_b);

        let tree = if !inverse {
            &catalog.label_from_to_edge
        } else {
            &catalog.label_to_from_edge
        };

        let mut iter = tree.get_range(&Record::new(min), &Record::new(max))?;

        let mut offsets: Vec<u32> = Vec::with_capacity(node_est.min(MAX_CSR_NODES) + 1);
        let mut neighbors: Vec<u32> = Vec::with_capacity(edge_est);
        let mut edges_u32: Vec<u32> = Vec::with_capacity(edge_est);
        let mut edges_u64: Option<Vec<u64>> = None;

        offsets.push(0);
        let mut cur_u: usize = 0;
        let mut has_any_edge = false;
        let mut aborted = false;

        while let Some(()) = iter.scan_pinned_leaf(|scanner| {
            while let Some(rec) = scanner.peek_record() {
                let u = decode_u48(&rec[4..10]);
                let v = decode_u48(&rec[10..16]);
                let eid = decode_u48(&rec[16..22]);
                scanner.advance();

                if u as usize >= MAX_CSR_NODES
                    || v > u32::MAX as u64
                    || neighbors.len() >= u32::MAX as usize
                {
                    aborted = true;
                    return;
                }

                let u_idx = u as usize;
                if !has_any_edge {
                    offsets.resize(u_idx + 1, 0);
                    cur_u = u_idx;
                    has_any_edge = true;
                } else if u_idx > cur_u {
                    let pos = neighbors.len() as u32;
                    offsets.resize(u_idx + 1, pos);
                    cur_u = u_idx;
                }

                neighbors.push(v as u32);
                if let Some(ref mut e64) = edges_u64 {
                    e64.push(eid);
                } else if eid <= u32::MAX as u64 {
                    edges_u32.push(eid as u32);
                } else {
                    let mut promoted =
                        Vec::with_capacity(edges_u32.capacity().max(neighbors.len()));
                    promoted.extend(edges_u32.drain(..).map(u64::from));
                    promoted.push(eid);
                    edges_u64 = Some(promoted);
                }
            }
        })? {
            if aborted {
                return Ok(None);
            }
        }

        if has_any_edge {
            offsets.push(neighbors.len() as u32);
        }

        offsets.shrink_to_fit();
        neighbors.shrink_to_fit();
        let edges = match edges_u64 {
            Some(mut e64) => {
                e64.shrink_to_fit();
                CsrEdges::U64(e64)
            }
            None => {
                edges_u32.shrink_to_fit();
                CsrEdges::U32(edges_u32)
            }
        };

        let bytes = offsets.capacity() * std::mem::size_of::<u32>()
            + neighbors.capacity() * std::mem::size_of::<u32>()
            + edges.heap_bytes();
        if bytes > max_bytes {
            return Ok(None);
        }

        Ok(Some(Self {
            offsets,
            neighbors,
            edges,
            bytes,
        }))
    }
}

#[derive(Debug)]
struct CsrEntry {
    csr: Arc<CsrAdj>,
    last_used: u64,
}

#[derive(Debug)]
struct CsrCacheInner {
    epoch: u64,
    entries: HashMap<(u32, bool), CsrEntry>,
    heat: HashMap<(u32, bool), u64>,
    skipped: HashSet<(u32, bool)>,
    total_bytes: usize,
    max_bytes: usize,
    access_clock: u64,
}

impl CsrCacheInner {
    fn new(max_bytes: usize) -> Self {
        Self {
            epoch: 1,
            entries: HashMap::new(),
            heat: HashMap::new(),
            skipped: HashSet::new(),
            total_bytes: 0,
            max_bytes,
            access_clock: 0,
        }
    }

    fn reset_for_epoch(&mut self, new_epoch: u64) {
        if self.epoch != new_epoch {
            self.entries.clear();
            self.heat.clear();
            self.skipped.clear();
            self.total_bytes = 0;
            self.epoch = new_epoch;
        }
    }
}

/// Epoch-invalidated, memory-bounded in-memory CSR cache stored on [`GraphCatalog`].
///
/// - Any edge insertion, deletion, or transaction rollback bumps `epoch` atomically (`Release`),
///   instantly invalidating all cached CSR slices without blocking writers.
/// - Individual `(label_id, inverse)` slices are promoted lazily only after B+Tree scans on that
///   slice cross a work threshold (`trigger_edges`), preventing cold one-shot point queries from
///   paying full-label CSR build cost.
#[derive(Debug)]
pub struct CsrCache {
    epoch: AtomicU64,
    inner: RwLock<CsrCacheInner>,
}

impl Default for CsrCache {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CSR_BYTES)
    }
}

impl CsrCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            epoch: AtomicU64::new(1),
            inner: RwLock::new(CsrCacheInner::new(max_bytes)),
        }
    }

    /// Current edge mutation epoch (`Acquire`).
    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Invalidates all cached CSR slices in O(1) via an atomic epoch bump.
    /// Called on `insert_edge` and `delete_edge`.
    #[inline]
    pub fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::Release);
    }

    /// Invalidates all cached CSR slices AND immediately releases cached memory.
    /// Called on transaction rollback (`reload_in_memory_state`).
    pub fn invalidate_and_clear(&self) {
        let new_epoch = self.epoch.fetch_add(1, Ordering::Release) + 1;
        let mut guard = write_recover(&self.inner);
        guard.reset_for_epoch(new_epoch);
    }

    /// Total heap bytes currently held by valid cached CSR slices.
    pub fn memory_bytes(&self) -> usize {
        let cur_epoch = self.epoch();
        let guard = read_recover(&self.inner);
        if guard.epoch == cur_epoch {
            guard.total_bytes
        } else {
            0
        }
    }

    /// Number of valid cached `(label_id, inverse)` CSR slices.
    pub fn cached_count(&self) -> usize {
        let cur_epoch = self.epoch();
        let guard = read_recover(&self.inner);
        if guard.epoch == cur_epoch {
            guard.entries.len()
        } else {
            0
        }
    }

    #[inline]
    fn trigger_edges(catalog: &GraphCatalog, label_id: LabelId) -> u64 {
        let edge_count = catalog.edges_with_label_count(label_id);
        // Scale proportionally to label size (~1/3 of label edges) so:
        // - Cold one-shot point/check queries never pay full-label CSR build cost.
        // - Write-heavy interleaved workloads (1 small/partial scan between writes) never thrash.
        // - Full Enum traversals and multi-probe joins promote mid-flight and stay warm.
        (edge_count / 3).max(MIN_TRIGGER_EDGES)
    }

    /// Records that a B+Tree cursor scanned `edges` records for `(label_id, inverse)` at `epoch`.
    pub fn record_scan(&self, label_id: LabelId, inverse: bool, edges: u64) {
        if edges == 0 {
            return;
        }
        let cur_epoch = self.epoch();
        let mut guard = write_recover(&self.inner);
        guard.reset_for_epoch(cur_epoch);
        let key = (label_id.id, inverse);
        if guard.entries.contains_key(&key) || guard.skipped.contains(&key) {
            return;
        }
        let count = guard.heat.entry(key).or_insert(0);
        *count = count.saturating_add(edges);
    }

    /// Looks up a cached CSR for `(label_id, inverse)` at the current epoch, or builds and caches
    /// it on demand if its accumulated B+Tree scan heat has crossed the promotion threshold.
    ///
    /// Returns `(cur_epoch, Option<Arc<CsrAdj>>)`.
    pub fn get_or_maybe_build(
        &self,
        catalog: &GraphCatalog,
        label_id: LabelId,
        inverse: bool,
    ) -> Result<(u64, Option<Arc<CsrAdj>>)> {
        let cur_epoch = self.epoch();
        let key = (label_id.id, inverse);

        let (should_build, max_bytes) = {
            let guard = read_recover(&self.inner);
            if guard.epoch == cur_epoch {
                if let Some(entry) = guard.entries.get(&key) {
                    return Ok((cur_epoch, Some(Arc::clone(&entry.csr))));
                }
                if guard.skipped.contains(&key) {
                    return Ok((cur_epoch, None));
                }
                let heat = guard.heat.get(&key).copied().unwrap_or(0);
                let trigger = Self::trigger_edges(catalog, label_id);
                (heat >= trigger && guard.max_bytes > 0, guard.max_bytes)
            } else {
                (false, guard.max_bytes)
            }
        };

        if !should_build {
            return Ok((cur_epoch, None));
        }

        // Build outside the cache lock so concurrent readers are never stalled.
        let Some(built) = CsrAdj::build(catalog, label_id, inverse, max_bytes)? else {
            // Exceeds limits/budget: suppress repeated build attempts for this epoch.
            let mut guard = write_recover(&self.inner);
            if guard.epoch == cur_epoch {
                guard.heat.remove(&key);
                guard.skipped.insert(key);
            }
            return Ok((cur_epoch, None));
        };

        // Re-check epoch before publishing so concurrent mutations can never publish stale data.
        let epoch_after = self.epoch();
        if epoch_after != cur_epoch {
            return Ok((epoch_after, None));
        }

        let csr = Arc::new(built);
        let csr_bytes = csr.bytes;

        let mut guard = write_recover(&self.inner);
        guard.reset_for_epoch(cur_epoch);
        if let Some(existing) = guard.entries.get(&key) {
            return Ok((cur_epoch, Some(Arc::clone(&existing.csr))));
        }

        // Evict least-recently-used entries until the new CSR fits in budget.
        while guard.total_bytes.saturating_add(csr_bytes) > guard.max_bytes {
            let Some(&victim_key) = guard
                .entries
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k)
            else {
                break;
            };
            if let Some(evicted) = guard.entries.remove(&victim_key) {
                guard.total_bytes = guard.total_bytes.saturating_sub(evicted.csr.bytes);
            }
        }

        if guard.total_bytes.saturating_add(csr_bytes) <= guard.max_bytes {
            guard.access_clock = guard.access_clock.wrapping_add(1);
            let tick = guard.access_clock;
            guard.total_bytes += csr_bytes;
            guard.entries.insert(
                key,
                CsrEntry {
                    csr: Arc::clone(&csr),
                    last_used: tick,
                },
            );
            guard.heat.remove(&key);
        }

        Ok((cur_epoch, Some(csr)))
    }
}
