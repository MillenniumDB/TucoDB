# Leapfrog Triejoin in `tucodb`: Architecture, Algorithms & Implementation Guide

This document is an engineering deep dive into the **Leapfrog Triejoin** (Worst-Case Optimal Join, Veldhuizen 2014) implementation in `tucodb`. It is written for database developers working on storage, query planning, or execution internals and covers:

1. End-to-end architecture and source map
2. Storage & B+Tree seeking primitives (compressed branchless search, per-query caching, 3-tier seek)
3. The devirtualized multi-level trie adapter (`BptTrieIter<N>`, zero-clone cursor borrowing, follower sync)
4. The join execution engine (`LeapfrogJoin`, two-stage bound-first probing, tail enumeration, correctness proofs)
5. The cardinality-aware planner (`LeapfrogOptimizer`)
6. A concrete end-to-end execution trace on a 4-clique query
7. Design comparison with MillenniumDB, benchmark takeaways, and future work

---

## 1. Why Leapfrog Triejoin & System Overview

Traditional pairwise join plans (such as `IndexNestedLoopJoin`) evaluate one relation at a time, which can materialize asymptotically larger intermediate results than the final output on cyclic graph patterns. On a triangle `(?a)-[:E]->(?b), (?b)-[:E]->(?c), (?a)-[:E]->(?c)` over $M$ edges, pairwise joins can explore $\Theta(M^2)$ open wedges before filtering by the closing edge, whereas the AGM worst-case output bound is $O(M^{3/2})$.

**Leapfrog Triejoin** eliminates one **variable** at a time instead of one **relation** at a time. At every variable depth $d$, all relations referencing variable $x_d$ intersect their sorted B+Tree ranges simultaneously using logarithmic `seek` jumps, achieving $\tilde{O}(\text{AGM}(Q))$ time with **zero intermediate tuple materialization**.

### Layered Architecture

```text
+------------------------------------------------------------------------------+
|  Layer 4: Query Planner  (src/query/optimizer/)                              |
|  - Optimizer::optimize_with_params -> collect_referenced_anon_vars()         |
|  - LeapfrogOptimizer::try_build()                                            |
|      * Cardinality estimation (CatalogStats + BPlusTree::estimate_records)   |
|      * Connected cardinality-aware variable elimination ordering             |
|      * Zero-alloc B+Tree permutation matching across 11 index layouts        |
|      * Identical-prefix leader / follower deduplication                      |
+------------------------------------------------------------------------------+
                                      |
                                      v
+------------------------------------------------------------------------------+
|  Layer 3: Join Executor  (src/query/executor/binding_id_iter/leapfrog.rs)    |
|  - BGPIter (materializes only referenced vars from BindingId -> Binding)     |
|  - LeapfrogJoin (BindingIdIter)                                              |
|      * Join DFS over `levels[0..num_levels]`                                 |
|      * Specialized m==1 and m==2 ping-pong fast paths                        |
|      * Two-stage bound-first intersection (primary lvl>0 before dense lvl=0) |
|      * Dedicated tail enumeration (`enum_groups`) + singleton caching        |
+------------------------------------------------------------------------------+
                                      |
                                      v
+------------------------------------------------------------------------------+
|  Layer 2: Trie Adapter   (src/query/executor/binding_id_iter/leapfrog.rs)    |
|  - ConcreteTrieIter::W10 | W19 | W22 | Dynamic  (devirtualized dispatch)     |
|  - BptTrieIter<N>                                                            |
|      * Contiguous prefix_bytes: [u8; N], inline [_; 4] column/cursor arrays  |
|      * LevelCursor::Borrowed (zero-clone level > 0 leaf borrowing)           |
|      * In-place level-0 reset_from() & follower copy_position_from()         |
+------------------------------------------------------------------------------+
                                      |
                                      v
+------------------------------------------------------------------------------+
|  Layer 1: Storage & B+Tree (src/storage/bplus_tree/)                         |
|  - BptQueryCache<N>: per-query direct-mapped dir/leaf cache (O(used) clear)  |
|  - BptIter<N>: 3-tier seek_and_peek_cached + peek_cached + probe_prefix      |
|  - BPlusTreeDir<N>: branchless fixed-width [u8; N] binary search             |
|  - BPlusTreeLeaf<N>: compressed-key compare + branchless u64/u128 search     |
+------------------------------------------------------------------------------+
```

### Source Map

| File | Key Types / Functions | Role |
| :--- | :--- | :--- |
| [`src/storage/bplus_tree/leaf.rs`](../../src/storage/bplus_tree/leaf.rs) | `BPlusTreeLeaf<N>`, `prepare_compressed_key`, `branchless_lb_u64`, `branchless_lb_u128`, `search_index_from_buf`, `load_and_search_with_base`, `load_first_with_base` | Prefix-compressed leaf layout, zero-decode compressed comparison, branchless binary search & galloping |
| [`src/storage/bplus_tree/dir.rs`](../../src/storage/bplus_tree/dir.rs) | `BPlusTreeDir<N>`, `search_child_index_in`, `search_leaf_with_parent_cached_ref` | Branchless directory binary search and zero-clone cached root-to-leaf descent |
| [`src/storage/bplus_tree/iter.rs`](../../src/storage/bplus_tree/iter.rs) | `BptQueryCache<N>`, `BptIter<N>`, `LeafSlotProbe<N>` | Per-query decoded leaf/dir cache, 3-tier `seek_and_peek_cached`, inline leaf probing, zero-atomic position sync |
| [`src/storage/bplus_tree/tree.rs`](../../src/storage/bplus_tree/tree.rs) | `BPlusTree::get_range`, `BPlusTree::estimate_records` | Range iterator construction and logarithmic branch-index cardinality estimation |
| [`src/query/executor/binding_id_iter/leapfrog.rs`](../../src/query/executor/binding_id_iter/leapfrog.rs) | `TrieIter`, `ConcreteTrieIter`, `BptTrieIter<N>`, `LevelCursor<N>`, `LeapfrogJoin`, `LeapfrogLevel`, `LeapfrogFollower`, `EnumGroup` | Trie cursor state machine, Leapfrog intersection loop, follower sync, and tail enumeration |
| [`src/query/optimizer/join_order/leapfrog_optimizer.rs`](../../src/query/optimizer/join_order/leapfrog_optimizer.rs) | `LeapfrogOptimizer::try_build`, `build_connected_greedy_order`, `estimate_rel_cardinality`, `try_layout` | Variable ordering, index permutation selection, and leader/follower deduplication |
| [`src/query/optimizer/mod.rs`](../../src/query/optimizer/mod.rs) | `Op::BasicGraphPattern`, `collect_referenced_anon_vars` | Hooks Leapfrog into the physical planner and prunes unreferenced anonymous variables |
| [`src/query/executor/binding_iter/bgp_iter.rs`](../../src/query/executor/binding_iter/bgp_iter.rs) | `BGPIter::materialize_vars` | Converts raw `BindingId` bytes into typed `Value` bindings only for needed variables |
| [`benches/leapfrog_bench.rs`](../../benches/leapfrog_bench.rs) | 10-query benchmark suite over 1.21M edges / 50k nodes | Regression & optimization harness (`--save` / `--compare`) |

---

## 2. Layer 1 — Storage & B+Tree Seeking Primitives

Every B+Tree `BPlusTree<N>` stores sorted, unique, fixed-width `Record<N>` keys (big-endian unsigned byte arrays `[u8; N]`) in 4,096-byte pages (`PAGE_SIZE = 4096`). The catalog uses three key widths for Leapfrog-eligible indexes:

| Width `N` | Index B+Trees | Key Columns (Big-Endian) |
| :--- | :--- | :--- |
| **`N = 10`** | `label_node`, `node_label` | `LabelId` (4B) + `NodeId` (6B) (or reversed) |
| **`N = 19`** | `key_value_node`, `key_value_edge` | `KeyId` (4B) + encoded `Value` (9B) + `NodeId`/`EdgeId` (6B) |
| **`N = 22`** | `label_from_to_edge`, `label_to_from_edge`, `from_to_label_edge`, `to_label_from_edge`, `edge_from_to_label` | `LabelId` (4B) + `NodeId` (6B) + `NodeId` (6B) + `EdgeId` (6B) in 5 permutations |

Because all keys are big-endian unsigned byte arrays, lexicographical byte order is identical to tuple integer order.

### 2.1 Leaf Compression & Direct Compressed-Key Search (`leaf.rs`)

A `BPlusTreeLeaf<N>` stores keys with **columnar byte-level redundancy elimination**:

```text
Page layout (4096 bytes):
[0..4]                         value_count: u32 (LE)
[4..8]                         next_leaf: u32 (LE, 0 if none)
[8..8 + BitSet<N>::BYTES]      redundant_bitset: BitSet<N>  (bit i = 1 iff byte i is identical across all records)
[.. + redundant_count]         redundant_bytes              (values of the redundant byte positions)
[records_offset..]             value_count * unique_size    (packed unique bytes per record, unique_size = N - redundant_count)
```

When a leaf header is decoded (in a single pass inside `load_and_search_with_base`), `tucodb` extracts:
- `base: Record<N>` containing all redundant bytes in their proper positions,
- `unique_positions: [u8; N]` listing the `unique_size` non-redundant byte indices in strictly ascending order.

#### Why We Never Scatter-Decode During Binary Search (`prepare_compressed_key`)

Naively binary-searching a compressed leaf requires scattering each probed record's `unique_size` bytes into a full `Record<N>` before comparing with `target`. Instead, `BPlusTreeLeaf::prepare_compressed_key` runs **once** before the search loop and computes `(target_unique, cmp_len, tie_ord)`:

1. Iterate through the set bits of `redundant_bitset` in ascending byte order (`mask.trailing_zeros()`).
2. Let $r_{\text{diff}}$ be the smallest redundant byte index where `target[i] != base[i]` (or $N$ if all redundant bytes match), and set `tie_ord = target[r_diff].cmp(&base[r_diff])` (or `Equal` if $r_{\text{diff}} = N$).
3. Pack `target[bp]` into `target_unique[..cmp_len]` for all `bp ∈ unique_positions` with `bp < r_diff`.

**Theorem (Compressed-Slice Equivalence):** For every record `rec` stored on the leaf with packed unique slice `src`:
$$\operatorname{cmp}(\text{target}, \text{rec}) = \operatorname{cmp}(\text{target\_unique}[..\text{cmp\_len}],\; \text{src}[..\text{cmp\_len}]).\operatorname{then}(\text{tie\_ord})$$

*Proof:* Every byte index $i < r_{\text{diff}}$ is either redundant (in which case $\text{target}[i] = \text{base}[i] = \text{rec}[i]$, contributing `Equal`) or unique (in which case it appears in order in both `target_unique[..cmp_len]` and `src[..cmp_len]`). If all bytes $< r_{\text{diff}}$ are equal, the first possible differing byte is $r_{\text{diff}}$ itself: since $r_{\text{diff}}$ is redundant, $\text{rec}[r_{\text{diff}}] = \text{base}[r_{\text{diff}}]$, so $\text{target}[r_{\text{diff}}].\operatorname{cmp}(\text{rec}[r_{\text{diff}}]) = \text{tie\_ord}$. $\square$

**Immediate consequences:**
- If `cmp_len == 0` (a redundant byte preceding the first unique byte already differs), the search finishes in $O(1)$ without touching any record (`Less | Equal => 0`, `Greater => vc`).
- Only the **single winning slot** at the end of the search is scatter-decoded into `cur`.

#### Branchless `u64` / `u128` Register Search & Galloping

In typical property-graph leaves (e.g., 22-byte edge records where the 4-byte `LabelId` and high bytes of `NodeId`/`EdgeId` are constant within a 4 KB leaf), `cmp_len` is almost always $\le 8$ (or $\le 16$).

For lower-bound search (smallest slot with `rec >= target`, i.e., advance while `target > rec`):
- Load `cmp_len` bytes into a big-endian register via a single unaligned load + shift:
  ```rust
  let v = u64::from_be_bytes(data[off..off + 8].try_into().unwrap()) >> shift;
  ```
  (guarded once before the loop by `last_off + 8 <= data.len()`, with a `u128` path for `9..=16` and a slice fallback beyond that or at the very last 7–15 bytes of a completely full page).
- Fold `tie_ord` into a single integer threshold `thresh`:
  - `tie_ord ∈ {Less, Equal}`: `target > rec` $\iff$ `v < target_val`, so `thresh = target_val`.
  - `tie_ord == Greater`: `target > rec` $\iff$ `v <= target_val`. If `target_val == (MAX >> shift)`, every record on the leaf is $< \text{target}$ (return `vc` immediately); otherwise `thresh = target_val + 1` cannot overflow, unifying all three `tie_ord` cases into `v < thresh`!
- Execute a **branchless binary search** (`branchless_lb_u64` / `branchless_lb_u128`) whose body compiles to `movbe`/`bswap` + `shr` + `cmp` + `cmov`:
  ```rust
  while size > 1 {
      let half = size >> 1;
      let mid = base + half;
      let off = records_offset + mid * unique_size;
      let v = u64::from_be_bytes(data[off..off + 8].try_into().unwrap()) >> shift;
      base = if v < thresh { mid } else { base };
      size -= half;
  }
  ```
- For **intra-leaf forward seeks** (`search_index_from_buf`), `tucodb` first checks `start`, then **gallops exponentially** (`+1, +2, +4, +8, ...`) using the exact same `v < thresh` register test to bracket the target in $O(\log \Delta)$ probes when skipping $\Delta$ keys, and finishes with `branchless_lb_u64`/`u128` over `(lo + 1)..hi`.

### 2.2 Directory Search & Zero-Clone Descent (`dir.rs`)

Directory pages store `[key_count: u32][children: [i32; MAX_RECORDS + 1]][keys: [Record<N>; MAX_RECORDS]]`, where negative child pointers denote internal directories (`-child_ptr`) and non-negative pointers denote leaves.

- **`search_child_index_in`** runs a branchless binary search comparing `&[u8; N]` fixed-size arrays (`k <= target`), which LLVM lowers to inline SIMD/register comparisons without calling `memcmp`.
- **`search_leaf_with_parent_cached_ref`** descends from the root without cloning `PageGuard`s along the path:
  - If `root_page` is `Some(&PageGuard)`, it reads directly through the reference; if `None`, it searches via `cache.search_dir(root_page_id)` (zero `PageGuard::clone()` and zero `BufferManager::get_page()`).
  - Every intermediate directory is searched in-place inside `BptQueryCache::dir_slots` via `cache.search_dir`.
  - The target leaf is searched via `cache.load_and_search_leaf_bounded(..., max)` — if the found record already exceeds `max`, it returns `Ok(None)` **without cloning either the leaf or `parent_dir`**.
  - `parent_dir` is only cloned if its `PageId` differs from the caller's existing `cur_parent_id`.

### 2.3 Per-Query Direct-Mapped Cache (`BptQueryCache<N>`)

In cyclic queries (triangles, 4-cliques), multiple tries over the *same* edge B+Tree repeatedly jump across the same hot set of internal directories and leaves. Without a query-local cache, every cross-leaf jump acquires the `BufferManager` hash-table mutex (`get_page`), increments/decrements pin counts, and re-decodes the leaf's header, `redundant_bitset`, `unique_positions`, `base_record`, and `last_record`.

`LeapfrogJoin` owns a `LeapfrogCaches` struct partitioned by width (`c10: BptQueryCache<10>`, `c19: BptQueryCache<19>`, `c22: BptQueryCache<22>`), shared across all tries in the join:

- **Pool-proportional sizing** (`reset_for_pool`): Keeps total pinned cache slots $\le 6.25\%$ of the buffer pool so small pools can never be starved:
  - `pool_pages >= 32,768` (128+ MB) $\to$ `(64 dirs, 2048 leaves)`
  - `16,384..32,767` $\to$ `(64, 1024)`
  - `8,192..16,383` $\to$ `(32, 512)`
  - `4,096..8,191` $\to$ `(32, 256)`
  - `512..4,095` $\to$ `(16, 64)`
  - `< 512` $\to$ `(0, 0)` (disabled)
- **Zero overhead for tiny queries**: Backing `Vec`s are allocated lazily on the first cross-leaf lookup, and `dirty_dirs` / `dirty_leaves` (`Vec<u16>`) record populated slot indices so `clear()` / `reset_for_pool()` runs in **$O(\text{touched})$** rather than $O(\text{capacity})$.
- **Direct-mapped indexing** (`(page_id.page_number as usize) & mask`): Bulk-imported leaves of a B+Tree have sequential page numbers, giving zero collisions whenever the active leaf working set fits in the table.
- **Pre-decoded `CachedLeaf<N>`**: Caches `(page_id, BPlusTreeLeaf<N>, base_record, last_record)`. On a cache hit, `search_decoded` performs only a single `leaf.page.read()` and binary search — zero header decoding and zero `BufferManager` lookups.
- **Bounded lookups**: Both `load_and_search_leaf_bounded` (for seeks) and `load_leaf_first_bounded` (for `peek_cached` sibling hops) check `cur > max` *before* cloning `entry.leaf`'s `PageGuard`.

### 2.4 Bounded Cursor & 3-Tier Seek Hierarchy (`BptIter<N>`)

A `BptIter<N>` tracks a forward-only cursor over `[current, max]`:
- `root_page_id: PageId` and optional pinned `root_page: Option<PageGuard>`
- `parent_dir: Option<PageGuard>` and `parent_upper_bound: Option<Record<N>>` (the exclusive upper-bound separator key covering `parent_dir`'s entire subtree)
- `current_leaf: Option<BPlusTreeLeaf<N>>`, `current_pos: usize`
- `current_record: Record<N>` (always holds `current_leaf`'s redundant bytes, and the decoded current record after `peek`/`seek`), `last_record: Record<N>` (last key on `current_leaf`), and `max: Record<N>`

#### `seek_and_peek_cached(target, cache)` — Three Tiers

```text
seek_and_peek_cached(target, cache):
  if target > max || current_leaf is None:
      current_leaf = None; return Ok(None)

  [Tier 1: Same pinned leaf]  (0 pool lookups, 0 cache lookups, 1 RwLock::read)
  if leaf.value_count > 0 && target <= last_record:
      idx = leaf.search_index_from_buf(data, current_pos, target, &mut current_record)
      if idx < vc: return Some(current_record) if <= max else None
      return self.peek_cached(cache)

  [Tier 2: Same cached parent_dir]  (0 root reads, 1 dir RwLock::read + 1 cached leaf probe)
  if parent_dir is Some(pdir) && parent_upper_bound.is_none_or(|ub| target < ub):
      child_ptr = pdir.search_child_index_in(target)
      (leaf, idx, cur, last) = cache.load_and_search_leaf_bounded(child_page_id, target, &max)?
      install (leaf, idx, cur, last); return Some(cur) if idx < vc else self.peek_cached(cache)

  [Tier 3: Cached root descent]  (0 BufferManager::get_page on cache hits)
  search_leaf_with_parent_cached_ref(root_page, root_page_id, target, &max, cur_parent_id, cache)?
      update parent_dir (only if PageId changed), parent_upper_bound, current_leaf
      return Some(cur) if idx < vc else self.peek_cached(cache)
```

> **Boundary safety (`result_index == value_count`):** If `target` falls strictly between `last_record` of leaf $L$ and the first record of leaf $L+1$, directory descent lands on $L$ with `result_index == L.value_count`. Calling `peek_cached(cache)` immediately follows `L.next_leaf` through `BptQueryCache::load_leaf_first_bounded` to slot `0` of $L+1$ and checks `<= max`.

---

## 3. Layer 2 — Multi-Level Trie Adapter (`BptTrieIter<N>`)

In [`src/query/executor/binding_id_iter/leapfrog.rs`](../../src/query/executor/binding_id_iter/leapfrog.rs), `BptTrieIter<N>` exposes any `BPlusTree<N>` as a multi-level trie over `u64` keys (4-byte `LabelId`/`KeyId` or 6-byte `NodeId`/`EdgeId`).

### 3.1 Devirtualization (`ConcreteTrieIter`)

To eliminate dynamic-dispatch vtable calls inside the inner intersection loop while preserving the `TrieIter` trait for unit tests and custom iterators, `LeapfrogJoin` stores `Vec<ConcreteTrieIter>`:

```rust
pub enum ConcreteTrieIter {
    W10(BptTrieIter<10>),
    W19(BptTrieIter<19>),
    W22(BptTrieIter<22>),
    Dynamic(Box<dyn TrieIter>),
}
```

Because `BptTrieIter<N>`, `BptIter<N>`, `BPlusTreeLeaf<N>`, and `BPlusTreeDir<N>` are const-generic over `N`, LLVM monomorphizes and inlines the entire seek pipeline per width directly into `LeapfrogJoin`.

### 3.2 Contiguous Key Partition & Inline Arrays

Every `BptTrieIter<N>` partitions its `Record<N>` contiguously with no gaps (enforced by `LeapfrogOptimizer::try_layout`):

```text
|<-------- prefix_bindings -------->|<-- col[0] -->|<-- col[1] -->|<-- ... -->|<-- col[depth-1] -->|
[ Fixed constants & outer InputVars ][   lvl 0    ][    lvl 1    ][   ...    ][     lvl depth-1    ]
0                                   p0             p1             p2                               N
```

Because a 22-byte edge has at most 4 free columns (`MAX_TRIE_DEPTH = 4`), `columns`, `cursors`, and `keys` are fixed-size stack-inline `[_; 4]` arrays inside `BptTrieIter<N>` (zero per-level heap allocations). Key decoding/encoding (`read_key`/`write_key`) is unrolled for 4-byte and 6-byte big-endian widths.

### 3.3 Zero-Clone Cursor Borrowing (`LevelCursor<N>`)

Each trie level $l \in [0, \text{depth})$ holds a `LevelCursor<N>`:

```rust
enum LevelCursor<const N: usize> {
    Empty,
    Borrowed {
        pos: usize,
        current_record: Record<N>,
        max: Record<N>,
    },
    Owned(BptIter<N>),
}
```

- **Opening `level == 0`**:
  - On the first call after `reset(ctx)`, `bpt.get_range(&min, &max)` locates the first record matching the fixed prefix and stores `(iter.clone_without_root(), key)` in `level0_cache`.
  - On subsequent `open_level(0)` reopens (e.g., an edge relation whose first variable is bound at depth $d > 0$), `BptTrieIter` reuses `level0_cache` **in place** via `dst.reset_from(base_iter)` if `cursors[0]` is already `Owned` (avoiding `Arc<BufferManager>` and unchanged `PageGuard` atomic RMWs), or `clone_without_root()` otherwise.
- **Opening `level > 0` (zero-clone, zero-lock fast path)**:
  - When `LeapfrogJoin` fixes level `l - 1` at key $k$ and descends to level `l`, the nearest `Owned` ancestor cursor is **already positioned at the exact first record matching `(prefix[0..p_l])`**!
  - `open_level(l)` simply reads `(parent_pos, rec)` from `cursors[l - 1]`, constructs `max = [prefix[0..p_l], 0xFF...]`, decodes `keys[l] = read_key(&rec, col)`, and stores `LevelCursor::Borrowed { pos: parent_pos, current_record: rec, max }`.
  - Cost: **0 locks, 0 buffer-pool lookups, 0 `Arc`/`PageGuard` clones.**
- **Seeking a `Borrowed` cursor (`seek_level_cached`)**:
  - Checks `target_rec > max` first.
  - Locates the nearest `Owned` ancestor via `pinned_parent_iter(level)`.
  - If `parent.can_seek_in_leaf(&target_rec)` (`target_rec <= parent.last_record`), runs `parent.seek_in_pinned_leaf(cur_pos, &target_rec, &mut cur_rec)` directly on the parent's pinned leaf — **still zero `PageGuard` clones!**
  - **Lazy upgrade**: Only if `target_rec` crosses past `parent.last_record` does it clone `parent.clone_at_pos_with_max(cur_pos, cur_max)` (which omits `root_page` and `parent_dir` clones — `seek_and_peek_cached` uses `BptQueryCache::search_dir(root_page_id)` directly!) and promote `cursors[level]` to `LevelCursor::Owned`.

### 3.4 `next_level` Specialization & Backtracking Safety

- **Non-trailing column (`col.record_pos + col.width < N`)**:
  `next_level_cached` calls `seek_level_cached(level, cur + 1, cache)`. Because `target_buf[p + width..]` is zero-filled, this skips **all** records sharing `(prefix[0..p], cur)` in one logarithmic jump and lands on the next strictly larger distinct key.
- **Trailing column (`col.record_pos + col.width == N`)**:
  All preceding columns are fixed and B+Tree keys are unique, so the immediately following slot `pos + 1` is guaranteed to hold a strictly larger key (if `<= max`). `next_level_cached` performs an **$O(1)$ slot advance**: `advance_and_peek_cached` for `Owned`, or `parent.probe_in_leaf(pos + 1, &max)` for `Borrowed` (upgrading to `Owned` only on `LeafSlotProbe::NeedNextLeaf`).

#### Why Backtracking Never Corrupts `prefix_bytes` or Ancestor Cursors

Suppose a trie descends from level `0` (`p0`) to level `1` (`p1`), writes `key1` into `prefix_bytes[p1..p1+w1]`, exhausts level `1`, and backtracks to level `0`:
1. `cursors[0]` was **never mutated** while level `1` was active (level `1` only *borrowed* `cursors[0]`'s pinned leaf immutably or upgraded its own `cursors[1]`).
2. `next_level(0)` builds `target_buf = self.prefix_bytes` and immediately executes `target_buf[p0..].fill(0x00)`, erasing stale `key1`. Only `prefix_bytes[0..p0]` (invariant for the entire `reset(ctx)`) survives.
3. On a new match `key0'`, `fix_level(0, key0')` overwrites `prefix_bytes[p0..p0+w0]`, and `open_level(1)` fills `max[p1..]` with `0xFF`, erasing any stale deeper bytes.

Thus, at every operation on level $l$, `prefix_bytes[0..columns[l].record_pos]` is guaranteed to match the exact bindings of outer inputs and levels `0..l`.

### 3.5 Zero-Atomic Follower Synchronization (`copy_level_from`)

When two tries share an identical prefix at level $l$ (Section 4.3), the follower never participates in `open`/`seek`/`next` at level $l$; upon each match, `LeapfrogJoin` copies the leader's matched position via `BptTrieIter::copy_level_from`:
- When both leader and follower hold `LevelCursor::Owned`, `BptIter::copy_position_from` updates `current_pos`, `current_record`, `last_record`, and `max` **in place**, skips cloning `buffer_manager`, never clones `root_page` or `parent_dir` (a follower never seeks at level $l$; it only uses `cursors[l]` as the pinned parent leaf for level $l + 1$), and skips cloning `current_leaf` whenever `dst_leaf.page_id() == src_leaf.page_id()`.
- On sequential scans of `?a` (`0, 1, 2, ...`), consecutive keys share the same leaf ~99% of the time — reducing follower sync to **zero atomic RMWs**.

---

## 4. Layer 3 — Join Execution Engine (`LeapfrogJoin`)

`LeapfrogJoin` executes a BGP in two distinct phases:

1. **Join DFS (`levels[0..num_levels]`)**: Intersects shared join variables (plus any non-tail single-participant levels) using an iterative stackless DFS controlled by `(depth: Option<usize>, need_open: bool)`.
2. **Tail Enumeration (`enum_groups`)**: Once all join levels match, enumerates trailing single-participant columns (such as anonymous edge IDs or leaf output variables) via a lightweight odometer controlled by `in_enum: bool`.

### 4.1 Single-Level Intersection Algorithm & Correctness Proof

Let $S_0, \dots, S_{m-1} \subseteq \mathbb{N}$ be the finite sorted sets of distinct keys exposed by the $m$ active participants at depth $d$ under the fixed prefix $(x_0, \dots, x_{d-1})$. We want to enumerate $\bigcap_{i=0}^{m-1} S_i$ in strictly ascending order.

For each level $d$, `LeapfrogJoin` maintains:
- `order[d]: Vec<(usize, usize)>` — direct `(iter_idx, iter_lvl)` pairs (eliminating double indirection through `participants`)
- `cursor[d]: usize` — index $p \in [0, m)$ in `order[d]`
- `max_key[d]: u64` — largest key among the $m$ participants

#### Circular Sorted Invariant $\mathcal{I}(d, \text{low})$ ($m \ge 2$)
1. Every participant $i$ is active at some key $k_i \in S_i$.
2. Reading `order[d]` circularly starting at `p = cursor[d]`:
   $$k_{\text{order}[p]} \le k_{\text{order}[(p+1) \bmod m]} \le \dots \le k_{\text{order}[(p+m-1) \bmod m]} = \text{max\_key}[d]$$
3. **No-skip invariant:** For every participant $i$, $S_i \cap [\text{low}, k_i) = \emptyset$. Therefore no common key $y \in \bigcap S_i$ with $y \ge \text{low}$ can satisfy $y < \text{max\_key}[d]$.

#### Proof by Induction
- **Base case (`open_at_depth(d)`, $\text{low} = 0$):** Each participant opens at $\min(S_i)$, so $S_i \cap [0, k_i) = \emptyset$. If any $S_i = \emptyset$, $\bigcap S_i = \emptyset$ and `open_at_depth` returns `Ok(false)`. Sorting `order[d]` by initial key (in-place stack insertion sort for $m \le 16$, branchless swap for $m = 2$) with `cursor[d] = 0` and `max_key[d] = k_{order[m-1]}` establishes $\mathcal{I}(d, 0)$.
- **Inductive step (`leapfrog_search_primary(d)`):** Let $p = \text{cursor}[d]$ and $k = \text{current\_key}(\text{order}[p])$.
  - **If $k == \text{max\_k}$:** By (2), $\min_i k_i = k = \text{max\_k} = \max_i k_i$, so all $m$ participants stand on $k$. By (1) $k \in \bigcap S_i$ (**soundness**); by (3) no common key exists in $[\text{low}, k)$ (**completeness**).
  - **If $k < \text{max\_k}$:** Call `seek_level(max_k)` on `order[p]`.
    - *Exhausted:* `order[p]` has no key $\ge \text{max\_k}$, while the participant at `max_k` has no key in $[\text{low}, \text{max\_k})$. Thus $\bigcap S_i \cap [\text{low}, \infty) = \emptyset$; returning `Ok(None)` is exact.
    - *Lands on $k' \ge \text{max\_k}$:* `seek_level` guarantees $S_{\text{order}[p]} \cap [\text{max\_k}, k') = \emptyset$, extending (3) to $[\text{low}, k')$. Since $k' \ge \text{max\_k} \ge$ all other keys, advancing $p \leftarrow (p + 1) \bmod m$ and setting $\text{max\_k} \leftarrow k'$ preserves (1)–(3).
- **Advancement (`leapfrog_next(d)` after match $k^*$):** Because all $m$ participants are aligned at $k^*$, `leapfrog_next` always advances `participants[0]` — **which `LeapfrogOptimizer` pre-sorted to have the smallest estimated cardinality** — via `next_level` to $k_{\text{next}} \ge k^* + 1$. Advancing the sparsest participant maximizes the stride skipped across denser participants. Placing `participants[1..m]` before `participants[0]` in `order[d]` with `cursor[d] = 0` and `max_key[d] = k_next` establishes $\mathcal{I}(d, k^* + 1)$.
- **Termination:** Every non-returning iteration strictly advances at least one participant forward through a finite B+Tree range.

#### Hot-Loop Specializations
- **`m == 1`**: `leapfrog_search_primary` returns `current_key(order[0])` in $O(1)$; `leapfrog_next` calls `next_level` and returns directly.
- **`m == 2`**: Dedicated ping-pong loop holding `cur` and `other` in local variables and alternating with `std::mem::swap(&mut cur, &mut other)` and `cur_idx ^= 1` (zero modulo arithmetic or slice indexing inside the loop).
- **Cooperative cancellation**: `ctx.check_interrupted()` is checked every 256 outer DFS iterations (`(outer_steps & 255) == 0`) and every 1,024 inner seek steps (`(steps & 1023) == 1023`), avoiding atomic load overhead on tight loops while staying responsive to query timeouts.

### 4.2 Two-Stage Bound-First Intersection (`primary_count` / `deferred_opened`)

Consider a join level $d$ with $m \ge 3$ participants sorted by ascending estimated cardinality, where:
- The first $k \ge 2$ participants are **bound** (`iter_lvl > 0`, e.g., adjacency lists $N(a)$ and $N(b)$ of size ~5–20, already pinned as `LevelCursor::Borrowed`), and
- The trailing $m - k \ge 1$ participants are **unbound** (`iter_lvl == 0`, e.g., the full 250k-edge relation `(:LINK, ?c, ?d)`).

In standard uniform $m$-way Leapfrog, every time `(a, b)` opens level `?c`, the unbound `level == 0` trie is reopened and sought on every ping-pong step of `N(a)` and `N(b)` — even when $N(a) \cap N(b) = \emptyset$! On sparse/random graph edges, that wastes hundreds of thousands of full B+Tree descents on candidates that do not even exist in $N(a) \cap N(b)$.

**`LeapfrogJoin`'s two-stage strategy** (enabled automatically when `participants[..k]` all have `iter_lvl > 0`, $k \ge 2$, and `participants[k..]` all have `iter_lvl == 0`):

1. **`open_at_depth(d)`** opens **only** the $k$ bound `primary` participants and sets `deferred_opened[d] = false`. If $N(a) \cap N(b) = \emptyset$, the deferred `level == 0` tries are **never opened or touched**.
2. **Stage 1 (`leapfrog_search_primary(d)`):** Intersects the $k$ bound `primary` participants (often hitting the `m == 2` in-leaf ping-pong fast path) to produce a candidate `cand`.
3. **Stage 2 (lazy deferred verification):**
   - Lazily opens `participants[k..]` once (`deferred_opened[d] = true`) on the first agreed candidate.
   - Seeks each deferred participant forward to `jump_to` (starting at `cand`).
   - If every deferred participant lands on `cand`, returns `Ok(Some(cand))` (all `primary` and `deferred` participants are aligned at `cand`, so `fix_level` and follower sync proceed normally).
   - **WCOJ skip propagation:** If any deferred participant skips past `cand` to `jump_to > cand`, sets `max_key[d] = jump_to`, `cursor[d] = 0`, and loops back to Stage 1 — immediately seeking all `primary` participants forward to `>= jump_to`!

Because `participants` is sorted by ascending estimated cardinality, if a `level == 0` relation is *sparser* than a `level > 0` relation (e.g., `(?c :Rare)` with 50 rows intersecting 2,500-degree hub adjacency lists), the sparse `level == 0` relation is placed at index `0`, so `first_lvl0 < 2` and it drives the primary Leapfrog loop directly.

### 4.3 Identical-Prefix Leader / Follower Deduplication (`LeapfrogFollower`)

In patterns like a 4-clique:
```mql
MATCH (?a)-[:LINK]->(?b), (?a)-[:LINK]->(?c), (?a)-[:LINK]->(?d),
      (?b)-[:LINK]->(?c), (?b)-[:LINK]->(?d), (?c)-[:LINK]->(?d)
```
at depth 0 (`?a`), all three tries `(?a, ?b)`, `(?a, ?c)`, and `(?a, ?d)` scan the **exact same B+Tree (`label_from_to_edge`), exact same fixed prefix (`:LINK`), and exact same column (`from`)**. Intersecting $S \cap S \cap S$ wastes $3\times$ the seeks and leaf probes. Similarly, at depth 1 (`?b`), `(?b, ?c)` and `(?b, ?d)` scan the identical `(:LINK, ?b)` prefix.

`LeapfrogOptimizer` detects identical `(root_page_id, prefix_bindings, preceding_cols, col_pos, col_width)` signatures at every level $d$:
- The first matching trie becomes the **leader** in `levels[d].participants`.
- Subsequent identical tries move to `levels[d].followers` as `LeapfrogFollower { follower_iter_idx, leader_iter_idx, iter_lvl }`.
- Followers do **not** participate in `open_at_depth`, `leapfrog_search`, or `leapfrog_next`.
- Immediately upon a match `key` at depth $d$, `LeapfrogJoin::next()` calls `sync_follower_cursor` (`copy_level_from`) and `fix_level(iter_lvl, key)` on each follower before descending to `d + 1`.

### 4.4 Dedicated Tail Enumeration (`enum_groups`), Anonymous Pruning & Singleton Caching

In `LeapfrogJoin::new_concrete`, the longest trailing suffix of `levels` where every level has `participants.len() == 1`, `followers.is_empty()`, and the underlying `BptTrieIter` covers the remaining bytes of its B+Tree record (`supports_tail_enum`) is peeled off into `enum_groups: Vec<EnumGroup>`.

For a graph query like `MATCH (?a)-[:LINK]->(?b), ... RETURN ?a, ?b, ?c`, every edge pattern has an anonymous edge variable (`?.2`, `?.4`, `?.5`) that appears in only one relation. Those trailing `EdgeId` columns become `EnumGroup`s:

1. **Zero-clone `open_enum` / `next_enum`:**
   - `open_enum(first_enum_lvl > 0)` reads `parent_pos` directly from `cursors[first_enum_lvl - 1]` (zero locks, zero `PageGuard` clones; skips copying the 22-byte `Record` when `targets.is_empty()`).
   - `next_enum` calls `parent.probe_prefix_in_leaf(next_pos, &prefix_bytes, prefix_len, !targets.is_empty())`: under one `leaf.page.read()`, it compares only the unique bytes `< prefix_len` (since `next_pos - 1` on the same leaf already matched all redundant bytes `< prefix_len`), immediately returning `ExceededMax` on the first mismatch without decoding trailing bytes!
   - Only if `next_pos == leaf.value_count` and `leaf.has_next()` (`LeafSlotProbe::NeedNextLeaf`) does it lazily construct `max_buf` and clone `enum_overflow: Option<BptIter<N>>`.
2. **Unreferenced anonymous variable pruning (`prune_unreferenced_enum_targets`):**
   - `Optimizer::optimize_with_params` runs `collect_referenced_anon_vars` over the whole query (conservatively returning `None` if an `Op::Update` is present).
   - Unreferenced anonymous edge variables are removed from `EnumGroup::targets` AND from `BGPIter::materialize_vars`.
   - Crucially, the `EnumGroup` itself is **kept** so `next_enum` still counts parallel edges and emits exact multigraph bag multiplicity!
3. **Outer-depth singleton caching (`known_singleton`):**
   - Each `EnumGroup` records `dep_depth`: the deepest join level on which its trie participates.
   - In a 4-clique (`?a, ?b, ?c, ?d`), edges `(a, b)` (`dep_depth = 1`), `(a, c)` (`dep_depth = 2`), and `(b, c)` (`dep_depth = 2`) do not change while `?d` (`depth = 3`) iterates.
   - If an unreferenced outer group (`targets.is_empty() && first_enum_lvl > 0 && dep_depth + 1 < num_levels`) returns `Ok(false)` on its **first** `next_enum` call (`!enum_advanced`), it is proven to have multiplicity 1 for the current outer prefix and sets `known_singleton = true`.
   - Subsequent inner tuples skip both `open_enum` and `next_enum` (0 locks, 0 probes) until a new match at any depth $d \le \text{dep\_depth}$ invalidates `known_singleton = false`.
   - If parallel edges *do* exist (e.g., 5 parallel `:MSG` edges), the first `next_enum` returns `Ok(true)` and sets `enum_advanced = true`, so `known_singleton` remains `false` and all 5 edges are enumerated on every inner tuple.

### 4.5 Multi-Level Correctness, Multigraphs & Correlated Scopes

- **Multi-level soundness & completeness:** `LeapfrogOptimizer::try_layout` guarantees that for every relation $R_j$, its free variables appear in `BptTrieIter`'s columns in a strictly increasing subsequence of the global variable order $(x_0, \dots, x_{L-1})$. Therefore, at depth $d$, every variable of $R_j$ preceding $x_d$ is already fixed in `prefix_bytes`, so each participating trie projects the exact conditional set $\pi_{x_d}(\sigma_{\text{prefix}(R_j)=\vec{v}}(R_j))$.
- **Multigraph parallel edges:** At node join levels (`?a`, `?b`), `next_level` seeks to `cur + 1`, collapsing parallel edges `(N1, N2, e1)` and `(N1, N2, e2)` into a single distinct `N2` during intersection. Once `(N1, N2)` is fixed, the trailing `EnumGroup` scans `[Label, N1, N2, 0]..[Label, N1, N2, FF]` and emits both `e1` and `e2` — **zero duplicate join work** and **exact bag multiplicity**.
- **Correlated outer scopes (`OPTIONAL`, `EXISTS`, multi-BGP joins):** Variables in `safe_assigned_vars` become `PrefixBinding::InputVar`. `BGPIter::begin(ctx)` copies their current `ctx.binding` values into `ctx.binding_id` (short-circuiting to empty if any correlated input is `Null` or type-mismatched), and `BptTrieIter::reset(ctx)` copies those bytes into `prefix_bytes` and clears `level0_cache`.

---

## 5. Layer 4 — Query Planner (`LeapfrogOptimizer`)

In [`src/query/optimizer/join_order/leapfrog_optimizer.rs`](../../src/query/optimizer/join_order/leapfrog_optimizer.rs), `LeapfrogOptimizer::try_build(catalog, bgp, safe_assigned_vars)` decides eligibility, chooses the variable elimination order, binds each relation to a B+Tree permutation, and constructs `(LeapfrogJoin, Vec<Var>)`.

### 5.1 Cardinality Estimation

`estimate_rel_cardinality` estimates each relation's base cardinality using `CatalogStats` and logarithmic B+Tree probes (`BPlusTree::estimate_records`, which descends two root-to-leaf paths for `min` and `max` and computes leaf span from directory branch indexes):
- **Bound label `(?n :Label)`**: `catalog.nodes_with_label_count(lid)` (or `1.0` if `?n` is also bound).
- **Node/edge property `(?n {k: v})`**: `key_value_node.estimate_records([k, v, 0], [k, v, FF])`.
- **Edge with known label & constant endpoint**: `label_from_to_edge` / `label_to_from_edge` `estimate_records([lid, endpoint, 0], [lid, endpoint, FF])`.
- **Edge with known label & free endpoints**: `catalog.edges_with_label_count(lid)` (scaled down if an endpoint is a correlated `InputVar`).

### 5.2 Connected, Cardinality-Aware Variable Ordering

1. Partition free variables into `join_vars` (occurring in $\ge 2$ relations) and `enum_vars` (occurring in 1 relation).
2. Rank candidate starting variables in `join_vars` by ascending `var_min_base_card` (smallest participating relation cardinality), tie-broken by descending degree (`var_counts`) and `Var::id`.
3. For up to 8 top start variables, run `build_connected_greedy_order`:
   - At each step, score every unplaced `cand ∈ join_vars` by the tuple (lexicographically minimized):
     $$\big(\text{!connected},\; \min_{R \ni \text{cand}} \text{eff\_card}(R),\; \text{MAX} - \text{bound\_rels},\; \text{MAX} - \text{degree}(\text{cand}),\; \text{cand.id}\big)$$
   - Where `connected` is true iff `cand` shares at least one relation with an already-placed variable (preventing spurious Cartesian products on multi-hop bridge queries), and:
     $$\text{eff\_card}(R) = \max\!\left(1.0,\; \frac{\text{base\_card}(R)}{|V|^{\text{bound\_in\_rel}}}\right)$$
4. Append `enum_vars` after `join_vars`, and also add legacy degree-sorted order + cyclic rotations (for `2 <= join_vars.len() <= 8`) as fallback candidates in case a free-label edge needs a specific rotation to match one of the 5 stored edge permutations.

### 5.3 Zero-Allocation Permutation Matching (`try_layout`)

For each candidate order, `can_build_trie_iter` verifies **without allocating any `BptTrieIter`s** that every relation has at least one B+Tree index whose key layout satisfies both invariants:
1. Every fixed constant or `safe_assigned_vars` input precedes the first free variable (`if seen_free { return None; }`).
2. Free variables appear in strictly increasing global `pos_map` order (`prev < p`).

Checked index layouts:
- `NodeLabel`: `label_node` (`L, N`), `node_label` (`N, L`)
- `NodeProperty`: `key_value_node` (`K, V, N`)
- `EdgeProperty`: `key_value_edge` (`K, V, E`)
- `Edge`: `label_from_to_edge` (`L, F, T, E`), `label_to_from_edge` (`L, T, F, E`), `from_to_label_edge` (`F, T, L, E`), `to_label_from_edge` (`T, L, F, E`), `edge_from_to_label` (`E, F, T, L`)

Once the first valid candidate order is selected, `build_trie_iter` constructs the `ConcreteTrieIter`s, sorts each level's `participants` by ascending `participant_est_card(rel_cards[i], iter_lvl, total_nodes)`, and extracts `LeapfrogFollower`s.

### 5.4 Intentional Fallbacks to `GreedyOptimizer`

`try_build` returns `Ok(None)` (falling back cleanly to `IndexNestedLoopJoin`) whenever:
- Fewer than 2 relations or no shared join variable (`var_counts.values().all(|&c| c < 2)`).
- BGP contains property range scans (`NodePropertyRange` / `EdgePropertyRange`), RPQ `PathPattern`s, or `DateTime` / tensor property equality lookups.
- A single edge relation repeats a variable (e.g., self-loop `(?a)-[:E]->(?a)` — cannot bind two columns of the same trie at one depth).
- An unknown label, key, or value occurs (lets `GreedyOptimizer` emit `EmptyBindingIdIter`).
- Any relation has 0 free variables (pure existence probe) or a disjoint variable exists outside all relations.
- No candidate variable order is covered by the stored index permutations (e.g., an edge with free `(From, Label, To)` in that exact order, since `from_label_to_edge` is not materialized).

---

## 6. End-to-End Execution Walkthrough: 4-Clique Query

Consider the 4-clique benchmark query over 251,600 `:LINK` edges:
```mql
MATCH (?a)-[:LINK]->(?b), (?a)-[:LINK]->(?c), (?a)-[:LINK]->(?d),
      (?b)-[:LINK]->(?c), (?b)-[:LINK]->(?d), (?c)-[:LINK]->(?d)
RETURN ?a, ?b, ?c, ?d
```

1. **Planner (`LeapfrogOptimizer::try_build`):**
   - Variable order: `join_vars = [?a, ?b, ?c, ?d]`, `enum_vars = [?.2, ?.4, ?.6, ?.7, ?.8, ?.9]`.
   - All 6 edges bind to `label_from_to_edge` (`W22`, fixed prefix `:LINK`):
     - `T0`: `(a, b, ?.2)`, `T1`: `(a, c, ?.4)`, `T2`: `(a, d, ?.6)`
     - `T3`: `(b, c, ?.7)`, `T4`: `(b, d, ?.8)`, `T5`: `(c, d, ?.9)`
   - Leader/follower deduplication & participant sorting per join depth:
     - **Depth 0 (`?a`):** `participants = [(T0, 0)]` (`m = 1`), `followers = [T1 ← T0, T2 ← T0]`.
     - **Depth 1 (`?b`):** `participants = [(T0, 1, card≈5), (T3, 0, card=251k)]` (`m = 2`), `followers = [T4 ← T3]`.
     - **Depth 2 (`?c`):** `participants = [(T1, 1, card≈5), (T3, 1, card≈5) | deferred: (T5, 0, card=251k)]` (`primary_count = 2`, 1 deferred!).
     - **Depth 3 (`?d`):** `participants = [(T2, 1), (T4, 1), (T5, 1)]` (`m = 3`, all `Borrowed`!).
   - Tail enumeration split: 6 `EnumGroup`s (`g0..g5` for `T0..T5` at `first_enum_lvl = 2`), all with `targets = []` (pruned by `collect_referenced_anon_vars`), with `dep_depth = [1, 2, 3, 2, 3, 3]`.
2. **Execution:**
   - **Depth 0 (`?a`):** `T0` scans distinct source nodes via `seek(cur + 1)`. On each `?a`, `T1` and `T2` sync in place via `copy_position_from` (0 atomics while on the same leaf).
   - **Depth 1 (`?b`):** `T0` opens `lvl 1` as `Borrowed` (0 clones). `T3` reuses `level0_cache` in place (`reset_from`) and ping-pongs with `T0` using `BptQueryCache<22>` (holding all `:LINK` leaves pre-decoded). On each `(a, b)`, `T4` syncs from `T3` without cloning `root_page` or `parent_dir`.
   - **Depth 2 (`?c`):** Only `T1` (`N(a)`) and `T3` (`N(b)`) open (both `Borrowed`, 0 clones) and run the 2-way in-leaf ping-pong fast path! On ~200k disjoint `(a, b)` pairs, `T5` is **never even opened**. Only on actual triangles `(a, b, c)` does Stage 2 lazily open `T5` and seek `c` (and subsequent `c` values in the same dense cluster hit Tier 1 same-leaf galloping).
   - **Depth 3 (`?d`):** `T2`, `T4`, and `T5` all open `lvl 1` as `Borrowed` (0 clones) and intersect `N(a) ∩ N(b) ∩ N(c)` via branchless `u64`/`u128` intra-leaf galloping.
   - **Tail enumeration & materialization:** On the first 4-clique for `(a, b, c)`, `g0` `(a,b)`, `g1` `(a,c)`, and `g3` `(b,c)` are verified singleton (`known_singleton = true`) and skipped for all remaining `?d` values. `BGPIter::next()` reads only the 4 needed 6-byte `NodeId`s (`?a, ?b, ?c, ?d`) into `ctx.binding`.

---

## 7. Comparison with MillenniumDB & Engineering Lessons

### 7.1 Design Comparison vs. MillenniumDB

| Aspect | MillenniumDB | `tucodb` |
| :--- | :--- | :--- |
| **Trie cursor descent** | `LeapfrogBptIter` maintains a stack of page/slot frames (`down()` / `up()`) reusing the parent leaf | `BptTrieIter<N>` uses `LevelCursor::Borrowed` to borrow the nearest `Owned` ancestor's pinned leaf with zero `PageGuard` clones, lazily upgrading to `Owned` only on cross-leaf seeks |
| **Variable phases** | Fixed/assigned $\to$ intersection vars $\to$ dedicated enumeration loop | Join DFS (`levels`) $\to$ dedicated `enum_groups` odometer with `probe_prefix_in_leaf`, unreferenced anon pruning, and outer-depth `known_singleton` caching |
| **Seek primitive** | Leaf binary search / galloping + parent directory stack | 3-tier `seek_and_peek_cached`: (1) compressed branchless `u64`/`u128` gallop/binary search in pinned leaf, (2) cached `parent_dir`, (3) zero-clone cached root descent via `BptQueryCache<N>` |
| **Intersection pruning** | Standard $m$-way Leapfrog + cardinality ordering | Cardinality-aware connected ordering + sparsest-first `leapfrog_next` + identical-prefix `LeapfrogFollower` deduplication + two-stage bound-first lazy `level == 0` probing |
| **Code specialization** | C++ templates / virtual `LeapfrogIter` | Const-generic `BptTrieIter<N>` devirtualized via `ConcreteTrieIter` (`W10`/`W19`/`W22`) |
| **Edge permutations** | Up to 6–16 quad permutations | 5 sorted 22-byte edge B+Trees + 2 node-label trees + 2 property value-lookup trees |

### 7.2 Empirical Performance Lessons (`benches/leapfrog_bench.rs`)

Measured on a deterministic 1,213,568-edge, 50,000-node property graph (256 MB warm pool, 5 measured iterations):
- **Overall 10-query suite:** `3,613.89 ms -> 462.85 ms` (**7.81× faster**), buffer-pool `get_page` hits `17,822,792 -> 6,363` (**2,801× fewer**).
- **Dense cyclic workloads:** `clique4_link` `2,150.11 ms -> 297.23 ms` (**7.23×**), `triangle_dense_link` `835.54 ms -> 150.97 ms` (**5.53×**), `hub_anchored_triangle` **5.60×**, `multigraph_parallel_edges` **12.38×**.
- **Skewed / selective workloads:** `triangle_skewed_rare_edge` **86×**, `selective_prop_triangle` **259×**, `cartesian_hazard_bridge` **362×**, `selective_prop_lower_degree` **3,611×**.

Equally useful for future contributors are the **rejected optimizations** that regressed empirically and were reverted:

1. **LTO (`lto = "fat"`, `codegen-units = 1`):** Increased release compile time `4.6×` (`12s -> 56s`) with `0.99×` runtime change. Because `BptTrieIter<N>`, `BptIter<N>`, `BPlusTreeLeaf<N>`, and `BPlusTreeDir<N>` are const-generic, Rust already monomorphizes and inlines them into the caller's CGU without LTO.
2. **Lock-free `ReadSnapshot` bypassing `RwLock::read`:** Replacing uncontended `std::sync::RwLock` (Win32 `SRWLock`, ~2–3 ns) with an atomic `snapshot_gate` + `UnsafeCell` regressed (`0.98×`) due to per-`next()` `Arc`/atomic gate bookkeeping and extra `Option` branching.
3. **In-place backward repositioning on `level == 0` reopens:** Trying to check the previous leaf and `parent_dir` before root descent on `open_level(0)` regressed (`0.99×` overall, `0.70×` on skewed graphs) whenever random edges jumped across the node space, adding extra failed locks before root descent.
4. **Manual scalar `u128`/`u64` directory key comparison:** Replacing `&[u8; N]` comparison (`k <= target`) in `BPlusTreeDir::search_child_index_in` with a manual `u128` loop regressed (`0.97×`) because LLVM already compiles fixed-size `[u8; N]` comparisons to tight branchless SIMD/register code.

### 7.3 Future Work

1. **Hybrid / mixed BGP plans:** Instead of falling back to `GreedyOptimizer` for the entire BGP when a single range predicate, RPQ, self-loop, or 0-free-var existence check is present, run `LeapfrogJoin` on the eligible multi-way core and attach remaining predicates via `IndexNestedLoopJoinId` (or enforce self-loop equality directly on a single `BptTrieIter`).
2. **Optional 6th edge permutation (`from_label_to_edge`):** Would allow Leapfrog to cover free-label edge patterns ordered `(From, Label, To)` without falling back to `GreedyOptimizer`.
3. **Batched / vectorized `BindingId` emission:** For queries returning hundreds of thousands of rows (like `clique4_link` / `triangle_dense_link`), amortizing `BGPIter::next` / `ProjectIter::next` virtual call overhead across small blocks of `BindingId` rows could reduce post-join materialization cost.
