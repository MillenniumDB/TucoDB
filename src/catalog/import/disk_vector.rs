use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{
    BulkLoadResult, StatsProcessor, bulk_load, bulk_load_fallible,
};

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

    fn next_record(&mut self, file: &mut File, buf_cap: usize) -> Result<Option<[u8; N]>> {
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
    file: &'a mut File,
    remaining_tuples: u64,
    buf_cap: usize,
    buf: Vec<[u8; N]>,
    pos: usize,
}

impl<'a, const N: usize> DiskRecordIter<'a, N> {
    fn new(file: &'a mut File, total_tuples: u64, buf_cap: usize) -> Self {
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

/// Applies a byte-level column permutation to each record in `records` in place.
fn permute_slice<const N: usize>(records: &mut [[u8; N]], map_idx: &[usize; N]) {
    for rec in records {
        let temp = *rec;
        for i in 0..N {
            rec[i] = temp[map_idx[i]];
        }
    }
}

/// Merges a batch of sorted, locally deduplicated runs from `runs_file` into `out_file`,
/// removing duplicate records across runs.
fn merge_batch<const N: usize>(
    runs_file: &mut File,
    batch: &[RunSpan],
    out_file: &mut File,
    per_buf_tuples: usize,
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

    let mut heap: BinaryHeap<Reverse<([u8; N], usize)>> = BinaryHeap::with_capacity(batch.len());
    for (idx, cursor) in cursors.iter_mut().enumerate() {
        if let Some(rec) = cursor.next_record(runs_file, per_buf_tuples)? {
            heap.push(Reverse((rec, idx)));
        }
    }

    let mut out_buf: Vec<[u8; N]> = Vec::with_capacity(per_buf_tuples);
    let mut last_emitted: Option<[u8; N]> = None;
    let mut emitted_tuples: u64 = 0;

    while let Some(Reverse((rec, run_idx))) = heap.pop() {
        if last_emitted != Some(rec) {
            out_buf.push(rec);
            last_emitted = Some(rec);
            emitted_tuples += 1;
            if out_buf.len() >= per_buf_tuples {
                out_file.write_all(out_buf.as_flattened())?;
                out_buf.clear();
            }
        }
        if let Some(next_rec) = cursors[run_idx].next_record(runs_file, per_buf_tuples)? {
            heap.push(Reverse((next_rec, run_idx)));
        }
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
    tmp_dir: Option<PathBuf>,
    tmp_file: Option<File>,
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
            tmp_dir: None,
            tmp_file: None,
            current_permutation: perm,
            total_tuples: 0,
            mem_limit_tuples: usize::MAX,
        }
    }

    /// Creates a disk-backed DiskVector that buffers in memory up to `mem_limit_tuples`
    /// before spilling to temporary files in `temp_dir`, and uses bounded-memory
    /// external merge sort during `reorder_and_sort` / `create_bpt`.
    pub fn new_with_temp_dir<P: AsRef<Path>>(temp_dir: P, mem_limit_tuples: usize) -> Result<Self> {
        let mem_limit_tuples = mem_limit_tuples.max(1);
        let tmp_dir = temp_dir.as_ref().to_path_buf();
        let file = tempfile::tempfile_in(&tmp_dir)?;

        let mut perm = [0usize; N];
        for (i, p) in perm.iter_mut().enumerate() {
            *p = i;
        }

        Ok(Self {
            records: Vec::with_capacity(mem_limit_tuples.min(100_000)),
            tmp_dir: Some(tmp_dir),
            tmp_file: Some(file),
            current_permutation: perm,
            total_tuples: 0,
            mem_limit_tuples,
        })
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

        if self.tmp_file.is_some() && self.records.len() >= self.mem_limit_tuples {
            self.flush_records_to_file()?;
        }
        Ok(())
    }

    fn flush_records_to_file(&mut self) -> Result<()> {
        if let Some(file) = &mut self.tmp_file {
            file.seek(SeekFrom::End(0))?;
            file.write_all(self.records.as_flattened())?;
            self.records.clear();
        }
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
        // Build mapping: map_idx[i] = where the byte that belongs at position i is currently located
        let mut map_idx = [0usize; N];
        for i in 0..N {
            let target_orig = new_permutation[i];
            let mut found = false;
            for j in 0..N {
                if self.current_permutation[j] == target_orig {
                    map_idx[i] = j;
                    found = true;
                    break;
                }
            }
            assert!(
                found,
                "Incomplete or invalid permutation: missing column {}",
                target_orig
            );
        }

        let needs_reorder = self.current_permutation != *new_permutation;

        if self.tmp_file.is_some() {
            self.reorder_and_sort_disk(&map_idx, needs_reorder)?;
        } else {
            // Pure in-memory vector
            if needs_reorder {
                permute_slice(&mut self.records, &map_idx);
            }
            self.records.sort_unstable();
            self.records.dedup();
            self.total_tuples = self.records.len() as u64;
        }

        self.current_permutation = *new_permutation;
        Ok(())
    }

    fn reorder_and_sort_disk(&mut self, map_idx: &[usize; N], needs_reorder: bool) -> Result<()> {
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

        let tmp_dir = self
            .tmp_dir
            .as_ref()
            .expect("disk-backed DiskVector must have tmp_dir");
        let mut source_file = self
            .tmp_file
            .take()
            .expect("disk-backed DiskVector must have tmp_file");

        // Phase 1: Split input into sorted, locally deduplicated runs of at most mem_limit_tuples.
        let mut runs_file = tempfile::tempfile_in(tmp_dir)?;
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

            if needs_reorder {
                permute_slice(&mut chunk, map_idx);
            }
            chunk.sort_unstable();
            chunk.dedup();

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
            let mut next_runs_file = tempfile::tempfile_in(tmp_dir)?;
            let mut next_runs = Vec::with_capacity(runs.len().div_ceil(max_ways));

            for batch in runs.chunks(max_ways) {
                let per_buf_tuples =
                    (self.mem_limit_tuples / (batch.len() + 1)).clamp(1, MAX_IO_BUFFER_TUPLES);
                let merged_span =
                    merge_batch::<N>(&mut runs_file, batch, &mut next_runs_file, per_buf_tuples)?;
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
        self.reorder_and_sort(new_permutation)?;
        if let Some(file) = &mut self.tmp_file {
            file.seek(SeekFrom::Start(0))?;
            let buf_cap = self.mem_limit_tuples.clamp(1, MAX_IO_BUFFER_TUPLES);
            let iter = DiskRecordIter::<N>::new(file, self.total_tuples, buf_cap);
            bulk_load_fallible(writer, iter, first_leaf_page, stat_processor)
        } else {
            bulk_load(
                writer,
                self.records.iter().copied().map(Record::new),
                first_leaf_page,
                stat_processor,
            )
        }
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

            let disk_res = disk_vec.create_bpt(&mut disk_bpt, perm, 10, NoStat).unwrap();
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
            empty_disk.create_bpt(&mut d_out, &identity, 0, NoStat).unwrap(),
            empty_mem.create_bpt(&mut m_out, &identity, 0, NoStat).unwrap()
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
            tiny_disk.create_bpt(&mut d_out, &identity, 0, NoStat).unwrap(),
            tiny_mem.create_bpt(&mut m_out, &identity, 0, NoStat).unwrap()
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
            single_disk.create_bpt(&mut d_out, &identity, 0, NoStat).unwrap(),
            single_mem.create_bpt(&mut m_out, &identity, 0, NoStat).unwrap()
        );
        assert_eq!(d_out, m_out);
        assert_eq!(single_disk.len(), 5);
    }
}
