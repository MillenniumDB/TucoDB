use crate::query::executor::binding_id_iter::paths::FxHashSet;

/// Maximum dense bitset size: 16M bits = 2 MiB.
const MAX_BITSET_BITS: usize = 16_777_216;

/// Keep tiny probes (short 1–3 hop BFS checks/joins) in an L1-resident `FxHashSet` and promote
/// to a dense 1-bit-per-state bitset once a traversal crosses this threshold.
const PROMOTE_THRESHOLD: usize = 256;

/// Flat 1-bit-per-index bitset with sparse dirty-word clearing (`O(visited)` on small probes,
/// SIMD `fill(0)` on large traversals).
#[derive(Debug)]
struct DirtyBitSet {
    words: Vec<u64>,
    dirty: Vec<u32>,
    dirty_limit: usize,
    dirty_overflow: bool,
}

impl DirtyBitSet {
    fn new(num_bits: usize) -> Self {
        let num_words = num_bits.div_ceil(64).max(1);
        let dirty_limit = (num_words / 8).max(64);
        Self {
            words: vec![0u64; num_words],
            dirty: Vec::new(),
            dirty_limit,
            dirty_overflow: false,
        }
    }

    #[inline]
    fn contains(&self, bit: usize) -> bool {
        let w = bit >> 6;
        (self.words[w] & (1u64 << (bit & 63))) != 0
    }

    #[inline]
    fn insert(&mut self, bit: usize) -> bool {
        let w = bit >> 6;
        let mask = 1u64 << (bit & 63);
        let old = self.words[w];
        if (old & mask) != 0 {
            return false;
        }
        if old == 0 && !self.dirty_overflow {
            if self.dirty.len() < self.dirty_limit {
                self.dirty.push(w as u32);
            } else {
                self.dirty.clear();
                self.dirty_overflow = true;
            }
        }
        self.words[w] = old | mask;
        true
    }

    fn clear(&mut self) {
        if self.dirty_overflow {
            self.words.fill(0);
            self.dirty_overflow = false;
        } else {
            for &w in &self.dirty {
                self.words[w as usize] = 0;
            }
            self.dirty.clear();
        }
    }

    fn for_each_set_bit(&self, mut f: impl FnMut(usize)) {
        if !self.dirty_overflow {
            for &w in &self.dirty {
                let mut word = self.words[w as usize];
                let base = (w as usize) << 6;
                while word != 0 {
                    let tz = word.trailing_zeros() as usize;
                    f(base + tz);
                    word &= word - 1;
                }
            }
        } else {
            for (w, &raw) in self.words.iter().enumerate() {
                let mut word = raw;
                let base = w << 6;
                while word != 0 {
                    let tz = word.trailing_zeros() as usize;
                    f(base + tz);
                    word &= word - 1;
                }
            }
        }
    }
}

/// Adaptive visited set for `u64` node IDs (used by single-label transitive closure and
/// `reached_final`). Starts as a lightweight `FxHashSet<u64>`, promotes to a 1-bit-per-node
/// `DirtyBitSet` when a search exceeds `PROMOTE_THRESHOLD` nodes and `node_upper_bound <= 16M`,
/// and falls back safely if an out-of-range node ID ever appears.
#[derive(Debug)]
pub(crate) struct NodeVisitedSet {
    upper_bound: u64,
    repr: NodeSetRepr,
}

#[derive(Debug)]
enum NodeSetRepr {
    Small(FxHashSet<u64>),
    Dense(DirtyBitSet),
    LargeHash(FxHashSet<u64>),
}

impl NodeVisitedSet {
    pub fn new(upper_bound: u64) -> Self {
        Self {
            upper_bound,
            repr: NodeSetRepr::Small(FxHashSet::default()),
        }
    }

    /// Clears all entries while retaining allocated storage and refreshing `upper_bound`.
    pub fn reset(&mut self, upper_bound: u64) {
        match &mut self.repr {
            NodeSetRepr::Small(set) => {
                set.clear();
                self.upper_bound = upper_bound;
            }
            NodeSetRepr::Dense(bs) => {
                if upper_bound <= self.upper_bound {
                    bs.clear();
                } else if (upper_bound as usize) <= MAX_BITSET_BITS {
                    *bs = DirtyBitSet::new(upper_bound as usize);
                    self.upper_bound = upper_bound;
                } else {
                    self.repr = NodeSetRepr::LargeHash(FxHashSet::default());
                    self.upper_bound = upper_bound;
                }
            }
            NodeSetRepr::LargeHash(set) => {
                set.clear();
                self.upper_bound = upper_bound;
            }
        }
    }

    #[inline]
    pub fn contains(&self, node_id: u64) -> bool {
        match &self.repr {
            NodeSetRepr::Small(set) | NodeSetRepr::LargeHash(set) => set.contains(&node_id),
            NodeSetRepr::Dense(bs) => node_id < self.upper_bound && bs.contains(node_id as usize),
        }
    }

    #[inline]
    pub fn insert(&mut self, node_id: u64) -> bool {
        match &mut self.repr {
            NodeSetRepr::Dense(bs) => {
                if node_id < self.upper_bound {
                    return bs.insert(node_id as usize);
                }
                // Defensive fallback if a node ID exceeds the cached upper bound.
                self.demote_to_hash(node_id)
            }
            NodeSetRepr::LargeHash(set) => set.insert(node_id),
            NodeSetRepr::Small(set) => {
                if !set.insert(node_id) {
                    return false;
                }
                if set.len() >= PROMOTE_THRESHOLD {
                    self.try_promote();
                }
                true
            }
        }
    }

    #[cold]
    fn try_promote(&mut self) {
        if self.upper_bound == 0 || self.upper_bound as usize > MAX_BITSET_BITS {
            let old = match std::mem::replace(
                &mut self.repr,
                NodeSetRepr::LargeHash(FxHashSet::default()),
            ) {
                NodeSetRepr::Small(s) => s,
                _ => unreachable!(),
            };
            self.repr = NodeSetRepr::LargeHash(old);
            return;
        }
        let NodeSetRepr::Small(set) = &self.repr else {
            return;
        };
        if set.iter().any(|&id| id >= self.upper_bound) {
            return;
        }
        let mut bs = DirtyBitSet::new(self.upper_bound as usize);
        for &id in set {
            bs.insert(id as usize);
        }
        self.repr = NodeSetRepr::Dense(bs);
    }

    #[cold]
    fn demote_to_hash(&mut self, new_node_id: u64) -> bool {
        let mut set = FxHashSet::default();
        if let NodeSetRepr::Dense(bs) = &self.repr {
            bs.for_each_set_bit(|bit| {
                set.insert(bit as u64);
            });
        }
        let inserted = set.insert(new_node_id);
        self.repr = NodeSetRepr::LargeHash(set);
        inserted
    }
}

/// Adaptive visited set for `(node_id, dfa_state)` product-graph states.
///
/// Starts in an L1-resident `FxHashSet<(u64, u32)>`, promotes to a flat 1-bit-per-state
/// `DirtyBitSet` indexed by `node_id * num_states + dfa_state` once insertions reach
/// `PROMOTE_THRESHOLD` (if `upper_bound * num_states <= 16M` bits), and clears in `O(dirty)` on
/// subsequent `reset()` calls.
#[derive(Debug)]
pub(crate) struct ProductVisitedSet {
    upper_bound: u64,
    num_states: u64,
    repr: ProductSetRepr,
}

#[derive(Debug)]
enum ProductSetRepr {
    Small(FxHashSet<(u64, u32)>),
    Dense(DirtyBitSet),
    LargeHash(FxHashSet<(u64, u32)>),
}

impl ProductVisitedSet {
    pub fn new(upper_bound: u64, num_states: u32) -> Self {
        Self {
            upper_bound,
            num_states: (num_states as u64).max(1),
            repr: ProductSetRepr::Small(FxHashSet::default()),
        }
    }

    pub fn reset(&mut self, upper_bound: u64) {
        match &mut self.repr {
            ProductSetRepr::Small(set) => {
                set.clear();
                self.upper_bound = upper_bound;
            }
            ProductSetRepr::Dense(bs) => {
                if upper_bound <= self.upper_bound {
                    bs.clear();
                } else if upper_bound
                    .checked_mul(self.num_states)
                    .is_some_and(|bits| (bits as usize) <= MAX_BITSET_BITS)
                {
                    *bs = DirtyBitSet::new((upper_bound * self.num_states) as usize);
                    self.upper_bound = upper_bound;
                } else {
                    self.repr = ProductSetRepr::LargeHash(FxHashSet::default());
                    self.upper_bound = upper_bound;
                }
            }
            ProductSetRepr::LargeHash(set) => {
                set.clear();
                self.upper_bound = upper_bound;
            }
        }
    }

    #[inline]
    pub fn contains(&self, key: (u64, u32)) -> bool {
        match &self.repr {
            ProductSetRepr::Small(set) | ProductSetRepr::LargeHash(set) => set.contains(&key),
            ProductSetRepr::Dense(bs) => {
                let (nid, st) = key;
                nid < self.upper_bound
                    && (st as u64) < self.num_states
                    && bs.contains((nid * self.num_states + st as u64) as usize)
            }
        }
    }

    #[inline]
    pub fn insert(&mut self, key: (u64, u32)) -> bool {
        match &mut self.repr {
            ProductSetRepr::Dense(bs) => {
                let (nid, st) = key;
                if nid < self.upper_bound && (st as u64) < self.num_states {
                    return bs.insert((nid * self.num_states + st as u64) as usize);
                }
                self.demote_to_hash(key)
            }
            ProductSetRepr::LargeHash(set) => set.insert(key),
            ProductSetRepr::Small(set) => {
                if !set.insert(key) {
                    return false;
                }
                if set.len() >= PROMOTE_THRESHOLD {
                    self.try_promote();
                }
                true
            }
        }
    }

    #[cold]
    fn try_promote(&mut self) {
        let Some(total_bits) = self.upper_bound.checked_mul(self.num_states) else {
            self.switch_small_to_large();
            return;
        };
        if total_bits == 0 || total_bits as usize > MAX_BITSET_BITS {
            self.switch_small_to_large();
            return;
        }
        let ProductSetRepr::Small(set) = &self.repr else {
            return;
        };
        if set
            .iter()
            .any(|&(nid, st)| nid >= self.upper_bound || (st as u64) >= self.num_states)
        {
            return;
        }
        let mut bs = DirtyBitSet::new(total_bits as usize);
        for &(nid, st) in set {
            bs.insert((nid * self.num_states + st as u64) as usize);
        }
        self.repr = ProductSetRepr::Dense(bs);
    }

    fn switch_small_to_large(&mut self) {
        let old = match std::mem::replace(
            &mut self.repr,
            ProductSetRepr::LargeHash(FxHashSet::default()),
        ) {
            ProductSetRepr::Small(s) => s,
            _ => unreachable!(),
        };
        self.repr = ProductSetRepr::LargeHash(old);
    }

    #[cold]
    fn demote_to_hash(&mut self, new_key: (u64, u32)) -> bool {
        let mut set = FxHashSet::default();
        let q = self.num_states;
        if let ProductSetRepr::Dense(bs) = &self.repr {
            bs.for_each_set_bit(|bit| {
                let b = bit as u64;
                set.insert((b / q, (b % q) as u32));
            });
        }
        let inserted = set.insert(new_key);
        self.repr = ProductSetRepr::LargeHash(set);
        inserted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_node_visited_set_promotion_reset_and_overflow_fallback() {
        let mut set = NodeVisitedSet::new(1000);
        for i in 0..400u64 {
            assert!(set.insert(i));
            assert!(!set.insert(i));
        }
        assert!(matches!(set.repr, NodeSetRepr::Dense(_)));
        for i in 0..400u64 {
            assert!(set.contains(i));
        }
        assert!(!set.contains(400));

        // Reset clears sparse dirty words cleanly
        set.reset(1000);
        assert!(matches!(set.repr, NodeSetRepr::Dense(_)));
        assert!(!set.contains(0));
        assert!(!set.contains(399));
        assert!(set.insert(42));
        assert!(set.contains(42));

        // Out-of-bounds node ID gracefully demotes without panicking or losing state
        assert!(set.insert(5000));
        assert!(matches!(set.repr, NodeSetRepr::LargeHash(_)));
        assert!(set.contains(42));
        assert!(set.contains(5000));
    }

    #[test]
    fn test_product_visited_set_promotion_dirty_overflow_and_reset() {
        let mut set = ProductVisitedSet::new(500, 3);
        for n in 0..300u64 {
            assert!(set.insert((n, (n % 3) as u32)));
        }
        assert!(matches!(set.repr, ProductSetRepr::Dense(_)));
        for n in 0..300u64 {
            assert!(set.contains((n, (n % 3) as u32)));
            assert!(!set.contains((n, ((n + 1) % 3) as u32)));
        }

        set.reset(500);
        for n in 0..300u64 {
            assert!(!set.contains((n, (n % 3) as u32)));
        }

        // Out-of-bounds node demotes cleanly
        assert!(set.insert((10, 1)));
        assert!(set.insert((999, 2)));
        assert!(matches!(set.repr, ProductSetRepr::LargeHash(_)));
        assert!(set.contains((10, 1)));
        assert!(set.contains((999, 2)));
    }
}
