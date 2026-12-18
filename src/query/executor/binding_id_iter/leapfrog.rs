use std::fmt;

use crate::error::Result;
use crate::query::context::ExecutionContext;
use crate::query::executor::binding_id_iter::BindingIdIter;
use crate::query::explain::{OperatorKind, PlanNode};
use crate::query::var::Var;
use crate::storage::bplus_tree::iter::{BptQueryCache, LeafSlotProbe};
use crate::storage::bplus_tree::{BPlusTree, BptIter, Record};

/// Maximum number of free trie columns per B+Tree relation (22-byte edge has at most 4).
const MAX_TRIE_DEPTH: usize = 4;

/// Target slot written directly from a scanned B+Tree record during the tail enumeration phase.
#[derive(Debug, Clone, Copy)]
pub struct EnumVarTarget {
    pub col_level: usize,
    pub binding_id_pos: usize,
    pub width: usize,
}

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

    /// Returns true if `first_enum_lvl..depth` covers every remaining byte of the underlying
    /// unique B+Tree record (enabling zero-clone direct record enumeration).
    fn supports_tail_enum(&self, first_enum_lvl: usize, count: usize) -> bool {
        let _ = (first_enum_lvl, count);
        false
    }

    /// Opens the trailing enumeration range starting at `first_enum_lvl` and copies raw bytes
    /// of every target column from the first matching record into `ctx.binding_id`.
    fn open_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        let _ = (first_enum_lvl, targets, ctx);
        Ok(false)
    }

    /// Advances the trailing enumeration range to the next matching record and copies raw bytes
    /// of every target column into `ctx.binding_id`.
    fn next_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        let _ = (first_enum_lvl, targets, ctx);
        Ok(false)
    }

    /// Human-readable description for `EXPLAIN`.
    fn describe(&self) -> String;
}

/// Shared per-query decoded leaf/dir caches partitioned by B+Tree width (`10`, `19`, `22`).
#[derive(Debug)]
struct LeapfrogCaches {
    c10: BptQueryCache<10>,
    c19: BptQueryCache<19>,
    c22: BptQueryCache<22>,
}

impl LeapfrogCaches {
    fn empty() -> Self {
        Self {
            c10: BptQueryCache::empty(),
            c19: BptQueryCache::empty(),
            c22: BptQueryCache::empty(),
        }
    }

    fn reset_for(&mut self, iters: &[ConcreteTrieIter], pool_pages: usize) {
        let mut has10 = false;
        let mut has19 = false;
        let mut has22 = false;
        for it in iters {
            match it {
                ConcreteTrieIter::W10(_) => has10 = true,
                ConcreteTrieIter::W19(_) => has19 = true,
                ConcreteTrieIter::W22(_) => has22 = true,
                ConcreteTrieIter::Dynamic(_) => {}
            }
        }
        if has10 {
            self.c10.reset_for_pool(pool_pages);
        } else {
            self.c10.clear();
        }
        if has19 {
            self.c19.reset_for_pool(pool_pages);
        } else {
            self.c19.clear();
        }
        if has22 {
            self.c22.reset_for_pool(pool_pages);
        } else {
            self.c22.clear();
        }
    }
}

/// Devirtualized concrete trie iterator covering all catalog B+Tree widths (`10`, `19`, `22`)
/// without vtable indirection in the Leapfrog hot loop.
#[derive(Debug)]
pub enum ConcreteTrieIter {
    W10(BptTrieIter<10>),
    W19(BptTrieIter<19>),
    W22(BptTrieIter<22>),
    Dynamic(Box<dyn TrieIter>),
}

impl ConcreteTrieIter {
    #[inline]
    fn reset(&mut self, ctx: &ExecutionContext) -> Result<()> {
        match self {
            Self::W10(it) => it.reset(ctx),
            Self::W19(it) => it.reset(ctx),
            Self::W22(it) => it.reset(ctx),
            Self::Dynamic(it) => it.reset(ctx),
        }
    }

    #[inline]
    fn open_level(&mut self, level: usize) -> Result<bool> {
        match self {
            Self::W10(it) => it.open_level(level),
            Self::W19(it) => it.open_level(level),
            Self::W22(it) => it.open_level(level),
            Self::Dynamic(it) => it.open_level(level),
        }
    }

    #[inline]
    fn seek_level(
        &mut self,
        level: usize,
        target_key: u64,
        caches: &mut LeapfrogCaches,
    ) -> Result<bool> {
        match self {
            Self::W10(it) => it.seek_level_cached(level, target_key, &mut caches.c10),
            Self::W19(it) => it.seek_level_cached(level, target_key, &mut caches.c19),
            Self::W22(it) => it.seek_level_cached(level, target_key, &mut caches.c22),
            Self::Dynamic(it) => it.seek_level(level, target_key),
        }
    }

    #[inline]
    fn next_level(&mut self, level: usize, caches: &mut LeapfrogCaches) -> Result<bool> {
        match self {
            Self::W10(it) => it.next_level_cached(level, &mut caches.c10),
            Self::W19(it) => it.next_level_cached(level, &mut caches.c19),
            Self::W22(it) => it.next_level_cached(level, &mut caches.c22),
            Self::Dynamic(it) => it.next_level(level),
        }
    }

    #[inline]
    fn current_key(&self, level: usize) -> u64 {
        match self {
            Self::W10(it) => it.current_key(level),
            Self::W19(it) => it.current_key(level),
            Self::W22(it) => it.current_key(level),
            Self::Dynamic(it) => it.current_key(level),
        }
    }

    #[inline]
    fn fix_level(&mut self, level: usize, key: u64) {
        match self {
            Self::W10(it) => it.fix_level(level, key),
            Self::W19(it) => it.fix_level(level, key),
            Self::W22(it) => it.fix_level(level, key),
            Self::Dynamic(it) => it.fix_level(level, key),
        }
    }

    fn supports_tail_enum(&self, first_enum_lvl: usize, count: usize) -> bool {
        match self {
            Self::W10(it) => it.supports_tail_enum(first_enum_lvl, count),
            Self::W19(it) => it.supports_tail_enum(first_enum_lvl, count),
            Self::W22(it) => it.supports_tail_enum(first_enum_lvl, count),
            Self::Dynamic(it) => it.supports_tail_enum(first_enum_lvl, count),
        }
    }

    #[inline]
    fn open_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        match self {
            Self::W10(it) => it.open_enum(first_enum_lvl, targets, ctx),
            Self::W19(it) => it.open_enum(first_enum_lvl, targets, ctx),
            Self::W22(it) => it.open_enum(first_enum_lvl, targets, ctx),
            Self::Dynamic(it) => it.open_enum(first_enum_lvl, targets, ctx),
        }
    }

    #[inline]
    fn next_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        match self {
            Self::W10(it) => it.next_enum(first_enum_lvl, targets, ctx),
            Self::W19(it) => it.next_enum(first_enum_lvl, targets, ctx),
            Self::W22(it) => it.next_enum(first_enum_lvl, targets, ctx),
            Self::Dynamic(it) => it.next_enum(first_enum_lvl, targets, ctx),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::W10(it) => it.describe(),
            Self::W19(it) => it.describe(),
            Self::W22(it) => it.describe(),
            Self::Dynamic(it) => it.describe(),
        }
    }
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
#[derive(Debug, Clone, Copy, Default)]
pub struct TrieColumn {
    pub record_pos: usize,
    pub width: usize, // 4 (LabelId/KeyId) or 6 (NodeId/EdgeId)
}

/// Per-level cursor state inside [`BptTrieIter`].
/// Level 0 owns a [`BptIter`], while levels `> 0` borrow their parent's pinned leaf with zero
/// `Arc`/`PageGuard` atomic clones and lazily upgrade to `Owned` only if a seek crosses a leaf.
#[derive(Clone)]
enum LevelCursor<const N: usize> {
    Empty,
    Borrowed {
        pos: usize,
        current_record: Record<N>,
        max: Record<N>,
    },
    Owned(BptIter<N>),
}

/// `TrieIter` adapter over a fixed-width prefix-compressed `BPlusTree<N>` using `BptIter::seek()`.
pub struct BptTrieIter<const N: usize> {
    bpt: BPlusTree<N>,
    description: String,
    prefix_bindings: Vec<PrefixBinding>,
    columns: [TrieColumn; MAX_TRIE_DEPTH],
    depth: usize,
    prefix_bytes: [u8; N],
    cursors: [LevelCursor<N>; MAX_TRIE_DEPTH],
    keys: [u64; MAX_TRIE_DEPTH],
    /// Cached initial level-0 `(iter, key)` for the current `reset(ctx)` prefix.
    /// Reused whenever `open_level(0)` is called repeatedly (e.g. a relation independent of outer vars).
    level0_cache: Option<Option<(BptIter<N>, u64)>>,
    /// Lightweight inline tail-enumeration state (avoids cloning `PageGuard` unless crossing a leaf).
    enum_pos: usize,
    enum_overflow: Option<BptIter<N>>,
}

impl<const N: usize> fmt::Debug for BptTrieIter<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(&format!("BptTrieIter<{}>", N))
            .field("description", &self.description)
            .field("columns", &&self.columns[..self.depth])
            .finish()
    }
}

impl<const N: usize> BptTrieIter<N> {
    pub fn new(
        bpt: BPlusTree<N>,
        description: impl Into<String>,
        prefix_bindings: Vec<PrefixBinding>,
        columns_vec: Vec<TrieColumn>,
    ) -> Self {
        let depth = columns_vec.len();
        assert!(
            depth <= MAX_TRIE_DEPTH,
            "BptTrieIter supports at most {} columns, got {}",
            MAX_TRIE_DEPTH,
            depth
        );
        let mut columns = [TrieColumn::default(); MAX_TRIE_DEPTH];
        columns[..depth].copy_from_slice(&columns_vec);
        Self {
            bpt,
            description: description.into(),
            prefix_bindings,
            columns,
            depth,
            prefix_bytes: [0u8; N],
            cursors: std::array::from_fn(|_| LevelCursor::Empty),
            keys: [0u64; MAX_TRIE_DEPTH],
            level0_cache: None,
            enum_pos: 0,
            enum_overflow: None,
        }
    }

    /// Walks up from `level - 1` to locate the nearest ancestor owning the pinned leaf `BptIter`.
    #[inline(always)]
    fn pinned_parent_iter(&self, level: usize) -> Option<&BptIter<N>> {
        let mut l = level;
        while l > 0 {
            l -= 1;
            if let LevelCursor::Owned(ref it) = self.cursors[l] {
                return Some(it);
            }
        }
        None
    }

    #[inline(always)]
    fn level_pos(&self, level: usize) -> Option<usize> {
        match &self.cursors[level] {
            LevelCursor::Empty => None,
            LevelCursor::Borrowed { pos, .. } => Some(*pos),
            LevelCursor::Owned(it) => Some(it.current_pos()),
        }
    }

    #[inline(always)]
    fn level_pos_and_record(&self, level: usize) -> Option<(usize, Record<N>)> {
        match &self.cursors[level] {
            LevelCursor::Empty => None,
            LevelCursor::Borrowed {
                pos,
                current_record,
                ..
            } => Some((*pos, *current_record)),
            LevelCursor::Owned(it) => Some((it.current_pos(), it.current_record())),
        }
    }

    #[inline]
    pub fn copy_level_from(&mut self, other: &Self, level: usize) {
        self.keys[level] = other.keys[level];
        match (&mut self.cursors[level], &other.cursors[level]) {
            (LevelCursor::Owned(dst), LevelCursor::Owned(src)) => {
                dst.copy_position_from(src);
            }
            (_, LevelCursor::Owned(src)) => {
                self.cursors[level] = LevelCursor::Owned(src.clone_position());
            }
            (_, src) => {
                self.cursors[level] = src.clone();
            }
        }
    }

    #[inline]
    fn seek_level_cached(
        &mut self,
        level: usize,
        target_key: u64,
        cache: &mut BptQueryCache<N>,
    ) -> Result<bool> {
        let col = self.columns[level];
        if target_key > Self::max_key_for_width(col.width) {
            self.cursors[level] = LevelCursor::Empty;
            return Ok(false);
        }

        let mut target_buf = self.prefix_bytes;
        target_buf[col.record_pos..].fill(0x00);
        Self::write_key(&mut target_buf, col, target_key);
        let target_rec = Record::new(target_buf);

        match &mut self.cursors[level] {
            LevelCursor::Empty => Ok(false),
            LevelCursor::Owned(iter) => {
                if let Some(rec) = iter.seek_and_peek_cached(&target_rec, cache)? {
                    self.keys[level] = Self::read_key(&rec, col);
                    Ok(true)
                } else {
                    self.cursors[level] = LevelCursor::Empty;
                    Ok(false)
                }
            }
            LevelCursor::Borrowed {
                pos,
                current_record,
                max,
            } => {
                if target_rec > *max {
                    self.cursors[level] = LevelCursor::Empty;
                    return Ok(false);
                }
                let cur_pos = *pos;
                let mut cur_rec = *current_record;
                let cur_max = *max;
                let Some(parent) = self.pinned_parent_iter(level) else {
                    self.cursors[level] = LevelCursor::Empty;
                    return Ok(false);
                };
                if parent.can_seek_in_leaf(&target_rec)
                    && let Some(idx) =
                        parent.seek_in_pinned_leaf(cur_pos, &target_rec, &mut cur_rec)
                {
                    if cur_rec <= cur_max {
                        self.keys[level] = Self::read_key(&cur_rec, col);
                        self.cursors[level] = LevelCursor::Borrowed {
                            pos: idx,
                            current_record: cur_rec,
                            max: cur_max,
                        };
                        return Ok(true);
                    } else {
                        self.cursors[level] = LevelCursor::Empty;
                        return Ok(false);
                    }
                }
                let mut owned = parent.clone_at_pos_with_max(cur_pos, cur_max);
                if let Some(rec) = owned.seek_and_peek_cached(&target_rec, cache)? {
                    self.keys[level] = Self::read_key(&rec, col);
                    self.cursors[level] = LevelCursor::Owned(owned);
                    Ok(true)
                } else {
                    self.cursors[level] = LevelCursor::Empty;
                    Ok(false)
                }
            }
        }
    }

    #[inline]
    fn next_level_cached(&mut self, level: usize, cache: &mut BptQueryCache<N>) -> Result<bool> {
        let col = self.columns[level];
        if col.record_pos + col.width == N {
            match &mut self.cursors[level] {
                LevelCursor::Owned(iter) => {
                    if let Some(rec) = iter.advance_and_peek_cached(cache)? {
                        self.keys[level] = Self::read_key(&rec, col);
                        Ok(true)
                    } else {
                        self.cursors[level] = LevelCursor::Empty;
                        Ok(false)
                    }
                }
                _ => self.next_level(level),
            }
        } else {
            let cur = self.keys[level];
            if cur >= Self::max_key_for_width(col.width) {
                self.cursors[level] = LevelCursor::Empty;
                return Ok(false);
            }
            self.seek_level_cached(level, cur + 1, cache)
        }
    }

    #[inline(always)]
    fn read_key(record: &Record<N>, col: TrieColumn) -> u64 {
        let p = col.record_pos;
        let b = record.as_bytes();
        match col.width {
            6 => {
                ((b[p] as u64) << 40)
                    | ((b[p + 1] as u64) << 32)
                    | ((b[p + 2] as u64) << 24)
                    | ((b[p + 3] as u64) << 16)
                    | ((b[p + 4] as u64) << 8)
                    | (b[p + 5] as u64)
            }
            4 => u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as u64,
            w => {
                let mut val = 0u64;
                for i in 0..w {
                    val = (val << 8) | (b[p + i] as u64);
                }
                val
            }
        }
    }

    #[inline(always)]
    fn write_key(buf: &mut [u8; N], col: TrieColumn, key: u64) {
        let p = col.record_pos;
        match col.width {
            6 => {
                buf[p] = ((key >> 40) & 0xFF) as u8;
                buf[p + 1] = ((key >> 32) & 0xFF) as u8;
                buf[p + 2] = ((key >> 24) & 0xFF) as u8;
                buf[p + 3] = ((key >> 16) & 0xFF) as u8;
                buf[p + 4] = ((key >> 8) & 0xFF) as u8;
                buf[p + 5] = (key & 0xFF) as u8;
            }
            4 => {
                buf[p..p + 4].copy_from_slice(&(key as u32).to_be_bytes());
            }
            w => {
                for i in 0..w {
                    let shift = (w - 1 - i) * 8;
                    buf[p + i] = ((key >> shift) & 0xFF) as u8;
                }
            }
        }
    }

    #[inline(always)]
    fn max_key_for_width(width: usize) -> u64 {
        match width {
            6 => (1u64 << 48) - 1,
            4 => u32::MAX as u64,
            w if w >= 8 => u64::MAX,
            w => (1u64 << (w * 8)) - 1,
        }
    }

    #[inline(always)]
    fn write_enum_targets(
        &self,
        rec: &Record<N>,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) {
        let dst = ctx.binding_id.as_mut_slice();
        let src = rec.as_bytes();
        for t in targets {
            let col = self.columns[t.col_level];
            dst[t.binding_id_pos..t.binding_id_pos + t.width]
                .copy_from_slice(&src[col.record_pos..col.record_pos + t.width]);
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
        for c in &mut self.cursors[..self.depth] {
            *c = LevelCursor::Empty;
        }
        self.level0_cache = None;
        self.enum_overflow = None;
        Ok(())
    }

    #[inline]
    fn open_level(&mut self, level: usize) -> Result<bool> {
        let col = self.columns[level];

        if level > 0 {
            // Zero-clone fast path: borrow parent's already-pinned leaf & slot directly!
            let Some((parent_pos, rec)) = self.level_pos_and_record(level - 1) else {
                self.cursors[level] = LevelCursor::Empty;
                return Ok(false);
            };
            let mut max = self.prefix_bytes;
            max[col.record_pos..].fill(0xFF);
            self.keys[level] = Self::read_key(&rec, col);
            self.cursors[level] = LevelCursor::Borrowed {
                pos: parent_pos,
                current_record: rec,
                max: Record::new(max),
            };
            return Ok(true);
        }

        // Level 0: reuse cached initial cursor for this `reset(ctx)` prefix when reopened
        if let Some(cached) = &self.level0_cache {
            if let Some((base_iter, key)) = cached {
                self.keys[0] = *key;
                if let LevelCursor::Owned(dst) = &mut self.cursors[0] {
                    dst.reset_from(base_iter);
                } else {
                    self.cursors[0] = LevelCursor::Owned(base_iter.clone_without_root());
                }
                return Ok(true);
            } else {
                self.cursors[0] = LevelCursor::Empty;
                return Ok(false);
            }
        }

        let mut min = self.prefix_bytes;
        let mut max = self.prefix_bytes;
        min[col.record_pos..].fill(0x00);
        max[col.record_pos..].fill(0xFF);

        let mut iter = self.bpt.get_range(&Record::new(min), &Record::new(max))?;
        if let Some(rec) = iter.peek()? {
            let key = Self::read_key(&rec, col);
            self.level0_cache = Some(Some((iter.clone_without_root(), key)));
            self.keys[0] = key;
            self.cursors[0] = LevelCursor::Owned(iter);
            Ok(true)
        } else {
            self.level0_cache = Some(None);
            self.cursors[0] = LevelCursor::Empty;
            Ok(false)
        }
    }

    #[inline]
    fn seek_level(&mut self, level: usize, target_key: u64) -> Result<bool> {
        let col = self.columns[level];
        if target_key > Self::max_key_for_width(col.width) {
            self.cursors[level] = LevelCursor::Empty;
            return Ok(false);
        }

        let mut target_buf = self.prefix_bytes;
        target_buf[col.record_pos..].fill(0x00);
        Self::write_key(&mut target_buf, col, target_key);
        let target_rec = Record::new(target_buf);

        match &mut self.cursors[level] {
            LevelCursor::Empty => Ok(false),
            LevelCursor::Owned(iter) => {
                if let Some(rec) = iter.seek_and_peek(&target_rec)? {
                    self.keys[level] = Self::read_key(&rec, col);
                    Ok(true)
                } else {
                    self.cursors[level] = LevelCursor::Empty;
                    Ok(false)
                }
            }
            LevelCursor::Borrowed {
                pos,
                current_record,
                max,
            } => {
                if target_rec > *max {
                    self.cursors[level] = LevelCursor::Empty;
                    return Ok(false);
                }
                let cur_pos = *pos;
                let mut cur_rec = *current_record;
                let cur_max = *max;
                let Some(parent) = self.pinned_parent_iter(level) else {
                    self.cursors[level] = LevelCursor::Empty;
                    return Ok(false);
                };
                if parent.can_seek_in_leaf(&target_rec)
                    && let Some(idx) =
                        parent.seek_in_pinned_leaf(cur_pos, &target_rec, &mut cur_rec)
                {
                    if cur_rec <= cur_max {
                        self.keys[level] = Self::read_key(&cur_rec, col);
                        self.cursors[level] = LevelCursor::Borrowed {
                            pos: idx,
                            current_record: cur_rec,
                            max: cur_max,
                        };
                        return Ok(true);
                    } else {
                        self.cursors[level] = LevelCursor::Empty;
                        return Ok(false);
                    }
                }
                // Cross-leaf upgrade: clone parent's cursor into an owned `BptIter` and seek
                let mut owned = parent.clone_at_pos_with_max(cur_pos, cur_max);
                if let Some(rec) = owned.seek_and_peek(&target_rec)? {
                    self.keys[level] = Self::read_key(&rec, col);
                    self.cursors[level] = LevelCursor::Owned(owned);
                    Ok(true)
                } else {
                    self.cursors[level] = LevelCursor::Empty;
                    Ok(false)
                }
            }
        }
    }

    #[inline]
    fn next_level(&mut self, level: usize) -> Result<bool> {
        let col = self.columns[level];
        // When `col` covers the trailing bytes of the record, all prefix bytes `0..col.record_pos`
        // are fixed and B+Tree keys are unique, so the next record in `[current, max]` is guaranteed
        // to have a strictly larger key at `level` — O(1) advance without seeking.
        if col.record_pos + col.width == N {
            match &mut self.cursors[level] {
                LevelCursor::Empty => Ok(false),
                LevelCursor::Owned(iter) => {
                    if let Some(rec) = iter.advance_and_peek()? {
                        self.keys[level] = Self::read_key(&rec, col);
                        Ok(true)
                    } else {
                        self.cursors[level] = LevelCursor::Empty;
                        Ok(false)
                    }
                }
                LevelCursor::Borrowed { pos, max, .. } => {
                    let next_pos = *pos + 1;
                    let cur_max = *max;
                    let Some(parent) = self.pinned_parent_iter(level) else {
                        self.cursors[level] = LevelCursor::Empty;
                        return Ok(false);
                    };
                    match parent.probe_in_leaf(next_pos, &cur_max) {
                        LeafSlotProbe::Record(rec) => {
                            self.keys[level] = Self::read_key(&rec, col);
                            self.cursors[level] = LevelCursor::Borrowed {
                                pos: next_pos,
                                current_record: rec,
                                max: cur_max,
                            };
                            Ok(true)
                        }
                        LeafSlotProbe::ExceededMax | LeafSlotProbe::EndOfTree => {
                            self.cursors[level] = LevelCursor::Empty;
                            Ok(false)
                        }
                        LeafSlotProbe::NeedNextLeaf => {
                            let mut owned = parent.clone_at_pos_with_max(next_pos, cur_max);
                            if let Some(rec) = owned.peek()? {
                                self.keys[level] = Self::read_key(&rec, col);
                                self.cursors[level] = LevelCursor::Owned(owned);
                                Ok(true)
                            } else {
                                self.cursors[level] = LevelCursor::Empty;
                                Ok(false)
                            }
                        }
                    }
                }
            }
        } else {
            let cur = self.keys[level];
            if cur >= Self::max_key_for_width(col.width) {
                self.cursors[level] = LevelCursor::Empty;
                return Ok(false);
            }
            self.seek_level(level, cur + 1)
        }
    }

    #[inline(always)]
    fn current_key(&self, level: usize) -> u64 {
        self.keys[level]
    }

    #[inline(always)]
    fn fix_level(&mut self, level: usize, key: u64) {
        let col = self.columns[level];
        Self::write_key(&mut self.prefix_bytes, col, key);
    }

    fn supports_tail_enum(&self, first_enum_lvl: usize, count: usize) -> bool {
        if count == 0 || first_enum_lvl + count != self.depth {
            return false;
        }
        let last = self.columns[self.depth - 1];
        last.record_pos + last.width == N
    }

    #[inline]
    fn open_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        if self.enum_overflow.is_some() {
            self.enum_overflow = None;
        }

        if first_enum_lvl > 0 {
            // Zero-clone, zero-lock fast path: parent is already at the exact first matching record
            if targets.is_empty() {
                let Some(parent_pos) = self.level_pos(first_enum_lvl - 1) else {
                    return Ok(false);
                };
                self.enum_pos = parent_pos;
            } else {
                let Some((parent_pos, rec)) = self.level_pos_and_record(first_enum_lvl - 1) else {
                    return Ok(false);
                };
                self.enum_pos = parent_pos;
                self.write_enum_targets(&rec, targets, ctx);
            }
            Ok(true)
        } else {
            if !self.open_level(0)? {
                return Ok(false);
            }
            let LevelCursor::Owned(iter) =
                std::mem::replace(&mut self.cursors[0], LevelCursor::Empty)
            else {
                return Ok(false);
            };
            if !targets.is_empty() {
                let rec = iter.current_record();
                self.write_enum_targets(&rec, targets, ctx);
            }
            self.enum_overflow = Some(iter);
            Ok(true)
        }
    }

    #[inline]
    fn next_enum(
        &mut self,
        first_enum_lvl: usize,
        targets: &[EnumVarTarget],
        ctx: &mut ExecutionContext,
    ) -> Result<bool> {
        if let Some(iter) = self.enum_overflow.as_mut() {
            if let Some(rec) = iter.advance_and_peek()? {
                if !targets.is_empty() {
                    self.write_enum_targets(&rec, targets, ctx);
                }
                return Ok(true);
            } else {
                self.enum_overflow = None;
                return Ok(false);
            }
        }

        let Some(parent) = self.pinned_parent_iter(first_enum_lvl) else {
            return Ok(false);
        };
        let next_pos = self.enum_pos + 1;
        let prefix_len = self.columns[first_enum_lvl].record_pos;
        let need_record = !targets.is_empty();
        match parent.probe_prefix_in_leaf(next_pos, &self.prefix_bytes, prefix_len, need_record) {
            LeafSlotProbe::Record(rec) => {
                self.enum_pos = next_pos;
                if need_record {
                    self.write_enum_targets(&rec, targets, ctx);
                }
                Ok(true)
            }
            LeafSlotProbe::ExceededMax | LeafSlotProbe::EndOfTree => Ok(false),
            LeafSlotProbe::NeedNextLeaf => {
                let mut max_buf = self.prefix_bytes;
                max_buf[prefix_len..].fill(0xFF);
                let mut overflow = parent.clone_at_pos_with_max(next_pos, Record::new(max_buf));
                if let Some(rec) = overflow.peek()? {
                    if need_record {
                        self.write_enum_targets(&rec, targets, ctx);
                    }
                    self.enum_overflow = Some(overflow);
                    Ok(true)
                } else {
                    Ok(false)
                }
            }
        }
    }

    fn describe(&self) -> String {
        self.description.clone()
    }
}

/// Union of single-level tries over the same index and column, differing only in fixed prefix
/// bytes: e.g. one property equality matching several stored encodings (`Int(5)`, `Double(5.0)`,
/// `Decimal(5)`). Keys are the sorted union of the children's keys.
#[derive(Debug)]
pub struct UnionTrieIter<const N: usize> {
    children: Vec<BptTrieIter<N>>,
    /// Children positioned on a key at level 0 (not exhausted).
    alive: Vec<bool>,
    current: u64,
}

impl<const N: usize> UnionTrieIter<N> {
    /// `children` must each expose exactly one free level.
    pub fn new(children: Vec<BptTrieIter<N>>) -> Self {
        assert!(
            children.iter().all(|c| c.depth == 1),
            "UnionTrieIter supports single-level children only"
        );
        let alive = vec![false; children.len()];
        Self {
            children,
            alive,
            current: 0,
        }
    }

    /// Sets `current` to the smallest key among live children; false if none is left.
    fn settle(&mut self) -> bool {
        let mut min: Option<u64> = None;
        for (c, &alive) in self.children.iter().zip(&self.alive) {
            if alive {
                let k = c.current_key(0);
                min = Some(min.map_or(k, |m: u64| m.min(k)));
            }
        }
        match min {
            Some(k) => {
                self.current = k;
                true
            }
            None => false,
        }
    }
}

impl<const N: usize> TrieIter for UnionTrieIter<N> {
    fn reset(&mut self, ctx: &ExecutionContext) -> Result<()> {
        for c in &mut self.children {
            c.reset(ctx)?;
        }
        Ok(())
    }

    fn open_level(&mut self, level: usize) -> Result<bool> {
        debug_assert_eq!(level, 0);
        for (c, alive) in self.children.iter_mut().zip(&mut self.alive) {
            *alive = c.open_level(level)?;
        }
        Ok(self.settle())
    }

    fn seek_level(&mut self, level: usize, target_key: u64) -> Result<bool> {
        for (c, alive) in self.children.iter_mut().zip(&mut self.alive) {
            if *alive && c.current_key(level) < target_key {
                *alive = c.seek_level(level, target_key)?;
            }
        }
        Ok(self.settle())
    }

    fn next_level(&mut self, level: usize) -> Result<bool> {
        let current = self.current;
        for (c, alive) in self.children.iter_mut().zip(&mut self.alive) {
            if *alive && c.current_key(level) == current {
                *alive = c.next_level(level)?;
            }
        }
        Ok(self.settle())
    }

    fn current_key(&self, level: usize) -> u64 {
        debug_assert_eq!(level, 0);
        self.current
    }

    fn fix_level(&mut self, level: usize, key: u64) {
        for c in &mut self.children {
            c.fix_level(level, key);
        }
    }

    fn describe(&self) -> String {
        let parts: Vec<String> = self.children.iter().map(|c| c.describe()).collect();
        format!("Union({})", parts.join(" | "))
    }
}

/// Follower participant at a [`LeapfrogLevel`] that scans the exact same `(BPlusTree, prefix, col)`
/// as `leader_iter_idx` at `iter_lvl`, so it can copy the leader's matched cursor in O(1) without
/// participating in `open_at_depth` / `leapfrog_search` / `leapfrog_next`.
#[derive(Debug, Clone, Copy)]
pub struct LeapfrogFollower {
    pub follower_iter_idx: usize,
    pub leader_iter_idx: usize,
    pub iter_lvl: usize,
}

/// One variable elimination level inside a [`LeapfrogJoin`].
#[derive(Debug, Clone)]
pub struct LeapfrogLevel {
    pub var: Var,
    /// Width in bytes written to `ctx.binding_id` (4 or 6).
    pub width: usize,
    /// Active participating `(trie_iter_index, trie_iter_level)` pairs intersecting on `var`.
    pub participants: Vec<(usize, usize)>,
    /// Identical-prefix followers synced from their leader upon each match at this level.
    pub followers: Vec<LeapfrogFollower>,
}

/// One trie's trailing single-participant enumeration group executed outside the join DFS.
#[derive(Debug, Clone)]
struct EnumGroup {
    iter_idx: usize,
    first_enum_lvl: usize,
    targets: Vec<EnumVarTarget>,
    /// Deepest join level `d` on which `iter_idx` participates (or `usize::MAX` if disconnected).
    dep_depth: usize,
    /// True once this unreferenced outer-depth group was verified to have exactly 1 matching
    /// record for the current prefix (skips repeated `open_enum` / `next_enum` across inner rows).
    known_singleton: bool,
    /// Tracks whether `next_enum` succeeded at least once since the last `open_enum`.
    enum_advanced: bool,
}

/// Worst-Case Optimal Join (Leapfrog Triejoin) operating directly on `BindingId` over
/// sorted B+Tree trie iterators with zero intermediate tuple materialization.
#[derive(Debug)]
pub struct LeapfrogJoin {
    iters: Vec<ConcreteTrieIter>,
    /// Shared per-query decoded leaf/dir caches for cross-leaf seeks across all tries.
    caches: LeapfrogCaches,
    /// Join (intersection) DFS levels.
    levels: Vec<LeapfrogLevel>,
    /// Trailing single-participant enumeration groups (e.g. anonymous edge IDs and leaf outputs).
    enum_groups: Vec<EnumGroup>,
    /// True if any `enum_groups` entry has `dep_depth + 1 < levels.len()` (eligible for singleton caching).
    has_outer_enums: bool,
    /// Metadata for all original levels (for `assign_nulls` and `explain`).
    all_vars: Vec<(Var, usize)>,
    /// Per-level sorted order of primary `(iter_idx, iter_lvl)` directly (eliminates double indirection)
    order: Vec<Vec<(usize, usize)>>,
    /// Number of primary participants per level (`participants[..primary_count[d]]`).
    /// Any trailing `participants[primary_count[d]..]` are dense `level == 0` probes deferred
    /// until all `>= 2` bound (`level > 0`) primary participants agree on a candidate key.
    primary_count: Vec<usize>,
    /// Whether deferred `level == 0` participants at depth `d` have been opened for the current prefix.
    deferred_opened: Vec<bool>,
    /// Per-level cursor `p` in `order[d]`
    cursor: Vec<usize>,
    /// Per-level current `max_key`
    max_key: Vec<u64>,
    /// Current DFS depth (`0..levels.len()`), or `None` when exhausted
    depth: Option<usize>,
    /// Whether the current depth needs initial open vs resume-advance
    need_open: bool,
    /// Whether we are currently iterating through `enum_groups` for the current join tuple
    in_enum: bool,
}

impl LeapfrogJoin {
    pub fn new(iters: Vec<Box<dyn TrieIter>>, levels: Vec<LeapfrogLevel>) -> Self {
        let concrete = iters.into_iter().map(ConcreteTrieIter::Dynamic).collect();
        Self::new_concrete(concrete, levels)
    }

    pub fn new_concrete(iters: Vec<ConcreteTrieIter>, levels: Vec<LeapfrogLevel>) -> Self {
        let all_vars: Vec<(Var, usize)> = levels.iter().map(|l| (l.var.clone(), l.width)).collect();

        // Find the longest trailing suffix of pure `m == 1` (no followers) levels that can be
        // executed as dedicated zero-clone `EnumGroup`s (leaving at least one level in `join_levels`).
        let mut split = levels.len();
        while split > 1
            && levels[split - 1].participants.len() == 1
            && levels[split - 1].followers.is_empty()
        {
            split -= 1;
        }

        let (join_levels, enum_groups) = if split < levels.len() {
            let mut groups: Vec<EnumGroup> = Vec::new();
            let mut valid = true;

            for lvl in &levels[split..] {
                let (iter_idx, iter_lvl) = lvl.participants[0];
                let target = EnumVarTarget {
                    col_level: iter_lvl,
                    binding_id_pos: lvl.var.binding_id_pos,
                    width: lvl.width,
                };
                if let Some(g) = groups.iter_mut().find(|g| g.iter_idx == iter_idx) {
                    if iter_lvl != g.first_enum_lvl + g.targets.len() {
                        valid = false;
                        break;
                    }
                    g.targets.push(target);
                } else {
                    groups.push(EnumGroup {
                        iter_idx,
                        first_enum_lvl: iter_lvl,
                        targets: vec![target],
                        dep_depth: usize::MAX,
                        known_singleton: false,
                        enum_advanced: false,
                    });
                }
            }

            if valid
                && groups.iter().all(|g| {
                    iters[g.iter_idx].supports_tail_enum(g.first_enum_lvl, g.targets.len())
                })
            {
                let join_lvls = levels[..split].to_vec();
                for g in &mut groups {
                    let mut dep = usize::MAX;
                    for (d, jl) in join_lvls.iter().enumerate() {
                        if jl.participants.iter().any(|&(idx, _)| idx == g.iter_idx)
                            || jl
                                .followers
                                .iter()
                                .any(|f| f.follower_iter_idx == g.iter_idx)
                        {
                            dep = d;
                        }
                    }
                    g.dep_depth = dep;
                }
                (join_lvls, groups)
            } else {
                (levels, Vec::new())
            }
        } else {
            (levels, Vec::new())
        };

        let num_levels = join_levels.len();
        let has_outer_enums = enum_groups
            .iter()
            .any(|g| g.first_enum_lvl > 0 && g.dep_depth + 1 < num_levels);
        let primary_count: Vec<usize> = join_levels
            .iter()
            .map(|l| {
                let parts = &l.participants;
                let first_lvl0 = parts
                    .iter()
                    .position(|&(_, lvl)| lvl == 0)
                    .unwrap_or(parts.len());
                if first_lvl0 >= 2
                    && first_lvl0 < parts.len()
                    && parts[first_lvl0..].iter().all(|&(_, lvl)| lvl == 0)
                {
                    first_lvl0
                } else {
                    parts.len()
                }
            })
            .collect();
        let order = join_levels
            .iter()
            .zip(&primary_count)
            .map(|(l, &pc)| l.participants[..pc].to_vec())
            .collect();
        Self {
            iters,
            caches: LeapfrogCaches::empty(),
            levels: join_levels,
            enum_groups,
            has_outer_enums,
            all_vars,
            order,
            primary_count,
            deferred_opened: vec![false; num_levels],
            cursor: vec![0; num_levels],
            max_key: vec![0; num_levels],
            depth: None,
            need_open: true,
            in_enum: false,
        }
    }

    /// Prunes unreferenced anonymous enumeration targets from `enum_groups` so unused anonymous
    /// edge variables skip `BindingId` writes while still counting parallel edges for exact multiplicity.
    pub fn prune_unreferenced_enum_targets(
        &mut self,
        referenced_anon: &std::collections::HashSet<Var>,
    ) {
        // Build a map from `binding_id_pos` -> whether that var is needed
        let needed_positions: std::collections::HashSet<usize> = self
            .all_vars
            .iter()
            .filter(|(v, _)| !v.is_anonymous() || referenced_anon.contains(v))
            .map(|(v, _)| v.binding_id_pos)
            .collect();
        for g in &mut self.enum_groups {
            g.targets
                .retain(|t| needed_positions.contains(&t.binding_id_pos));
        }
    }

    #[inline(always)]
    fn write_key_to_binding_id(
        ctx: &mut ExecutionContext,
        binding_id_pos: usize,
        width: usize,
        key: u64,
    ) {
        match width {
            4 => ctx.binding_id.write4(binding_id_pos, key as u32),
            6 => ctx.binding_id.write6(binding_id_pos, key),
            _ => unreachable!("Leapfrog variable width must be 4 or 6 bytes"),
        }
    }

    /// Opens all primary participating iterators at `d` and sorts `self.order[d]` by initial key.
    /// Deferred dense `level == 0` participants (`participants[primary_count[d]..]`) are opened
    /// lazily only if the bound `primary` participants actually find a common candidate key.
    /// Returns `Ok(false)` if any primary participant is empty.
    #[inline]
    fn open_at_depth(&mut self, d: usize) -> Result<bool> {
        let m = self.primary_count[d];
        let parts = &self.levels[d].participants[..m];
        self.deferred_opened[d] = false;

        if m == 2 {
            let p0 = parts[0];
            let p1 = parts[1];
            if !self.iters[p0.0].open_level(p0.1)? {
                return Ok(false);
            }
            if !self.iters[p1.0].open_level(p1.1)? {
                return Ok(false);
            }
            let k0 = self.iters[p0.0].current_key(p0.1);
            let k1 = self.iters[p1.0].current_key(p1.1);
            let order = &mut self.order[d];
            if k0 <= k1 {
                order[0] = p0;
                order[1] = p1;
                self.max_key[d] = k1;
            } else {
                order[0] = p1;
                order[1] = p0;
                self.max_key[d] = k0;
            }
            self.cursor[d] = 0;
            return Ok(true);
        }

        if m == 1 {
            let p0 = parts[0];
            if !self.iters[p0.0].open_level(p0.1)? {
                return Ok(false);
            }
            self.order[d][0] = p0;
            self.max_key[d] = self.iters[p0.0].current_key(p0.1);
            self.cursor[d] = 0;
            return Ok(true);
        }

        for &(iter_idx, iter_lvl) in parts {
            if !self.iters[iter_idx].open_level(iter_lvl)? {
                return Ok(false);
            }
        }

        // Insertion sort directly on `(iter_idx, iter_lvl)` caching keys (typical `m` is 3..6)
        let order = &mut self.order[d];
        order.copy_from_slice(parts);
        let mut keys_buf = [0u64; 16];
        if m <= 16 {
            for (i, &(idx, lvl)) in order.iter().enumerate() {
                keys_buf[i] = self.iters[idx].current_key(lvl);
            }
            for i in 1..m {
                let k = keys_buf[i];
                let pair = order[i];
                let mut j = i;
                while j > 0 && keys_buf[j - 1] > k {
                    keys_buf[j] = keys_buf[j - 1];
                    order[j] = order[j - 1];
                    j -= 1;
                }
                keys_buf[j] = k;
                order[j] = pair;
            }
            self.max_key[d] = keys_buf[m - 1];
        } else {
            order.sort_by_key(|&(idx, lvl)| self.iters[idx].current_key(lvl));
            let last = order[m - 1];
            self.max_key[d] = self.iters[last.0].current_key(last.1);
        }
        self.cursor[d] = 0;
        Ok(true)
    }

    /// Runs Leapfrog search over the primary participants (`order[d]`) at depth `d`.
    #[inline]
    fn leapfrog_search_primary(&mut self, d: usize, ctx: &ExecutionContext) -> Result<Option<u64>> {
        let order = &self.order[d];
        let m = order.len();
        if m == 1 {
            let (iter_idx, iter_lvl) = order[0];
            return Ok(Some(self.iters[iter_idx].current_key(iter_lvl)));
        }

        // Specialized 2-way ping-pong fast path (no modulo/array indexing inside the loop)
        if m == 2 {
            let p = self.cursor[d];
            let mut cur = order[p];
            let mut other = order[1 - p];
            let mut cur_idx = p;
            let mut max_k = self.max_key[d];
            let mut steps = 0u32;

            loop {
                let k = self.iters[cur.0].current_key(cur.1);
                if k == max_k {
                    self.cursor[d] = cur_idx;
                    self.max_key[d] = max_k;
                    return Ok(Some(k));
                }
                if (steps & 1023) == 1023 {
                    ctx.check_interrupted()?;
                }
                steps = steps.wrapping_add(1);

                if !self.iters[cur.0].seek_level(cur.1, max_k, &mut self.caches)? {
                    return Ok(None);
                }
                max_k = self.iters[cur.0].current_key(cur.1);
                std::mem::swap(&mut cur, &mut other);
                cur_idx ^= 1;
            }
        }

        let mut p = self.cursor[d];
        let mut max_k = self.max_key[d];
        let mut steps = 0u32;

        loop {
            let (iter_idx, iter_lvl) = order[p];
            let k = self.iters[iter_idx].current_key(iter_lvl);
            if k == max_k {
                self.cursor[d] = p;
                self.max_key[d] = max_k;
                return Ok(Some(k));
            }
            if (steps & 1023) == 1023 {
                ctx.check_interrupted()?;
            }
            steps = steps.wrapping_add(1);

            if !self.iters[iter_idx].seek_level(iter_lvl, max_k, &mut self.caches)? {
                return Ok(None);
            }
            max_k = self.iters[iter_idx].current_key(iter_lvl);
            p += 1;
            if p == m {
                p = 0;
            }
        }
    }

    /// Runs Leapfrog search at depth `d` from the current `(cursor[d], max_key[d])` state.
    /// When `primary_count[d] < participants.len()`, intersects the bound `primary` participants
    /// first and probes dense `level == 0` deferred participants only on agreed candidate keys
    /// (propagating any deferred skip back to `primary` to preserve worst-case optimality).
    #[inline]
    fn leapfrog_search(&mut self, d: usize, ctx: &ExecutionContext) -> Result<Option<u64>> {
        let pc = self.primary_count[d];
        let total = self.levels[d].participants.len();
        if pc == total {
            return self.leapfrog_search_primary(d, ctx);
        }

        loop {
            let Some(cand) = self.leapfrog_search_primary(d, ctx)? else {
                return Ok(None);
            };

            if !self.deferred_opened[d] {
                for i in pc..total {
                    let (iter_idx, iter_lvl) = self.levels[d].participants[i];
                    if !self.iters[iter_idx].open_level(iter_lvl)? {
                        return Ok(None);
                    }
                }
                self.deferred_opened[d] = true;
            }

            let mut jump_to = cand;
            for i in pc..total {
                let (iter_idx, iter_lvl) = self.levels[d].participants[i];
                let k = self.iters[iter_idx].current_key(iter_lvl);
                if k < jump_to {
                    if !self.iters[iter_idx].seek_level(iter_lvl, jump_to, &mut self.caches)? {
                        return Ok(None);
                    }
                    let new_k = self.iters[iter_idx].current_key(iter_lvl);
                    if new_k > jump_to {
                        jump_to = new_k;
                    }
                } else if k > jump_to {
                    jump_to = k;
                }
            }

            if jump_to == cand {
                return Ok(Some(cand));
            }

            // Deferred participant skipped past `cand`; seek primary participants to `>= jump_to`
            self.max_key[d] = jump_to;
            self.cursor[d] = 0;
        }
    }

    /// Advances past the last matched key at depth `d` and runs Leapfrog search for the next match.
    ///
    /// Because all primary participants are positioned at the same matched key `k*` upon entry,
    /// advancing participant `0` (ordered by ascending estimated cardinality in `LeapfrogOptimizer`)
    /// maximizes the jump stride and skips the maximum number of keys in denser participants.
    #[inline]
    fn leapfrog_next(&mut self, d: usize, ctx: &ExecutionContext) -> Result<Option<u64>> {
        let m = self.primary_count[d];
        let parts = &self.levels[d].participants[..m];
        let (iter_idx, iter_lvl) = parts[0];

        if !self.iters[iter_idx].next_level(iter_lvl, &mut self.caches)? {
            return Ok(None);
        }
        let next_k = self.iters[iter_idx].current_key(iter_lvl);
        if m == 1 {
            return Ok(Some(next_k));
        }

        // All other primary participants `1..m` remain at `k* < next_k`, so placing `parts[0]` at
        // the end establishes the circular sorted invariant with `cursor[d] = 0` and `max_key[d] = next_k`.
        let order = &mut self.order[d];
        order[..(m - 1)].copy_from_slice(&parts[1..m]);
        order[m - 1] = parts[0];
        self.max_key[d] = next_k;
        self.cursor[d] = 0;
        self.leapfrog_search(d, ctx)
    }

    #[inline]
    fn sync_follower_cursor(
        iters: &mut [ConcreteTrieIter],
        leader_idx: usize,
        follower_idx: usize,
        lvl: usize,
    ) {
        debug_assert_ne!(leader_idx, follower_idx);
        let (leader, follower) = if leader_idx < follower_idx {
            let (left, right) = iters.split_at_mut(follower_idx);
            (&left[leader_idx], &mut right[0])
        } else {
            let (left, right) = iters.split_at_mut(leader_idx);
            (&right[0], &mut left[follower_idx])
        };
        match (leader, follower) {
            (ConcreteTrieIter::W10(l), ConcreteTrieIter::W10(f)) => f.copy_level_from(l, lvl),
            (ConcreteTrieIter::W19(l), ConcreteTrieIter::W19(f)) => f.copy_level_from(l, lvl),
            (ConcreteTrieIter::W22(l), ConcreteTrieIter::W22(f)) => f.copy_level_from(l, lvl),
            _ => unreachable!("Follower and leader must share the exact same B+Tree width"),
        }
    }

    /// Opens all trailing `enum_groups` for the current matched join tuple.
    #[inline]
    fn open_all_enums(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        for g in &mut self.enum_groups {
            if g.known_singleton {
                continue;
            }
            g.enum_advanced = false;
            if !self.iters[g.iter_idx].open_enum(g.first_enum_lvl, &g.targets, ctx)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Advances the nested odometer over `enum_groups`. Returns `Ok(true)` if another
    /// enumeration combination exists for the current join tuple, `Ok(false)` when exhausted.
    #[inline]
    fn advance_enums(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        let n = self.enum_groups.len();
        let num_levels = self.levels.len();
        for g_idx in (0..n).rev() {
            if self.enum_groups[g_idx].known_singleton {
                continue;
            }
            let iter_idx = self.enum_groups[g_idx].iter_idx;
            let first_enum_lvl = self.enum_groups[g_idx].first_enum_lvl;
            if self.iters[iter_idx].next_enum(
                first_enum_lvl,
                &self.enum_groups[g_idx].targets,
                ctx,
            )? {
                self.enum_groups[g_idx].enum_advanced = true;
                for reopen_idx in (g_idx + 1)..n {
                    if self.enum_groups[reopen_idx].known_singleton {
                        continue;
                    }
                    self.enum_groups[reopen_idx].enum_advanced = false;
                    let rg_iter = self.enum_groups[reopen_idx].iter_idx;
                    let rg_lvl = self.enum_groups[reopen_idx].first_enum_lvl;
                    if !self.iters[rg_iter].open_enum(
                        rg_lvl,
                        &self.enum_groups[reopen_idx].targets,
                        ctx,
                    )? {
                        return Ok(false);
                    }
                }
                return Ok(true);
            } else {
                let g = &mut self.enum_groups[g_idx];
                if !g.enum_advanced
                    && g.targets.is_empty()
                    && g.first_enum_lvl > 0
                    && g.dep_depth + 1 < num_levels
                {
                    g.known_singleton = true;
                }
            }
        }
        Ok(false)
    }
}

impl BindingIdIter for LeapfrogJoin {
    fn begin(&mut self, ctx: &mut ExecutionContext) -> Result<()> {
        ctx.check_interrupted()?;
        self.caches
            .reset_for(&self.iters, ctx.catalog.buffer_manager.page_pool_size());
        for it in &mut self.iters {
            it.reset(ctx)?;
        }
        for g in &mut self.enum_groups {
            g.known_singleton = false;
            g.enum_advanced = false;
        }
        self.in_enum = false;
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

        // Fast path: continue enumerating trailing enum groups for the current join tuple
        if self.in_enum {
            if self.advance_enums(ctx)? {
                return Ok(true);
            }
            self.in_enum = false;
            self.depth = Some(num_levels - 1);
            self.need_open = false;
        }

        let mut outer_steps = 0u32;
        loop {
            let Some(d) = self.depth else {
                return Ok(false);
            };
            if (outer_steps & 255) == 0 {
                ctx.check_interrupted()?;
            }
            outer_steps = outer_steps.wrapping_add(1);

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
                // Fix matched key on all active participants and sync identical-prefix followers
                for &(iter_idx, iter_lvl) in &self.levels[d].participants {
                    self.iters[iter_idx].fix_level(iter_lvl, key);
                }
                for f in &self.levels[d].followers {
                    Self::sync_follower_cursor(
                        &mut self.iters,
                        f.leader_iter_idx,
                        f.follower_iter_idx,
                        f.iter_lvl,
                    );
                    self.iters[f.follower_iter_idx].fix_level(f.iter_lvl, key);
                }
                let binding_id_pos = self.levels[d].var.binding_id_pos;
                let width = self.levels[d].width;
                Self::write_key_to_binding_id(ctx, binding_id_pos, width, key);

                if d + 1 == num_levels {
                    if self.enum_groups.is_empty() {
                        // Yield complete tuple; next call resumes by advancing at leaf level
                        self.depth = Some(d);
                        self.need_open = false;
                        return Ok(true);
                    } else if self.open_all_enums(ctx)? {
                        self.in_enum = true;
                        return Ok(true);
                    } else {
                        // Disconnected empty enum group -> advance join leaf
                        self.depth = Some(d);
                        self.need_open = false;
                    }
                } else {
                    if self.has_outer_enums {
                        for g in &mut self.enum_groups {
                            if g.dep_depth >= d {
                                g.known_singleton = false;
                            }
                        }
                    }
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
        for (var, width) in &self.all_vars {
            ctx.binding_id.fill_zeros(var.binding_id_pos, *width);
        }
    }

    fn explain(&self) -> PlanNode {
        let vars: Vec<String> = self
            .all_vars
            .iter()
            .map(|(v, _)| format!("{}", v))
            .collect();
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
