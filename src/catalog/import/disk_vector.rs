use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;

use super::spill::{SpillDir, SpillFile};
use crate::error::Result;
use crate::platform::time::Instant;
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{
    BulkLoadResult, StatsProcessor, bulk_load, bulk_load_fallible,
};
use crate::storage::vfs::Vfs;

/// Maximum number of sorted runs merged in a single pass.
const MAX_MERGE_WAYS: usize = 64;
/// Upper bound on records buffered per stream/run during merging and B+Tree streaming.
const MAX_IO_BUFFER_TUPLES: usize = 16_384;

/// A contiguous sorted run stored inside a temporary runs file.
#[derive(Clone, Copy)]
struct RunSpan {
    byte_offset: u64,
    tuple_count: u64,
}

/// Chunked reader for a single sorted run inside a shared runs file.
struct RunCursor<const N: usize> {
    next_byte_offset: u64,
    remaining_tuples: u64,
    buf: Vec<[u8; N]>,
    pos: usize,
}

impl<const N: usize> RunCursor<N> {
    fn new(span: RunSpan, buf_cap: usize) -> Self {
        let initial_cap = (span.tuple_count.min(buf_cap as u64)) as usize;
        Self {
            next_byte_offset: span.byte_offset,
            remaining_tuples: span.tuple_count,
            buf: Vec::with_capacity(initial_cap),
            pos: 0,
        }
    }

    fn next_record(&mut self, file: &mut SpillFile, buf_cap: usize) -> Result<Option<[u8; N]>> {
        if self.pos < self.buf.len() {
            let rec = self.buf[self.pos];
            self.pos += 1;
            return Ok(Some(rec));
        }
        if self.remaining_tuples == 0 {
            return Ok(None);
        }

        let to_read = (self.remaining_tuples.min(buf_cap as u64)) as usize;
        self.buf.resize(to_read, [0u8; N]);
        file.seek(SeekFrom::Start(self.next_byte_offset))?;
        file.read_exact(self.buf.as_flattened_mut())?;

        self.next_byte_offset += (to_read as u64) * (N as u64);
        self.remaining_tuples -= to_read as u64;
        self.pos = 1;
        Ok(Some(self.buf[0]))
    }
}

/// Buffered streaming iterator over `Record<N>` entries stored sequentially in a file.
struct DiskRecordIter<'a, const N: usize> {
    file: &'a mut SpillFile,
    remaining_tuples: u64,
    buf_cap: usize,
    buf: Vec<[u8; N]>,
    pos: usize,
}

impl<'a, const N: usize> DiskRecordIter<'a, N> {
    fn new(file: &'a mut SpillFile, total_tuples: u64, buf_cap: usize) -> Self {
        let buf_cap = buf_cap.max(1);
        let initial_cap = (total_tuples.min(buf_cap as u64)) as usize;
        Self {
            file,
            remaining_tuples: total_tuples,
            buf_cap,
            buf: Vec::with_capacity(initial_cap),
            pos: 0,
        }
    }
}

impl<const N: usize> Iterator for DiskRecordIter<'_, N> {
    type Item = Result<Record<N>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos < self.buf.len() {
            let rec = self.buf[self.pos];
            self.pos += 1;
            return Some(Ok(Record::new(rec)));
        }
        if self.remaining_tuples == 0 {
            return None;
        }

        let to_read = (self.remaining_tuples.min(self.buf_cap as u64)) as usize;
        self.buf.resize(to_read, [0u8; N]);
        if let Err(e) = self.file.read_exact(self.buf.as_flattened_mut()) {
            self.remaining_tuples = 0;
            self.buf.clear();
            self.pos = 0;
            return Some(Err(e.into()));
        }
        self.remaining_tuples -= to_read as u64;
        self.pos = 1;
        Some(Ok(Record::new(self.buf[0])))
    }
}

/// Computes contiguous `(dst_off, src_off, len)` copy spans for a byte-level permutation.
fn compute_perm_spans<const N: usize>(map_idx: &[usize; N]) -> ([(usize, usize, usize); N], usize) {
    let mut spans = [(0usize, 0usize, 0usize); N];
    let mut count = 0usize;
    let mut i = 0usize;
    while i < N {
        let dst_start = i;
        let src_start = map_idx[i];
        let mut len = 1usize;
        while i + len < N && map_idx[i + len] == src_start + len {
            len += 1;
        }
        spans[count] = (dst_start, src_start, len);
        count += 1;
        i += len;
    }
    (spans, count)
}

#[inline]
fn apply_perm_spans<const N: usize>(
    src: &[u8; N],
    dst: &mut [u8; N],
    spans: &[(usize, usize, usize)],
) {
    for &(d, s, len) in spans {
        dst[d..d + len].copy_from_slice(&src[s..s + len]);
    }
}

/// Applies a byte-level column permutation to each record in `records` in place.
fn permute_slice<const N: usize>(records: &mut [[u8; N]], map_idx: &[usize; N]) {
    let (spans_buf, span_count) = compute_perm_spans(map_idx);
    let spans = &spans_buf[..span_count];
    for rec in records {
        let temp = *rec;
        apply_perm_spans(&temp, rec, spans);
    }
}

/// Sorts a small bucket by its first `key_len` bytes.
///
/// For a full-width key equal keys are identical records, so an unstable sort is fine; for a
/// prefix key the sort must be stable to preserve input order among equal prefixes.
#[inline]
fn sort_small<const N: usize>(a: &mut [[u8; N]], key_len: usize) {
    if key_len >= N {
        a.sort_unstable();
    } else {
        a.sort_by(|x, y| x[..key_len].cmp(&y[..key_len]));
    }
}

/// Single-threaded MSD radix sort on fixed-width `[u8; N]` records, placing the sorted result in `a`.
///
/// Records are ordered by their first `key_len` bytes. Every scatter pass is stable, so with
/// `key_len < N` records with equal keys keep their input order.
fn msd_radix_sort_into_a<const N: usize>(
    a: &mut [[u8; N]],
    b: &mut [[u8; N]],
    depth: usize,
    data_in_a: bool,
    key_len: usize,
) {
    let len = a.len();
    if len <= 256 || depth >= key_len {
        if !data_in_a {
            a.copy_from_slice(b);
        }
        if len > 1 && depth < key_len {
            sort_small(a, key_len);
        }
        return;
    }

    let mut d = depth;
    let mut counts = [0usize; 256];
    loop {
        if d >= key_len {
            if !data_in_a {
                a.copy_from_slice(b);
            }
            return;
        }
        counts.fill(0);
        let src: &[[u8; N]] = if data_in_a { a } else { b };
        for rec in src {
            counts[rec[d] as usize] += 1;
        }
        if counts[src[0][d] as usize] == len {
            d += 1;
            continue;
        }
        break;
    }

    let mut offsets = [0usize; 256];
    let mut sum = 0usize;
    for i in 0..256 {
        offsets[i] = sum;
        sum += counts[i];
    }
    let mut cursors = offsets;

    if data_in_a {
        for rec in a.iter() {
            let bucket = rec[d] as usize;
            b[cursors[bucket]] = *rec;
            cursors[bucket] += 1;
        }
    } else {
        for rec in b.iter() {
            let bucket = rec[d] as usize;
            a[cursors[bucket]] = *rec;
            cursors[bucket] += 1;
        }
    }

    let next_in_a = !data_in_a;
    for i in 0..256 {
        let cnt = counts[i];
        if cnt == 0 {
            continue;
        }
        let start = offsets[i];
        let end = start + cnt;
        msd_radix_sort_into_a(
            &mut a[start..end],
            &mut b[start..end],
            d + 1,
            next_in_a,
            key_len,
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum ScatterOutcome {
    Constant,
    Split(Box<[usize; 256]>),
}

/// Safe parallel 256-bucket scatter (optionally fused with column permutation) from `src` to `dst`.
#[cfg(not(target_arch = "wasm32"))]
fn parallel_scatter<const N: usize>(
    src: &[[u8; N]],
    dst: &mut [[u8; N]],
    key_src_byte: usize,
    perm_spans: Option<&[(usize, usize, usize)]>,
    num_threads: usize,
) -> ScatterOutcome {
    let len = src.len();
    let chunk_size = len.div_ceil(num_threads).max(1);
    let num_chunks = len.div_ceil(chunk_size);

    let mut hists = vec![[0usize; 256]; num_chunks];
    std::thread::scope(|s| {
        for (chunk, hist) in src.chunks(chunk_size).zip(hists.iter_mut()) {
            s.spawn(move || {
                for rec in chunk {
                    hist[rec[key_src_byte] as usize] += 1;
                }
            });
        }
    });

    let mut totals = [0usize; 256];
    for hist in &hists {
        for b in 0..256 {
            totals[b] += hist[b];
        }
    }
    if totals[src[0][key_src_byte] as usize] == len {
        return ScatterOutcome::Constant;
    }

    // Partition `dst` into disjoint per-thread, per-bucket slices without unsafe code.
    let mut thread_buckets: Vec<Vec<&mut [[u8; N]]>> =
        (0..num_chunks).map(|_| Vec::with_capacity(256)).collect();
    let mut rest = dst;
    for b in 0..256 {
        for (t, hist) in hists.iter().enumerate() {
            let count = hist[b];
            let (slice, tail) = rest.split_at_mut(count);
            rest = tail;
            thread_buckets[t].push(slice);
        }
    }

    std::thread::scope(|s| {
        for (chunk, mut buckets) in src.chunks(chunk_size).zip(thread_buckets) {
            s.spawn(move || {
                let mut cursors = [0usize; 256];
                if let Some(spans) = perm_spans {
                    for rec in chunk {
                        let b = rec[key_src_byte] as usize;
                        let pos = cursors[b];
                        cursors[b] = pos + 1;
                        apply_perm_spans(rec, &mut buckets[b][pos], spans);
                    }
                } else {
                    for rec in chunk {
                        let b = rec[key_src_byte] as usize;
                        let pos = cursors[b];
                        cursors[b] = pos + 1;
                        buckets[b][pos] = *rec;
                    }
                }
            });
        }
    });

    ScatterOutcome::Split(Box::new(totals))
}

/// Multi-threaded fused column permutation + MSD radix sort on `[u8; N]` records, ordered by
/// the first `key_len` bytes of the permuted record (stable when `key_len < N`).
#[cfg(target_arch = "wasm32")]
fn parallel_permute_and_sort<const N: usize>(
    records: &mut [[u8; N]],
    map_idx: &[usize; N],
    needs_reorder: bool,
    key_len: usize,
) {
    let len = records.len();
    if len <= 1 {
        if len == 1 && needs_reorder {
            permute_slice(records, map_idx);
        }
        return;
    }
    if needs_reorder {
        permute_slice(records, map_idx);
    }
    if len <= 256 {
        sort_small(records, key_len);
    } else {
        let mut aux = vec![[0u8; N]; len];
        msd_radix_sort_into_a(records, &mut aux, 0, true, key_len);
    }
}

/// Multi-threaded fused column permutation + MSD radix sort on `[u8; N]` records, ordered by
/// the first `key_len` bytes of the permuted record (stable when `key_len < N`).
#[cfg(not(target_arch = "wasm32"))]
fn parallel_permute_and_sort<const N: usize>(
    records: &mut [[u8; N]],
    map_idx: &[usize; N],
    needs_reorder: bool,
    key_len: usize,
) {
    let len = records.len();
    if len <= 1 {
        if len == 1 && needs_reorder {
            permute_slice(records, map_idx);
        }
        return;
    }

    let num_threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 16);

    if len < 65_536 || num_threads == 1 {
        if needs_reorder {
            permute_slice(records, map_idx);
        }
        if len <= 256 {
            sort_small(records, key_len);
        } else {
            let mut aux = vec![[0u8; N]; len];
            msd_radix_sort_into_a(records, &mut aux, 0, true, key_len);
        }
        return;
    }

    let (spans_buf, span_count) = compute_perm_spans(map_idx);
    let perm_spans = if needs_reorder {
        Some(&spans_buf[..span_count])
    } else {
        None
    };

    let mut aux = vec![[0u8; N]; len];

    // Top-level parallel fused permute + scatter on the first non-constant byte.
    let mut top_depth = 0usize;
    let top_totals = loop {
        if top_depth >= key_len {
            // All records are identical; apply permutation in parallel if needed and return.
            if let Some(spans) = perm_spans {
                let chunk_size = len.div_ceil(num_threads).max(1);
                std::thread::scope(|s| {
                    for chunk in records.chunks_mut(chunk_size) {
                        s.spawn(move || {
                            for rec in chunk {
                                let temp = *rec;
                                apply_perm_spans(&temp, rec, spans);
                            }
                        });
                    }
                });
            }
            return;
        }
        let key_src_byte = if needs_reorder {
            map_idx[top_depth]
        } else {
            top_depth
        };
        match parallel_scatter(records, &mut aux, key_src_byte, perm_spans, num_threads) {
            ScatterOutcome::Constant => top_depth += 1,
            ScatterOutcome::Split(totals) => break totals,
        }
    };

    // Collect initial bucket work items (start, end, next_depth, data_in_aux).
    let mut work_ranges: Vec<(usize, usize, usize, bool)> = Vec::with_capacity(256);
    let mut off = 0usize;
    for &cnt in top_totals.iter() {
        if cnt > 0 {
            work_ranges.push((off, off + cnt, top_depth + 1, true));
            off += cnt;
        }
    }

    // Recursively split oversized buckets in parallel so no single worker bottlenecks on skewed keys.
    let split_threshold = (len / (num_threads * 4)).max(32_768);
    let mut idx = 0usize;
    while idx < work_ranges.len() {
        let (start, end, mut depth, in_aux) = work_ranges[idx];
        if end - start <= split_threshold || depth >= key_len {
            idx += 1;
            continue;
        }

        let mut split_totals = None;
        while depth < key_len {
            let outcome = if in_aux {
                parallel_scatter(
                    &aux[start..end],
                    &mut records[start..end],
                    depth,
                    None,
                    num_threads,
                )
            } else {
                parallel_scatter(
                    &records[start..end],
                    &mut aux[start..end],
                    depth,
                    None,
                    num_threads,
                )
            };
            match outcome {
                ScatterOutcome::Constant => depth += 1,
                ScatterOutcome::Split(totals) => {
                    split_totals = Some((depth, totals));
                    break;
                }
            }
        }

        if let Some((used_depth, totals)) = split_totals {
            work_ranges.swap_remove(idx);
            let mut sub_off = start;
            for &cnt in totals.iter() {
                if cnt > 0 {
                    work_ranges.push((sub_off, sub_off + cnt, used_depth + 1, !in_aux));
                    sub_off += cnt;
                }
            }
        } else {
            work_ranges[idx].2 = key_len;
            idx += 1;
        }
    }

    // Split `records` and `aux` into disjoint mutable slice pairs by ascending start offset.
    work_ranges.sort_unstable_by_key(|&(start, _, _, _)| start);
    struct BucketTask<'a, const M: usize> {
        a: &'a mut [[u8; M]],
        b: &'a mut [[u8; M]],
        depth: usize,
        in_aux: bool,
    }
    let mut tasks: Vec<BucketTask<'_, N>> = Vec::with_capacity(work_ranges.len());
    let mut rem_a = records;
    let mut rem_b = aux.as_mut_slice();
    for (start, end, depth, in_aux) in work_ranges {
        let cnt = end - start;
        let (sa, ta) = rem_a.split_at_mut(cnt);
        let (sb, tb) = rem_b.split_at_mut(cnt);
        rem_a = ta;
        rem_b = tb;
        tasks.push(BucketTask {
            a: sa,
            b: sb,
            depth,
            in_aux,
        });
    }

    // Schedule largest buckets first (LPT) so worker threads finish evenly.
    tasks.sort_unstable_by_key(|t| t.a.len());
    let queue = Mutex::new(tasks);

    std::thread::scope(|s| {
        for _ in 0..num_threads {
            let q = &queue;
            s.spawn(move || {
                loop {
                    let task = {
                        let mut guard = q.lock().unwrap();
                        guard.pop()
                    };
                    let Some(task) = task else {
                        break;
                    };
                    msd_radix_sort_into_a(task.a, task.b, task.depth, !task.in_aux, key_len);
                }
            });
        }
    });
}

/// How sorted records are deduplicated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DedupMode {
    /// Remove byte-identical records.
    Full,
    /// Keep every record (caller guarantees uniqueness).
    Skip,
    /// Records are ordered (stably) by their first `k` bytes only; among records sharing that
    /// prefix, keep only the one appended last.
    KeepLastByPrefix(usize),
}

impl DedupMode {
    fn key_len<const N: usize>(self) -> usize {
        match self {
            DedupMode::KeepLastByPrefix(k) => k,
            DedupMode::Full | DedupMode::Skip => N,
        }
    }
}

/// In-place keep-last dedup of records stably sorted by their first `key_len` bytes.
/// Every discarded record is passed to `on_discard`.
fn keep_last_by_prefix<const N: usize>(
    records: &mut Vec<[u8; N]>,
    key_len: usize,
    on_discard: &mut dyn FnMut(&[u8; N]),
) {
    let len = records.len();
    let mut write = 0usize;
    for i in 0..len {
        if i + 1 < len && records[i][..key_len] == records[i + 1][..key_len] {
            on_discard(&records[i]);
            continue;
        }
        records[write] = records[i];
        write += 1;
    }
    records.truncate(write);
}

/// Merge-heap entry ordered by `(rec[..key_len], run_idx)`. Runs are numbered in input order,
/// so among equal keys the entry from the earliest input pops first.
struct MergeEntry<const N: usize> {
    rec: [u8; N],
    run_idx: usize,
    key_len: usize,
}

impl<const N: usize> MergeEntry<N> {
    fn key(&self) -> (&[u8], usize) {
        (&self.rec[..self.key_len], self.run_idx)
    }
}

impl<const N: usize> PartialEq for MergeEntry<N> {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl<const N: usize> Eq for MergeEntry<N> {}

impl<const N: usize> PartialOrd for MergeEntry<N> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<const N: usize> Ord for MergeEntry<N> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

/// Merges a batch of sorted, locally deduplicated runs from `runs_file` into `out_file`,
/// deduplicating across runs according to `mode` (`Skip` is treated as `Full`).
fn merge_batch<const N: usize>(
    runs_file: &mut SpillFile,
    batch: &[RunSpan],
    out_file: &mut SpillFile,
    per_buf_tuples: usize,
    mode: DedupMode,
    on_discard: &mut dyn FnMut(&[u8; N]),
) -> Result<RunSpan> {
    let out_offset = out_file.stream_position()?;

    // Fast path for a single leftover run: stream-copy without heap overhead.
    if batch.len() == 1 {
        let span = batch[0];
        let mut remaining = span.tuple_count;
        let buf_cap = per_buf_tuples.max(1);
        let mut buf = Vec::with_capacity((remaining.min(buf_cap as u64)) as usize);
        runs_file.seek(SeekFrom::Start(span.byte_offset))?;

        while remaining > 0 {
            let to_read = (remaining.min(buf_cap as u64)) as usize;
            buf.resize(to_read, [0u8; N]);
            runs_file.read_exact(buf.as_flattened_mut())?;
            out_file.write_all(buf.as_flattened())?;
            remaining -= to_read as u64;
        }

        return Ok(RunSpan {
            byte_offset: out_offset,
            tuple_count: span.tuple_count,
        });
    }

    let per_buf_tuples = per_buf_tuples.max(1);
    let mut cursors: Vec<RunCursor<N>> = batch
        .iter()
        .map(|&span| RunCursor::new(span, per_buf_tuples))
        .collect();

    let key_len = mode.key_len::<N>();
    let mut heap: BinaryHeap<Reverse<MergeEntry<N>>> = BinaryHeap::with_capacity(batch.len());
    for (run_idx, cursor) in cursors.iter_mut().enumerate() {
        if let Some(rec) = cursor.next_record(runs_file, per_buf_tuples)? {
            heap.push(Reverse(MergeEntry {
                rec,
                run_idx,
                key_len,
            }));
        }
    }

    let mut out_buf: Vec<[u8; N]> = Vec::with_capacity(per_buf_tuples);
    let mut emitted_tuples: u64 = 0;
    let mut emit = |rec: [u8; N], out_buf: &mut Vec<[u8; N]>| -> Result<()> {
        out_buf.push(rec);
        emitted_tuples += 1;
        if out_buf.len() >= per_buf_tuples {
            out_file.write_all(out_buf.as_flattened())?;
            out_buf.clear();
        }
        Ok(())
    };

    // Full: last record emitted. KeepLastByPrefix: latest record of the current key group, not
    // yet emitted because a later run may still hold a newer record with the same key.
    let mut held: Option<[u8; N]> = None;

    while let Some(Reverse(MergeEntry { rec, run_idx, .. })) = heap.pop() {
        match mode {
            DedupMode::KeepLastByPrefix(k) => {
                if let Some(prev) = held {
                    if prev[..k] == rec[..k] {
                        on_discard(&prev);
                    } else {
                        emit(prev, &mut out_buf)?;
                    }
                }
                held = Some(rec);
            }
            DedupMode::Full | DedupMode::Skip => {
                if held != Some(rec) {
                    emit(rec, &mut out_buf)?;
                    held = Some(rec);
                }
            }
        }
        if let Some(next_rec) = cursors[run_idx].next_record(runs_file, per_buf_tuples)? {
            heap.push(Reverse(MergeEntry {
                rec: next_rec,
                run_idx,
                key_len,
            }));
        }
    }
    if let (DedupMode::KeepLastByPrefix(_), Some(prev)) = (mode, held) {
        emit(prev, &mut out_buf)?;
    }

    if !out_buf.is_empty() {
        out_file.write_all(out_buf.as_flattened())?;
        out_buf.clear();
    }

    Ok(RunSpan {
        byte_offset: out_offset,
        tuple_count: emitted_tuples,
    })
}

/// Manages an intermediate stream of N-byte records.
/// Records can be permuted, externally sorted, deduplicated, and streamed into B+Trees.
pub struct DiskVector<const N: usize> {
    records: Vec<[u8; N]>,
    /// Where to spill; `None` keeps everything in memory.
    spill: Option<SpillDir>,
    /// Holds the records once they were spilled. `None` while they are all in `records`.
    tmp_file: Option<SpillFile>,
    current_permutation: [usize; N],
    total_tuples: u64,
    mem_limit_tuples: usize,
}

impl<const N: usize> DiskVector<N> {
    /// Creates an in-memory DiskVector with no spillover limit.
    pub fn new_in_memory() -> Self {
        let mut perm = [0usize; N];
        for (i, p) in perm.iter_mut().enumerate() {
            *p = i;
        }
        Self {
            records: Vec::new(),
            spill: None,
            tmp_file: None,
            current_permutation: perm,
            total_tuples: 0,
            mem_limit_tuples: usize::MAX,
        }
    }

    /// Creates a disk-backed DiskVector that buffers in memory up to `mem_limit_tuples`
    /// before spilling to temporary files in `temp_dir`, and uses bounded-memory
    /// external merge sort during `reorder_and_sort` / `create_bpt`.
    #[cfg(feature = "bulk-import")]
    pub fn new_with_temp_dir<P: AsRef<Path>>(temp_dir: P, mem_limit_tuples: usize) -> Result<Self> {
        let mem_limit_tuples = mem_limit_tuples.max(1);
        let tmp_dir = temp_dir.as_ref().to_path_buf();
        let spill = SpillDir::Os(tmp_dir);
        let file = spill.create()?;

        let mut perm = [0usize; N];
        for (i, p) in perm.iter_mut().enumerate() {
            *p = i;
        }

        Ok(Self {
            records: Vec::with_capacity(mem_limit_tuples.min(100_000)),
            spill: Some(spill),
            tmp_file: Some(file),
            current_permutation: perm,
            total_tuples: 0,
            mem_limit_tuples,
        })
    }

    /// Returns `Unsupported` when built without the `bulk-import` (`tempfile`) spillover feature.
    #[cfg(not(feature = "bulk-import"))]
    pub fn new_with_temp_dir<P: AsRef<Path>>(
        _temp_dir: P,
        _mem_limit_tuples: usize,
    ) -> Result<Self> {
        Err(crate::error::DatabaseError::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Temporary-file sort spillover requires the `bulk-import` feature; omit `temp_dir` for in-memory bulk import",
        )))
    }

    /// Like [`Self::new_with_temp_dir`], with the temporary files in `dir` of `vfs`. They are only
    /// created once there are more than `mem_limit_tuples` records: fewer are sorted in memory.
    pub fn new_with_vfs_dir(vfs: Vfs, dir: &Path, mem_limit_tuples: usize) -> Self {
        Self {
            spill: Some(SpillDir::Vfs {
                vfs,
                dir: dir.to_path_buf(),
            }),
            mem_limit_tuples: mem_limit_tuples.max(1),
            ..Self::new_in_memory()
        }
    }

    pub fn len(&self) -> u64 {
        self.total_tuples
    }

    pub fn is_empty(&self) -> bool {
        self.total_tuples == 0
    }

    /// Appends a record to the vector.
    pub fn push(&mut self, record: Record<N>) -> Result<()> {
        self.records.push(record.0);
        self.total_tuples += 1;

        if self.spill.is_some() && self.records.len() >= self.mem_limit_tuples {
            self.flush_records_to_file()?;
        }
        Ok(())
    }

    fn flush_records_to_file(&mut self) -> Result<()> {
        let Some(spill) = &self.spill else {
            return Ok(());
        };
        let file = match &mut self.tmp_file {
            Some(file) => file,
            none => none.insert(spill.create()?),
        };
        file.seek(SeekFrom::End(0))?;
        file.write_all(self.records.as_flattened())?;
        self.records.clear();
        Ok(())
    }

    /// Finalizes appends, ensuring all in-memory records are synced if disk-backed.
    pub fn finish_appends(&mut self) -> Result<()> {
        if self.tmp_file.is_some() {
            if !self.records.is_empty() {
                self.flush_records_to_file()?;
            }
            if let Some(file) = &mut self.tmp_file {
                file.flush()?;
            }
        }
        Ok(())
    }

    /// Applies a column permutation, sorts records, and deduplicates identical records.
    /// For disk-backed vectors, performs an external merge sort bounded by `mem_limit_tuples`.
    pub fn reorder_and_sort(&mut self, new_permutation: &[usize; N]) -> Result<()> {
        self.reorder_and_sort_mode(new_permutation, DedupMode::Full, &mut |_| {})
    }

    fn reorder_and_sort_mode(
        &mut self,
        new_permutation: &[usize; N],
        mode: DedupMode,
        on_discard: &mut dyn FnMut(&[u8; N]),
    ) -> Result<()> {
        // Build mapping: map_idx[i] = where the byte that belongs at position i is currently located
        let mut map_idx = [0usize; N];
        for i in 0..N {
            let target_orig = new_permutation[i];
            if let Some(j) = self
                .current_permutation
                .iter()
                .position(|&col| col == target_orig)
            {
                map_idx[i] = j;
            } else {
                panic!(
                    "Incomplete or invalid permutation: missing column {}",
                    target_orig
                );
            }
        }

        let needs_reorder = self.current_permutation != *new_permutation;

        if self.tmp_file.is_some() {
            self.reorder_and_sort_disk(&map_idx, needs_reorder, mode, on_discard)?;
        } else {
            // Pure in-memory vector: fused parallel permute + MSD radix sort
            parallel_permute_and_sort(
                &mut self.records,
                &map_idx,
                needs_reorder,
                mode.key_len::<N>(),
            );
            match mode {
                DedupMode::Full => self.records.dedup(),
                DedupMode::Skip => {}
                DedupMode::KeepLastByPrefix(k) => {
                    keep_last_by_prefix(&mut self.records, k, on_discard)
                }
            }
            self.total_tuples = self.records.len() as u64;
        }

        self.current_permutation = *new_permutation;
        Ok(())
    }

    fn reorder_and_sort_disk(
        &mut self,
        map_idx: &[usize; N],
        needs_reorder: bool,
        mode: DedupMode,
        on_discard: &mut dyn FnMut(&[u8; N]),
    ) -> Result<()> {
        if !self.records.is_empty() {
            self.flush_records_to_file()?;
        }
        // Release any push buffer allocation so sort memory stays bounded by mem_limit_tuples.
        self.records = Vec::new();

        if self.total_tuples == 0 {
            if let Some(file) = &mut self.tmp_file {
                file.set_len(0)?;
                file.seek(SeekFrom::Start(0))?;
            }
            return Ok(());
        }

        let spill = self
            .spill
            .as_ref()
            .expect("disk-backed DiskVector must have a spill directory");
        let mut source_file = self
            .tmp_file
            .take()
            .expect("disk-backed DiskVector must have tmp_file");

        // Phase 1: Split input into sorted, locally deduplicated runs of at most mem_limit_tuples.
        let mut runs_file = spill.create()?;
        let mut runs: Vec<RunSpan> = Vec::new();

        source_file.seek(SeekFrom::Start(0))?;
        let mut remaining = self.total_tuples;
        let initial_chunk_cap = (remaining.min(self.mem_limit_tuples as u64)) as usize;
        let mut chunk: Vec<[u8; N]> = Vec::with_capacity(initial_chunk_cap);
        let mut run_offset: u64 = 0;

        while remaining > 0 {
            let to_read = (remaining.min(self.mem_limit_tuples as u64)) as usize;
            chunk.resize(to_read, [0u8; N]);
            source_file.read_exact(chunk.as_flattened_mut())?;
            remaining -= to_read as u64;

            parallel_permute_and_sort(&mut chunk, map_idx, needs_reorder, mode.key_len::<N>());
            match mode {
                DedupMode::KeepLastByPrefix(k) => keep_last_by_prefix(&mut chunk, k, on_discard),
                DedupMode::Full | DedupMode::Skip => chunk.dedup(),
            }

            runs_file.write_all(chunk.as_flattened())?;
            let run_len = chunk.len() as u64;
            runs.push(RunSpan {
                byte_offset: run_offset,
                tuple_count: run_len,
            });
            run_offset += run_len * (N as u64);
        }

        // Drop source file and sort chunk early to keep peak disk usage at 2x and free RAM.
        drop(source_file);
        drop(chunk);

        // Phase 2: Multi-pass k-way merge until a single globally sorted, deduplicated run remains.
        let max_ways = self.mem_limit_tuples.clamp(2, MAX_MERGE_WAYS);

        while runs.len() > 1 {
            let mut next_runs_file = spill.create()?;
            let mut next_runs = Vec::with_capacity(runs.len().div_ceil(max_ways));

            for batch in runs.chunks(max_ways) {
                let per_buf_tuples =
                    (self.mem_limit_tuples / (batch.len() + 1)).clamp(1, MAX_IO_BUFFER_TUPLES);
                let merged_span = merge_batch::<N>(
                    &mut runs_file,
                    batch,
                    &mut next_runs_file,
                    per_buf_tuples,
                    mode,
                    on_discard,
                )?;
                next_runs.push(merged_span);
            }

            runs_file = next_runs_file;
            runs = next_runs;
        }

        runs_file.flush()?;
        self.total_tuples = runs.first().map_or(0, |r| r.tuple_count);
        self.tmp_file = Some(runs_file);
        Ok(())
    }

    /// Creates a B+Tree by permuting, sorting, deduplicating, and streaming into `bulk_load`.
    pub fn create_bpt<W, S>(
        &mut self,
        writer: &mut W,
        new_permutation: &[usize; N],
        first_leaf_page: u32,
        stat_processor: S,
    ) -> Result<BulkLoadResult>
    where
        W: Write,
        S: StatsProcessor<N>,
    {
        let (res, _, _) =
            self.create_bpt_timed(writer, new_permutation, first_leaf_page, stat_processor)?;
        Ok(res)
    }

    /// Same as [`Self::create_bpt`], also returning `(sort_secs, bulk_load_secs)`.
    pub fn create_bpt_timed<W, S>(
        &mut self,
        writer: &mut W,
        new_permutation: &[usize; N],
        first_leaf_page: u32,
        stat_processor: S,
    ) -> Result<(BulkLoadResult, f64, f64)>
    where
        W: Write,
        S: StatsProcessor<N>,
    {
        self.create_bpt_timed_opts(
            writer,
            new_permutation,
            first_leaf_page,
            stat_processor,
            false,
            false,
        )
    }

    /// Same as [`Self::create_bpt_timed`], with optional fast paths when records are already
    /// sorted & unique (`already_sorted`) or guaranteed duplicate-free (`skip_dedup`).
    pub fn create_bpt_timed_opts<W, S>(
        &mut self,
        writer: &mut W,
        new_permutation: &[usize; N],
        first_leaf_page: u32,
        stat_processor: S,
        already_sorted: bool,
        skip_dedup: bool,
    ) -> Result<(BulkLoadResult, f64, f64)>
    where
        W: Write,
        S: StatsProcessor<N>,
    {
        let t_sort = Instant::now();
        if !(already_sorted && self.current_permutation == *new_permutation) {
            let mode = if skip_dedup {
                DedupMode::Skip
            } else {
                DedupMode::Full
            };
            self.reorder_and_sort_mode(new_permutation, mode, &mut |_| {})?;
        } else {
            if self.tmp_file.is_some() && !self.records.is_empty() {
                self.flush_records_to_file()?;
            }
        }
        let sort_secs = t_sort.elapsed().as_secs_f64();
        let (res, write_secs) = self.bulk_load_sorted(writer, first_leaf_page, stat_processor)?;
        Ok((res, sort_secs, write_secs))
    }

    /// Like [`Self::create_bpt_timed_opts`], but resolves records that share their first
    /// `key_len` bytes (after permutation) by keeping only the one appended **last**, i.e. a
    /// last-write-wins upsert keyed on that prefix. The sort only orders by the prefix and is
    /// stable, so it is no slower than a full sort. Each discarded record is passed to
    /// `on_discard` (in permuted layout).
    pub fn create_bpt_keep_last_timed<W, S>(
        &mut self,
        writer: &mut W,
        new_permutation: &[usize; N],
        first_leaf_page: u32,
        stat_processor: S,
        key_len: usize,
        on_discard: &mut dyn FnMut(&[u8; N]),
    ) -> Result<(BulkLoadResult, f64, f64)>
    where
        W: Write,
        S: StatsProcessor<N>,
    {
        assert!(key_len > 0 && key_len <= N, "invalid keep-last key length");
        let t_sort = Instant::now();
        self.reorder_and_sort_mode(
            new_permutation,
            DedupMode::KeepLastByPrefix(key_len),
            on_discard,
        )?;
        let sort_secs = t_sort.elapsed().as_secs_f64();
        let (res, write_secs) = self.bulk_load_sorted(writer, first_leaf_page, stat_processor)?;
        Ok((res, sort_secs, write_secs))
    }

    /// Streams the already sorted records into `bulk_load`, returning `(result, write_secs)`.
    fn bulk_load_sorted<W, S>(
        &mut self,
        writer: &mut W,
        first_leaf_page: u32,
        stat_processor: S,
    ) -> Result<(BulkLoadResult, f64)>
    where
        W: Write,
        S: StatsProcessor<N>,
    {
        let t_write = Instant::now();
        let res = if let Some(file) = &mut self.tmp_file {
            file.seek(SeekFrom::Start(0))?;
            let buf_cap = self.mem_limit_tuples.clamp(1, MAX_IO_BUFFER_TUPLES);
            let iter = DiskRecordIter::<N>::new(file, self.total_tuples, buf_cap);
            bulk_load_fallible(writer, iter, first_leaf_page, stat_processor)?
        } else {
            bulk_load(
                writer,
                self.records.iter().copied().map(Record::new),
                first_leaf_page,
                stat_processor,
            )?
        };
        let write_secs = t_write.elapsed().as_secs_f64();
        Ok((res, write_secs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::bplus_tree::bulk_load::NoStat;

    fn make_record_8(a: u32, b: u32) -> Record<8> {
        let mut bytes = [0u8; 8];
        bytes[0..4].copy_from_slice(&a.to_be_bytes());
        bytes[4..8].copy_from_slice(&b.to_be_bytes());
        Record::new(bytes)
    }

    #[test]
    fn test_external_merge_sort_multi_pass_and_dedup() {
        let temp_dir = tempfile::tempdir().unwrap();
        // mem_limit_tuples = 4 forces 4-way multi-pass merging across >60 initial runs.
        let mut disk_vec = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 4).unwrap();
        let mut mem_vec = DiskVector::<8>::new_in_memory();

        // Insert 250 records in scrambled order with many cross-run duplicates
        // (lcm(50, 10) = 50 distinct pairs, each repeated 5 times across distant runs).
        for i in 0u32..250 {
            let key = (i * 37) % 50;
            let val = (i * 13) % 10;
            let rec = make_record_8(key, val);
            disk_vec.push(rec).unwrap();
            mem_vec.push(rec).unwrap();
        }
        disk_vec.finish_appends().unwrap();
        mem_vec.finish_appends().unwrap();

        let identity = [0, 1, 2, 3, 4, 5, 6, 7];
        let mut disk_bpt = Vec::new();
        let mut mem_bpt = Vec::new();

        let disk_res = disk_vec
            .create_bpt(&mut disk_bpt, &identity, 0, NoStat)
            .unwrap();
        let mem_res = mem_vec
            .create_bpt(&mut mem_bpt, &identity, 0, NoStat)
            .unwrap();

        assert_eq!(disk_vec.len(), mem_vec.len());
        assert!(disk_vec.len() < 250, "duplicates should have been removed");
        assert!(
            disk_vec.records.is_empty(),
            "disk-backed DiskVector must not retain all records in RAM"
        );
        assert_eq!(disk_res, mem_res);
        assert_eq!(disk_bpt, mem_bpt);
    }

    #[test]
    fn test_spill_into_a_vfs_only_past_the_limit_and_leave_no_files() {
        let fs = crate::storage::vfs::mem::MemFs::new();
        let vfs = Vfs::Memory(fs);
        let dir = Path::new("/spill");
        for (count, spills) in [(3u32, false), (250, true)] {
            let mut disk_vec = DiskVector::<8>::new_with_vfs_dir(vfs.clone(), dir, 4);
            let mut mem_vec = DiskVector::<8>::new_in_memory();
            for i in 0..count {
                let rec = make_record_8((i * 37) % 50, (i * 13) % 10);
                disk_vec.push(rec).unwrap();
                mem_vec.push(rec).unwrap();
            }
            disk_vec.finish_appends().unwrap();
            assert_eq!(disk_vec.tmp_file.is_some(), spills);
            for perm in [[0, 1, 2, 3, 4, 5, 6, 7], [4, 5, 6, 7, 0, 1, 2, 3]] {
                let (mut disk_bpt, mut mem_bpt) = (Vec::new(), Vec::new());
                let disk_res = disk_vec.create_bpt(&mut disk_bpt, &perm, 0, NoStat);
                let mem_res = mem_vec.create_bpt(&mut mem_bpt, &perm, 0, NoStat);
                assert_eq!(disk_res.unwrap(), mem_res.unwrap());
                assert_eq!(disk_bpt, mem_bpt);
            }
            drop(disk_vec);
            assert!(
                vfs.read_dir_names(dir)
                    .map_or(true, |names| names.is_empty())
            );
        }
    }

    #[test]
    fn test_external_merge_sort_multiple_permutations() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut disk_vec = DiskVector::<10>::new_with_temp_dir(temp_dir.path(), 5).unwrap();
        let mut mem_vec = DiskVector::<10>::new_in_memory();

        for i in 0u32..120 {
            let v = i % 60;
            let mut bytes = [0u8; 10];
            bytes[0..4].copy_from_slice(&((v * 29) % 45).to_be_bytes());
            bytes[4..8].copy_from_slice(&((v * 11) % 31).to_be_bytes());
            bytes[8] = (v % 7) as u8;
            bytes[9] = ((v * 3) % 5) as u8;
            let rec = Record::new(bytes);
            disk_vec.push(rec).unwrap();
            mem_vec.push(rec).unwrap();
        }
        disk_vec.finish_appends().unwrap();
        mem_vec.finish_appends().unwrap();

        let permutations: [[usize; 10]; 4] = [
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            [4, 5, 6, 7, 0, 1, 2, 3, 8, 9],
            [8, 9, 4, 5, 6, 7, 0, 1, 2, 3],
            [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
        ];

        for perm in &permutations {
            let mut disk_bpt = Vec::new();
            let mut mem_bpt = Vec::new();

            let disk_res = disk_vec
                .create_bpt(&mut disk_bpt, perm, 10, NoStat)
                .unwrap();
            let mem_res = mem_vec.create_bpt(&mut mem_bpt, perm, 10, NoStat).unwrap();

            assert_eq!(disk_vec.len(), mem_vec.len());
            assert!(disk_vec.records.is_empty());
            assert_eq!(disk_res, mem_res);
            assert_eq!(disk_bpt, mem_bpt);
        }
    }

    #[test]
    fn test_external_merge_sort_edge_cases() {
        let temp_dir = tempfile::tempdir().unwrap();
        let identity = [0, 1, 2, 3, 4, 5, 6, 7];

        // 1. Empty disk-backed vector
        let mut empty_disk = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 4).unwrap();
        let mut empty_mem = DiskVector::<8>::new_in_memory();
        let mut d_out = Vec::new();
        let mut m_out = Vec::new();
        assert_eq!(
            empty_disk
                .create_bpt(&mut d_out, &identity, 0, NoStat)
                .unwrap(),
            empty_mem
                .create_bpt(&mut m_out, &identity, 0, NoStat)
                .unwrap()
        );
        assert_eq!(d_out, m_out);
        assert!(empty_disk.is_empty());

        // 2. mem_limit_tuples = 0 (clamped to 1) -> 2-way multi-pass merge without finish_appends
        let mut tiny_disk = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 0).unwrap();
        let mut tiny_mem = DiskVector::<8>::new_in_memory();
        for i in (0u32..25).rev() {
            let rec = make_record_8(i % 10, i);
            tiny_disk.push(rec).unwrap();
            tiny_mem.push(rec).unwrap();
        }
        // Intentionally skip finish_appends() to verify reorder_and_sort flushes pending records.
        let mut d_out = Vec::new();
        let mut m_out = Vec::new();
        assert_eq!(
            tiny_disk
                .create_bpt(&mut d_out, &identity, 0, NoStat)
                .unwrap(),
            tiny_mem
                .create_bpt(&mut m_out, &identity, 0, NoStat)
                .unwrap()
        );
        assert_eq!(d_out, m_out);
        assert_eq!(tiny_disk.len(), 25);

        // 3. All identical records across many runs collapse to 1 record
        let mut dup_disk = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 3).unwrap();
        let rec = make_record_8(42, 99);
        for _ in 0..50 {
            dup_disk.push(rec).unwrap();
        }
        dup_disk.reorder_and_sort(&identity).unwrap();
        assert_eq!(dup_disk.len(), 1);
        assert!(dup_disk.records.is_empty());

        // 4. Single-run fast path (total_tuples <= mem_limit_tuples)
        let mut single_disk = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 100).unwrap();
        let mut single_mem = DiskVector::<8>::new_in_memory();
        for i in [5u32, 1, 3, 1, 4, 2] {
            let r = make_record_8(i, i * 2);
            single_disk.push(r).unwrap();
            single_mem.push(r).unwrap();
        }
        let mut d_out = Vec::new();
        let mut m_out = Vec::new();
        assert_eq!(
            single_disk
                .create_bpt(&mut d_out, &identity, 0, NoStat)
                .unwrap(),
            single_mem
                .create_bpt(&mut m_out, &identity, 0, NoStat)
                .unwrap()
        );
        assert_eq!(d_out, m_out);
        assert_eq!(single_disk.len(), 5);
    }

    #[test]
    fn test_parallel_permute_and_sort_large_skewed() {
        // > 65_536 records to exercise parallel scatter, oversized-bucket splitting, and LPT pool
        let n = 120_000usize;
        let mut records: Vec<[u8; 16]> = Vec::with_capacity(n);
        let mut x: u64 = 0x1234_5678_9abc_def0;
        for i in 0..n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mut rec = [0u8; 16];
            // Skewed key in bytes 8..12 (constant zeros in 8..11, only 3 distinct values in 11)
            rec[11] = if i % 10 < 8 { 1 } else { (i % 3) as u8 };
            // Constant zeros in bytes 0..2, varied payload elsewhere
            rec[2..8].copy_from_slice(&x.to_be_bytes()[2..8]);
            rec[12..16].copy_from_slice(&(i as u32).to_be_bytes());
            records.push(rec);
        }

        let map_idx: [usize; 16] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7, 12, 13, 14, 15];
        let mut expected = records.clone();
        permute_slice(&mut expected, &map_idx);
        expected.sort_unstable();

        parallel_permute_and_sort(&mut records, &map_idx, true, 16);
        assert_eq!(records, expected);
    }

    /// Reference model for keep-last: per 4-byte key, the value pushed last wins.
    fn keep_last_model(input: &[[u8; 8]]) -> (Vec<[u8; 8]>, usize) {
        let mut last: std::collections::BTreeMap<[u8; 4], [u8; 8]> = Default::default();
        for rec in input {
            last.insert(rec[..4].try_into().unwrap(), *rec);
        }
        let kept: Vec<[u8; 8]> = last.into_values().collect();
        let discarded = input.len() - kept.len();
        (kept, discarded)
    }

    fn keep_last_input(n: u32, distinct_keys: u32) -> Vec<[u8; 8]> {
        let mut x: u32 = 0x9e37_79b9;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                let mut rec = [0u8; 8];
                rec[..4].copy_from_slice(&(x % distinct_keys).to_be_bytes());
                // Value deliberately NOT monotonic in input order, so a full-record sort would
                // pick the wrong winner.
                rec[4..].copy_from_slice(&(n - i).to_be_bytes());
                rec
            })
            .collect()
    }

    fn run_keep_last(mut vec: DiskVector<8>, input: &[[u8; 8]]) -> (Vec<[u8; 8]>, usize) {
        for rec in input {
            vec.push(Record::new(*rec)).unwrap();
        }
        vec.finish_appends().unwrap();
        let mut discarded = 0usize;
        let mut out = Vec::new();
        vec.create_bpt_keep_last_timed(
            &mut out,
            &[0, 1, 2, 3, 4, 5, 6, 7],
            0,
            NoStat,
            4,
            &mut |_| discarded += 1,
        )
        .unwrap();
        let kept = if let Some(file) = &mut vec.tmp_file {
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut recs = vec![[0u8; 8]; vec.total_tuples as usize];
            file.read_exact(recs.as_flattened_mut()).unwrap();
            recs
        } else {
            vec.records.clone()
        };
        (kept, discarded)
    }

    #[test]
    fn test_keep_last_by_prefix_in_memory_small_and_parallel() {
        // 300: small-bucket stable sort; 200_000: parallel scatter + bucket splitting.
        for (n, keys) in [(300u32, 37u32), (200_000, 1_000), (200_000, 150_000)] {
            let input = keep_last_input(n, keys);
            let (kept, discarded) = run_keep_last(DiskVector::new_in_memory(), &input);
            assert_eq!(
                (kept, discarded),
                keep_last_model(&input),
                "n={n} keys={keys}"
            );
        }
    }

    #[test]
    fn test_keep_last_by_prefix_external_multi_pass() {
        let input = keep_last_input(5_000, 300);
        let temp_dir = tempfile::tempdir().unwrap();
        // mem_limit 8 -> hundreds of runs and several merge passes; groups span many runs.
        let disk = DiskVector::<8>::new_with_temp_dir(temp_dir.path(), 8).unwrap();
        assert_eq!(run_keep_last(disk, &input), keep_last_model(&input));
    }
}
