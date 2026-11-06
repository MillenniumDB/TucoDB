use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

use crate::error::Result;
use crate::storage::bplus_tree::Record;
use crate::storage::bplus_tree::bulk_load::{BulkLoadResult, StatsProcessor, bulk_load};

/// Manages an intermediate stream of N-byte records.
/// Records can be permuted, sorted, deduplicated, and bulk-loaded into B+Trees.
pub struct DiskVector<const N: usize> {
    records: Vec<Record<N>>,
    tmp_file: Option<File>,
    tmp_path: Option<PathBuf>,
    current_permutation: [usize; N],
    total_tuples: u64,
    mem_limit_tuples: usize,
}

impl<const N: usize> DiskVector<N> {
    /// Creates an in-memory DiskVector with capacity for `mem_limit_tuples`.
    pub fn new_in_memory() -> Self {
        let mut perm = [0usize; N];
        for (i, p) in perm.iter_mut().enumerate() {
            *p = i;
        }
        Self {
            records: Vec::new(),
            tmp_file: None,
            tmp_path: None,
            current_permutation: perm,
            total_tuples: 0,
            mem_limit_tuples: usize::MAX,
        }
    }

    /// Creates a disk-backed DiskVector that buffers in memory up to `mem_limit_tuples`
    /// before spilling to a temporary file in `temp_dir`.
    pub fn new_with_temp_dir<P: AsRef<Path>>(temp_dir: P, mem_limit_tuples: usize) -> Result<Self> {
        let temp_file = NamedTempFile::new_in(temp_dir)?;
        let (file, path) = temp_file
            .keep()
            .map_err(|e| crate::error::DatabaseError::Io(e.error))?;

        let mut perm = [0usize; N];
        for (i, p) in perm.iter_mut().enumerate() {
            *p = i;
        }

        Ok(Self {
            records: Vec::with_capacity(mem_limit_tuples.min(100_000)),
            tmp_file: Some(file),
            tmp_path: Some(path),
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
        self.records.push(record);
        self.total_tuples += 1;

        if self.tmp_file.is_some() && self.records.len() >= self.mem_limit_tuples {
            self.flush_records_to_file()?;
        }
        Ok(())
    }

    fn flush_records_to_file(&mut self) -> Result<()> {
        if let Some(file) = &mut self.tmp_file {
            let slice = unsafe {
                std::slice::from_raw_parts(
                    self.records.as_ptr() as *const u8,
                    self.records.len() * N,
                )
            };
            file.write_all(slice)?;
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

        if let Some(file) = &mut self.tmp_file {
            // Read all records from temporary file into memory to sort
            file.seek(SeekFrom::Start(0))?;
            let total_bytes = self.total_tuples as usize * N;
            let mut buf = vec![0u8; total_bytes];
            file.read_exact(&mut buf)?;

            let mut all_records = Vec::with_capacity(self.total_tuples as usize);
            for chunk in buf.as_chunks::<N>().0 {
                let mut rec = Record::<N>::from_slice(chunk);
                if needs_reorder {
                    let temp = rec;
                    for i in 0..N {
                        rec[i] = temp[map_idx[i]];
                    }
                }
                all_records.push(rec);
            }

            all_records.sort_unstable();
            all_records.dedup();
            self.total_tuples = all_records.len() as u64;

            // Rewrite compacted and sorted records to temp file
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            let slice = unsafe {
                std::slice::from_raw_parts(all_records.as_ptr() as *const u8, all_records.len() * N)
            };
            file.write_all(slice)?;
            file.flush()?;

            self.records = all_records;
        } else {
            // Pure in-memory vector
            if needs_reorder {
                for rec in &mut self.records {
                    let temp = *rec;
                    for i in 0..N {
                        rec[i] = temp[map_idx[i]];
                    }
                }
            }
            self.records.sort_unstable();
            self.records.dedup();
            self.total_tuples = self.records.len() as u64;
        }

        self.current_permutation = *new_permutation;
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
        let res = bulk_load(
            writer,
            self.records.iter().copied(),
            first_leaf_page,
            stat_processor,
        )?;
        Ok(res)
    }
}

impl<const N: usize> Drop for DiskVector<N> {
    fn drop(&mut self) {
        if let Some(path) = &self.tmp_path {
            let _ = std::fs::remove_file(path);
        }
    }
}
