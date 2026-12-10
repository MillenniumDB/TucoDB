use std::fmt;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};

/// Trait implemented by trie-structured index iterators participating in a [`LeapfrogJoin`].
pub trait TrieIter: fmt::Debug + Send {
    /// Initializes prefix bytes from fixed constants and outer-scope `ctx.binding_id` inputs.
    fn reset(&mut self, ctx: &ExecutionContext) -> Result<()>;

    /// Opens `level` under the currently fixed prefix `0..level`, positioning at the smallest key.
    /// Returns `Ok(true)` if at least one key exists at this level, `Ok(false)` if empty.
    fn open_level(&mut self, level: usize) -> Result<bool>;

    /// Seeks `level` forward to the smallest key `>= target_key`.
    /// Returns `Ok(true)` if a key exists, `Ok(false)` if exhausted.
    fn seek_level(&mut self, level: usize, target_key: u64) -> Result<bool>;

    /// Advances `level` past the current key to the next strictly larger key.
    fn next_level(&mut self, level: usize) -> Result<bool>;

    /// Returns the current unsigned key at `level`.
    fn current_key(&self, level: usize) -> u64;

    /// Fixes `key` at `level` in the prefix buffer before descending into `level + 1`.
    fn fix_level(&mut self, level: usize, key: u64);

    /// Human-readable description for `EXPLAIN`.
    fn describe(&self) -> String;
}

/// Prefix binding applied before level 0 of a [`BptTrieIter`].
#[derive(Debug, Clone)]
pub enum PrefixBinding {
    /// Fixed constant byte slice at `record_pos`.
    Fixed { record_pos: usize, bytes: Vec<u8> },
    /// Outer-scope correlated variable copied from `ctx.binding_id` at `binding_id_pos`.
    InputVar {
        record_pos: usize,
        binding_id_pos: usize,
        width: usize,
    },
}

/// One trie column inside a `Record<N>` scanned by [`BptTrieIter`].
#[derive(Debug, Clone, Copy)]
pub struct TrieColumn {
    pub record_pos: usize,
    pub width: usize, // 4 (LabelId/KeyId) or 6 (NodeId/EdgeId)
}

/// `TrieIter` adapter over a fixed-width prefix-compressed `BPlusTree<N>` using `BptIter::seek()`.
pub struct BptTrieIter<const N: usize> {
    bpt: BPlusTree<N>,
    description: String,
    prefix_bindings: Vec<PrefixBinding>,
    columns: Vec<TrieColumn>,
    prefix_bytes: [u8; N],
    iters: Vec<Option<BptIter<N>>>,
    keys: Vec<u64>,
}

impl<const N: usize> fmt::Debug for BptTrieIter<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(&format!("BptTrieIter<{}>", N))
            .field("description", &self.description)
            .field("columns", &self.columns)
            .finish()
    }
}

impl<const N: usize> BptTrieIter<N> {
    pub fn new(
        bpt: BPlusTree<N>,
        description: impl Into<String>,
        prefix_bindings: Vec<PrefixBinding>,
        columns: Vec<TrieColumn>,
    ) -> Self {
        let depth = columns.len();
        Self {
            bpt,
            description: description.into(),
            prefix_bindings,
            columns,
            prefix_bytes: [0u8; N],
            iters: (0..depth).map(|_| None).collect(),
            keys: vec![0u64; depth],
        }
    }

    #[inline]
    fn read_key(record: &Record<N>, col: TrieColumn) -> u64 {
        let mut val = 0u64;
        for i in 0..col.width {
            val = (val << 8) | (record[col.record_pos + i] as u64);
        }
        val
    }

    #[inline]
    fn write_key(buf: &mut [u8; N], col: TrieColumn, key: u64) {
        for i in 0..col.width {
            let shift = (col.width - 1 - i) * 8;
            buf[col.record_pos + i] = ((key >> shift) & 0xFF) as u8;
        }
    }

    #[inline]
    fn max_key_for_width(width: usize) -> u64 {
        if width >= 8 {
            u64::MAX
        } else {
            (1u64 << (width * 8)) - 1
        }
    }
}

impl<const N: usize> TrieIter for BptTrieIter<N> {
    fn reset(&mut self, ctx: &ExecutionContext) -> Result<()> {
        self.prefix_bytes.fill(0);
        for pb in &self.prefix_bindings {
            match pb {
                PrefixBinding::Fixed { record_pos, bytes } => {
                    self.prefix_bytes[*record_pos..*record_pos + bytes.len()]
                        .copy_from_slice(bytes);
                }
                PrefixBinding::InputVar {
                    record_pos,
                    binding_id_pos,
                    width,
                } => {
                    let src = &ctx.binding_id.as_slice()[*binding_id_pos..*binding_id_pos + *width];
                    self.prefix_bytes[*record_pos..*record_pos + *width].copy_from_slice(src);
                }
            }
        }
        for it in &mut self.iters {
            *it = None;
        }
        Ok(())
    }

    fn open_level(&mut self, level: usize) -> Result<bool> {
        let col = self.columns[level];
        let mut min = self.prefix_bytes;
        let mut max = self.prefix_bytes;
        min[col.record_pos..].fill(0x00);
        max[col.record_pos..].fill(0xFF);

        let min_rec = Record::new(min);
        let max_rec = Record::new(max);
        let iter = match self.iters[level].as_mut() {
            Some(existing) => {
                existing.reposition(&min_rec, max_rec)?;
                existing
            }
            None => {
                let fresh = self.bpt.get_range(&min_rec, &max_rec)?;
                self.iters[level].insert(fresh)
            }
        };

        if let Some(rec) = iter.peek()? {
            self.keys[level] = Self::read_key(&rec, col);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn seek_level(&mut self, level: usize, target_key: u64) -> Result<bool> {
        let col = self.columns[level];
        let Some(iter) = self.iters[level].as_mut() else {
            return Ok(false);
        };

        if target_key > Self::max_key_for_width(col.width) {
            iter.exhaust();
            return Ok(false);
        }

        let mut target_buf = self.prefix_bytes;
        target_buf[col.record_pos..].fill(0x00);
        Self::write_key(&mut target_buf, col, target_key);

        iter.seek(&Record::new(target_buf))?;
        if let Some(rec) = iter.peek()? {
            self.keys[level] = Self::read_key(&rec, col);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn next_level(&mut self, level: usize) -> Result<bool> {
        let col = self.columns[level];
        let cur = self.keys[level];
        if cur >= Self::max_key_for_width(col.width) {
            if let Some(iter) = self.iters[level].as_mut() {
                iter.exhaust();
            }
            return Ok(false);
        }
        self.seek_level(level, cur + 1)
    }

    #[inline]
    fn current_key(&self, level: usize) -> u64 {
        self.keys[level]
    }

    #[inline]
    fn fix_level(&mut self, level: usize, key: u64) {
        let col = self.columns[level];
        Self::write_key(&mut self.prefix_bytes, col, key);
    }

    fn describe(&self) -> String {
        self.description.clone()
    }
}

/// One variable elimination level inside a [`LeapfrogJoin`].
#[derive(Debug, Clone)]
pub struct LeapfrogLevel {
    pub var: Var,
    /// Width in bytes written to `ctx.binding_id` (4 or 6).
    pub width: usize,
    /// Participating `(trie_iter_index, trie_iter_level)` pairs intersecting on `var`.
    pub participants: Vec<(usize, usize)>,
}

/// Worst-Case Optimal Join (Leapfrog Triejoin) operating directly on `BindingId` over
/// sorted B+Tree trie iterators with zero intermediate tuple materialization.
#[derive(Debug)]
pub struct LeapfrogJoin {
    iters: Vec<Box<dyn TrieIter>>,
    levels: Vec<LeapfrogLevel>,
    /// Per-level sorted order of participant indices into `levels[d].participants`
    order: Vec<Vec<usize>>,
    /// Per-level cursor `p` in `order[d]`
    cursor: Vec<usize>,
    /// Per-level current `max_key`
    max_key: Vec<u64>,
    /// Current DFS depth (`0..=levels.len()`), or `None` when exhausted
    depth: Option<usize>,
    /// Whether the current depth needs initial open vs resume-advance
    need_open: bool,
}

impl LeapfrogJoin {
    pub fn new(iters: Vec<Box<dyn TrieIter>>, levels: Vec<LeapfrogLevel>) -> Self {
        let num_levels = levels.len();
        let order = levels
            .iter()
            .map(|l| (0..l.participants.len()).collect())
            .collect();
        Self {
            iters,
            levels,
            order,
            cursor: vec![0; num_levels],
            max_key: vec![0; num_levels],
            depth: None,
            need_open: true,
        }
    }

    fn write_var_to_binding_id(ctx: &mut ExecutionContext, var: &Var, width: usize, key: u64) {
        let mut buf = [0u8; 8];
        for (i, byte) in buf.iter_mut().enumerate().take(width) {
            let shift = (width - 1 - i) * 8;
            *byte = ((key >> shift) & 0xFF) as u8;
        }
        match width {
            4 => ctx
                .binding_id
                .write_bytes::<4>(var.binding_id_pos, buf[0..4].try_into().unwrap()),
            6 => ctx
                .binding_id
                .write_bytes::<6>(var.binding_id_pos, buf[0..6].try_into().unwrap()),
            _ => unreachable!("Leapfrog variable width must be 4 or 6 bytes"),
        }
    }

    /// Opens all participating iterators at `d` and sorts `self.order[d]` by initial key.
    /// Returns `Ok(false)` if any participant is empty.
    fn open_at_depth(&mut self, d: usize) -> Result<bool> {
        let parts = &self.levels[d].participants;
        for &(iter_idx, iter_lvl) in parts {
            if !self.iters[iter_idx].open_level(iter_lvl)? {
                return Ok(false);
            }
        }

        let order = &mut self.order[d];
        order.clear();
        order.extend(0..parts.len());
        order.sort_by_key(|&pi| {
            let (iter_idx, iter_lvl) = parts[pi];
            self.iters[iter_idx].current_key(iter_lvl)
        });

        let last_pi = *order.last().unwrap();
        let (last_iter, last_lvl) = parts[last_pi];
        self.max_key[d] = self.iters[last_iter].current_key(last_lvl);
        self.cursor[d] = 0;
        Ok(true)
    }

    /// Runs Leapfrog search at depth `d` from the current `(cursor[d], max_key[d])` state.
    /// Returns `Ok(Some(matched_key))` or `Ok(None)` if this level is exhausted.
    fn leapfrog_search(&mut self, d: usize, ctx: &ExecutionContext) -> Result<Option<u64>> {
        let parts = &self.levels[d].participants;
        let m = parts.len();
        if m == 1 {
            let (iter_idx, iter_lvl) = parts[0];
            return Ok(Some(self.iters[iter_idx].current_key(iter_lvl)));
        }

        let mut p = self.cursor[d];
        let mut max_k = self.max_key[d];

        loop {
            ctx.check_interrupted()?;
            let pi = self.order[d][p];
            let (iter_idx, iter_lvl) = parts[pi];
            let k = self.iters[iter_idx].current_key(iter_lvl);
            if k == max_k {
                self.cursor[d] = p;
                self.max_key[d] = max_k;
                return Ok(Some(k));
            }
            if !self.iters[iter_idx].seek_level(iter_lvl, max_k)? {
                return Ok(None);
            }
            max_k = self.iters[iter_idx].current_key(iter_lvl);
            p = (p + 1) % m;
        }
    }

    /// Advances past the last matched key at depth `d` and runs Leapfrog search for the next match.
    fn leapfrog_next(&mut self, d: usize, ctx: &ExecutionContext) -> Result<Option<u64>> {
        let parts = &self.levels[d].participants;
        let m = parts.len();
        let p = self.cursor[d];
        let pi = self.order[d][p];
        let (iter_idx, iter_lvl) = parts[pi];

        if !self.iters[iter_idx].next_level(iter_lvl)? {
            return Ok(None);
        }
        let next_k = self.iters[iter_idx].current_key(iter_lvl);
        self.max_key[d] = next_k;
        self.cursor[d] = (p + 1) % m;
        self.leapfrog_search(d, ctx)
    }
}

impl BindingIdIter for LeapfrogJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        for it in &mut self.iters {
            it.reset(ctx)?;
        }
        if self.levels.is_empty() {
            self.depth = None;
            return Ok(());
        }
        self.depth = Some(0);
        self.need_open = true;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        let num_levels = self.levels.len();
        if num_levels == 0 {
            return Ok(false);
        }

        loop {
            let Some(d) = self.depth else {
                return Ok(false);
            };
            ctx.check_interrupted()?;

            let matched = if self.need_open {
                if self.open_at_depth(d)? {
                    self.leapfrog_search(d, ctx)?
                } else {
                    None
                }
            } else {
                self.leapfrog_next(d, ctx)?
            };

            if let Some(key) = matched {
                // Fix matched key on all participating iterators and write to BindingId
                for &(iter_idx, iter_lvl) in &self.levels[d].participants {
                    self.iters[iter_idx].fix_level(iter_lvl, key);
                }
                let var = self.levels[d].var.clone();
                let width = self.levels[d].width;
                Self::write_var_to_binding_id(ctx, &var, width, key);

                if d + 1 == num_levels {
                    // Yield complete tuple; next call resumes by advancing at leaf level
                    self.depth = Some(d);
                    self.need_open = false;
                    return Ok(true);
                } else {
                    self.depth = Some(d + 1);
                    self.need_open = true;
                }
            } else if d == 0 {
                self.depth = None;
                return Ok(false);
            } else {
                // Backtrack to parent level and advance it
                self.depth = Some(d - 1);
                self.need_open = false;
            }
        }
    }

    fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
        for lvl in &self.levels {
            ctx.binding_id.fill_zeros(lvl.var.binding_id_pos, lvl.width);
        }
    }

    fn explain(&self) -> PlanNode {
        let vars: Vec<String> = self.levels.iter().map(|l| format!("{}", l.var)).collect();
        let tries: Vec<String> = self.iters.iter().map(|it| it.describe()).collect();
        PlanNode::new("LeapfrogJoin")
            .with_details(format!(
                "vars=[{}], tries=[{}]",
                vars.join(", "),
                tries.join("; ")
            ))
            .with_kind(OperatorKind::Generic)
    }
}
