# Search Subsystem Architecture (Developer & AI Agent Reference)

This document is the technical reference for `tucodb`'s search stack: **TextTrie** (`TEXT_SEARCH`), **BM25 Sparse Search** (`BM25_SEARCH`), **Dense Tensor Nearest Neighbor** (`TensorTopKScan`), and **Hybrid Search** (`HYBRID_SEARCH`). It covers storage formats, execution algorithms, invariants, parser/optimizer hooks, and planned extension points.

---

## 1. Subsystem Map

| Component | Source Files | Targeted Tests |
| :--- | :--- | :--- |
| **Text Analysis** (Normalization, Tokenization, Stopwords, Stemming) | `src/storage/text_search/normalize.rs`, `src/storage/text_search/tokenize.rs`, `src/storage/sparse_search/stopwords.rs`, `src/storage/sparse_search/stem.rs` | `cargo test -q --lib text_search`, `cargo test -q --lib sparse_search` |
| **TextTrie Index** (`IndexKind::TextTrie`) | `src/storage/text_search/trie.rs`, `src/storage/text_search/index.rs`, `src/query/executor/binding_iter/text_search_scan.rs` | `cargo test -q --test text_index_test`, `scripts\run-tests.cmd --no-color --failures-only text_search` |
| **BM25 Sparse Index, Blocks & MaxScore** (`IndexKind::Bm25`) | `src/storage/sparse_search/bm25.rs`, `src/storage/sparse_search/blocks.rs`, `src/storage/sparse_search/cursor.rs`, `src/query/expr/bm25_score.rs`, `src/query/executor/binding_iter/bm25_search_scan.rs` | `cargo test -q --test bm25_hybrid_test --test explain_test`, `scripts\run-tests.cmd --no-color --failures-only bm25` |
| **Transactional B+Tree Bulk Loader** | `src/storage/bplus_tree/bulk_load.rs` (`bulk_load_into_buffer_manager`), `src/storage/bplus_tree/tree.rs` | `cargo test -q --test bulk_load_test --test bm25_hybrid_test` |
| **Dense Tensor Storage & NN Scan** | `src/catalog/tensor.rs`, `src/storage/tensor_store.rs`, `src/query/executor/binding_iter/tensor_top_k_scan.rs`, `src/query/optimizer/plans/tensor_exact_plan.rs` | `cargo test -q --test tensor_test`, `scripts\run-tests.cmd --no-color --failures-only tensors` |
| **Hybrid Fusion & Executor** | `src/storage/sparse_search/hybrid.rs`, `src/query/executor/binding_iter/hybrid_search_scan.rs` | `cargo test -q --lib sparse_search --test bm25_hybrid_test`, `scripts\run-tests.cmd --no-color --failures-only hybrid_search` |
| **Catalog Registry & Hooks** | `src/catalog/stats.rs`, `src/catalog/index_hook.rs`, `src/catalog/graph_catalog.rs` | `cargo test -q --test embedded_db_test --test transaction_test` |
| **MQL Parser, AST, Optimizer & DDL** | `src/query/parser/mod.rs`, `src/query/logical/op.rs`, `src/query/logical/update.rs`, `src/query/optimizer/mod.rs`, `src/query/executor/update.rs` | `cargo test -q --test parser_test --test update_test` |

---

## 2. High-Level Architecture

```mermaid
flowchart TD
    MQL["MQL Parser: DDL, CALL TEXT/BM25/HYBRID_SEARCH, Tensor ORDER BY LIMIT"]
    MQL --> Opt["Optimizer (src/query/optimizer/mod.rs)"]

    Opt --> TextScan["TextSearchScan"]
    Opt --> Bm25Scan["Bm25SearchScan"]
    Opt --> TensorScan["TensorTopKScan (try_build_tensor_top_k_scan)"]
    Opt --> HybridScan["HybridSearchScan (parallel sparse + dense + fusion)"]

    HybridScan --> Filter["Shared EntityFilter (All | Bitset | SortedIds)"]
    HybridScan --> Bm25Idx["Bm25Index (MaxScore over PostingCursor)"]
    HybridScan --> TensorStore["TensorStore (parallel_top_k_scan + distance_to_slot backfill)"]
    HybridScan --> Fusion["fuse_hybrid_results (RRF | Linear Min-Max | DBSF)"]

    TextScan --> TextIdx["TextIndex (PagedTrie + 14B B+Tree)"]
    Bm25Scan --> Bm25Idx
    TensorScan --> TensorStore

    TextIdx --> BM["BufferManager (4 KB pages, ACID journal)"]
    Bm25Idx --> BM
    BM --> DB[("Single *.db File")]
    TensorStore --> BM
```

### Key Architectural Invariant
- **TextTrie** and **BM25** live entirely inside the single `.db` file on `BufferManager` 4 KB pages. All writes go through `PageGuard::write()`, so page-level rollback journals, crash recovery, and `PageAllocator` page reclamation work automatically with zero index-specific undo logging.
- **Dense Tensors** live in the same `.db` file, in extents of consecutive pages per class (key, node|edge, type). Their header and directory pages go through the `BufferManager` and its journal; vector bytes are read and written directly, only into slots no committed state refers to (§5.1).

---

## 3. Text Index Internals (`IndexKind::TextTrie`)

Files: [`src/storage/text_search/trie.rs`](../../src/storage/text_search/trie.rs), [`src/storage/text_search/index.rs`](../../src/storage/text_search/index.rs), [`src/query/executor/binding_iter/text_search_scan.rs`](../../src/query/executor/binding_iter/text_search_scan.rs).

### 3.1 On-Disk Structures
`SecondaryIndexMeta` stores:
- `kind = IndexKind::TextTrie (1)`
- `root_page = PagedTrie` header page number
- `aux_page = BPlusTree<14>` root page number
- `config = [version=1, normalize_u8, tokenize_u8]` (3 bytes)

1. **`PagedTrie`**: Compact radix trie allocated in power-of-2 slot bins (`32..4092` bytes) inside 4 KB data pages, with per-bin free lists stored in its header page.
   - Each node stores `trie_id: u32`, `doc_count: u32`, `capacity: u16`, `str_len: u8`, `child_count: u16`, UTF-8 edge bytes, and sorted `(byte, TriePtr)` children.
   - Header tracks `indexed_elements` and `indexed_tokens` (**note:** in `TextIndex`, `indexed_tokens` counts *unique* tokens per document, not total occurrences).
   - Supports exact (`Match`), `Prefix`, and character-level UTF-8 Levenshtein fuzzy search (`max_errors > 0`).
2. **Postings `BPlusTree<14>`**:
   - Record layout: `[trie_id: 4B BE | score: 4B BE | entity_id: 6B BE]`.
   - `score = compute_token_score(token_count, total_tokens)` in `[0, u32::MAX]` where `0` is best (static ratio baked at insert time; lower is better).

### 3.2 Retrieval & Mutation
- Single-token exact match streams directly in `(score ASC, entity_id ASC)` order from `BPlusTree<14>`.
- Multi-token searches deduplicate normalized query tokens (preserving first-occurrence order) and combine per-token matches according to `TokenMatch`: `TokenMatch::All` (default, `tokens="all"`) intersects candidates starting from the rarest token (`sum(doc_count)` across each token's `TrieMatch`es) with fast-fail on empty tokens, while `TokenMatch::Any` (`tokens="any"`) unions matches into `HashMap<u64, EntityAccum>`. Both rank by `(matched_tokens DESC, missing_weight ASC, total_errors ASC, avg_score ASC, avg_matched_chars ASC, entity_id ASC)`.
- `TextIndexHook` implements `SecondaryIndex::on_event` for `NodePropertySet/Removed` and `EdgePropertySet/Removed`. Deletes reconstruct exact `(trie_id, score, entity_id)` tuples from `old_value` (no forward index required).

---

## 4. BM25 Sparse Search Internals (`IndexKind::Bm25`)

Files: [`src/storage/sparse_search/bm25.rs`](../../src/storage/sparse_search/bm25.rs), [`src/storage/sparse_search/blocks.rs`](../../src/storage/sparse_search/blocks.rs), [`src/storage/sparse_search/cursor.rs`](../../src/storage/sparse_search/cursor.rs), [`src/storage/sparse_search/stem.rs`](../../src/storage/sparse_search/stem.rs), [`src/storage/sparse_search/stopwords.rs`](../../src/storage/sparse_search/stopwords.rs), [`src/query/expr/bm25_score.rs`](../../src/query/expr/bm25_score.rs), [`src/query/executor/binding_iter/bm25_search_scan.rs`](../../src/query/executor/binding_iter/bm25_search_scan.rs).

### 4.1 On-Disk Layout

Every BM25 index lives entirely inside the single `.db` file as standard **4 KB `BufferManager` pages**—there are no sidecar files and no separate WAL. From Page 0 down to individual postings, the persistent pointer graph is:

```mermaid
flowchart LR
    Cat["Page 0 / Continuation: SecondaryIndexMeta (kind=2, root_page, Bm25Config 26B)"]
    Hdr["BM25 Header Page (4 KB): magic, version, backend_kind, 3 sub-roots, N, total_tokens"]
    Trie["Vocabulary: PagedTrie (header + slotted 4 KB pages, token -> term_id, df)"]
    Stats["Term Stats: BPlusTree(8) (term_id 4B, max_tf 2B, min_doc_len 2B)"]
    Bpt["Backend 1 (bpt): BPlusTree(14) (term_id 4B, entity_id 6B, tf 2B, doc_len 2B)"]
    Dir["Backend 2 (blocks): BPlusTree(26) block directory (1 record per <=128-doc block)"]
    Blk["Block Pages (4 KB each): 6B header + LEB128 (doc_delta, tf, doc_len)"]

    Cat -->|"root_page"| Hdr
    Hdr -->|"trie_header_page"| Trie
    Hdr -->|"term_stats_root_page"| Stats
    Hdr -->|"postings_root_page (backend=1)"| Bpt
    Hdr -->|"postings_root_page (backend=2)"| Dir
    Dir -->|"block_page"| Blk
```

#### 1. Catalog Descriptor (`SecondaryIndexMeta`) & `Bm25Config`
Stored in Page 0's `CatalogStats` (spilling to catalog continuation pages if needed):
- `kind = IndexKind::Bm25 (2)`
- `target = IndexTarget::NodeProperty | IndexTarget::EdgeProperty`
- `key_or_label` = indexed property name (string)
- `root_page` = page number of the **BM25 Header Page**
- `aux_page` = `0` (unused; all sub-tree roots live in the BM25 Header Page)
- `config` = encoded `Bm25Config` (**26 bytes** in v3; decoders accept v1/v2/v3):

| Offset | Size | Type | Field | Notes |
| :--- | :---: | :--- | :--- | :--- |
| `0..4` | 4 B | `[u8; 4]` | `magic` | `b"BM25"` |
| `4` | 1 B | `u8` | `version` | `1` (24 B), `2` (25 B), or `3` (26 B, current) |
| `5` | 1 B | `u8` | `normalize` | `NormalizeType as u8` |
| `6` | 1 B | `u8` | `tokenize` | `TokenizeType as u8` |
| `7` | 1 B | `u8` | `stopwords` | `StopwordList as u8` (`0=None`, `1=English`, `2=Spanish`) |
| `8..16` | 8 B | `f64 LE` | `k1` | Default TF saturation (`>= 0.0`, finite; default `1.2`) |
| `16..24` | 8 B | `f64 LE` | `b` | Default length normalization (`0.0..=1.0`; default `0.75`) |
| `24` | 1 B | `u8` | `backend` | v2+: `1 = Bpt`, `2 = Blocks` (v1 defaults to `Bpt`) |
| `25` | 1 B | `u8` | `stemmer` | v3+: `0 = None`, `1 = English`, `2 = Spanish` (v1/v2 default to `None`) |

> **Catalog sync invariant:** `GraphCatalog::sync_bm25_indexes_from_stats` checks `Bm25Config::is_encoded_config(&meta.config)` (≥24 bytes starting with `b"BM25"`) before opening a `Bm25Index`. This preserves compatibility with callers registering placeholder `SecondaryIndexMeta` entries with `IndexKind::Bm25` and arbitrary raw config bytes.

#### 2. BM25 Header Page (4096 bytes)
Allocated as one dedicated page pointed to by `SecondaryIndexMeta::root_page`. Unused bytes (`9..12` and `40..4096`) are zero-filled.

| Offset | Size | Type | Field | Purpose |
| :--- | :---: | :--- | :--- | :--- |
| `0..4` | 4 B | `[u8; 4]` | `magic` | `b"BM25"` |
| `4..8` | 4 B | `u32 LE` | `version` | `1` (`BM25_HEADER_VERSION`) |
| `8` | 1 B | `u8` | `backend_kind` | `1 = BPlusTree<14>` (`"bpt"`), `2 = BlockStore` (`"blocks"`) |
| `9..12` | 3 B | `[u8; 3]` | *reserved* | Zero-padded for 4-byte alignment |
| `12..16` | 4 B | `u32 LE` | `trie_header_page` | Root header page of the `PagedTrie` vocabulary |
| `16..20` | 4 B | `u32 LE` | `postings_root_page` | Root page of `BPlusTree<14>` (backend 1) or `BPlusTree<26>` block directory (backend 2) |
| `20..24` | 4 B | `u32 LE` | `term_stats_root_page` | Root page of `BPlusTree<8>` upper-bound stats (atomically swapped on `REINDEX`) |
| `24..32` | 8 B | `u64 LE` | `doc_count` ($N$) | Number of indexed documents (entities with ≥ 1 kept token) |
| `32..40` | 8 B | `u64 LE` | `total_tokens` | Sum of clamped `doc_len` across indexed docs ($\text{avgdl} = \text{total\_tokens} / N$) |
| `40..4096` | 4056 B | `[u8]` | *reserved* | Zero-filled for future header metadata |

#### 3. Sub-Structure 1 — Vocabulary (`PagedTrie`)
Unmodified `PagedTrie` v1 ([`src/storage/text_search/trie.rs`](../../src/storage/text_search/trie.rs)) mapping each analyzed (tokenized → normalized → stopword-filtered → stemmed) UTF-8 token to `(term_id: u32, df: u32)`:
- **Trie Header Page (4 KB):** `[0..4] "TRIE" | [4..8] version=1 u32 LE | [8..12] first_data_page | [12..16] last_data_page | [16..20] last_page_offset | [20..24] next_trie_id | [24..30] root_ptr (TriePtr: page u32 LE + offset u16 LE) | [32..40] indexed_elements u64 LE | [40..48] indexed_tokens u64 LE | [48..96] 8×6B free-bin head pointers`.
- **Trie Data Pages (4 KB each):** `[0..4] next_data_page u32 LE` followed by 4092 bytes partitioned into power-of-2 slot bins (`32, 64, 128, 256, 512, 1024, 2048, 4092` bytes). Each node holds a 13-byte header (`trie_id u32 LE`, `doc_count u32 LE`, `capacity u16 LE`, `str_len u8`, `child_count u16 LE`), edge UTF-8 bytes (≤ 255 B), and sorted 7-byte `(edge_byte, TriePtr)` child entries.
- **DF Invariant (T2):** `node.doc_count` (`df`) always equals the exact number of postings stored for `term_id`. An insert whose posting already exists (repeated key in a pre-I1 database) undoes its increment; `bulk_build` deduplicates identical postings and decrements `df` accordingly; removals decrement `df` only when a posting was actually deleted (`PagedTrie::remove_posting_with`, single trie walk).

#### 4. Sub-Structure 2 — Term Upper-Bound Stats (`BPlusTree<8>`)
One fixed 8-byte Big-Endian record per active `term_id`:

| Offset | Size | Type | Field |
| :--- | :---: | :--- | :--- |
| `0..4` | 4 B | `u32 BE` | `term_id` |
| `4..6` | 2 B | `u16 BE` | `max_tf` (highest observed term frequency for `term_id`) |
| `6..8` | 2 B | `u16 BE` | `min_doc_len` (shortest observed document length containing `term_id`) |

- **Exact Live Upper-Bound Invariant:** BM25 TF-norm $f(tf, L) = \frac{tf(k_1 + 1)}{tf + k_1(1 - b + b \cdot L / \text{avgdl})}$ is monotonically increasing in $tf$ and non-increasing in $L$. Therefore $\text{UB}(t) = \text{IDF}(t; N, df) \cdot qtf \cdot f(\text{max\_tf}, \text{min\_doc\_len})$ is a **guaranteed exact upper bound** even as `avgdl` shifts over updates or when a query overrides `k1`/`b`.
- **Incremental Updates & `REINDEX`:** Inserts expand `(max_tf, min_doc_len)` in $O(1)$ (rewriting the 8-byte record only when an extremum changes). Deletes leave bounds untouched—monotonically conservative ($O(1)$ delete, retrieval stays 100% exact). `REINDEX "name"` scans postings once, bulk-loads a tight `BPlusTree<8>`, swaps `term_stats_root_page` in the header page, and frees the old tree's pages.

#### 5. Sub-Structure 3 — Postings (`PostingsStore`)
Two interchangeable physical backends behind the `PostingsStore` enum and `PostingCursor` trait:

- **Backend 1 (`backend_kind = 1`, `"bpt"`, default) — `BPlusTree<14>`:**
  One 14-byte Big-Endian record per `(term_id, entity_id)` posting, ordered lexicographically by `(term_id ASC, entity_id ASC, tf ASC, doc_len ASC)`:

  | Offset | Size | Type | Field |
  | :--- | :---: | :--- | :--- |
  | `0..4` | 4 B | `u32 BE` | `term_id` |
  | `4..10` | 6 B | `u48 BE` | `entity_id` (6-byte `NodeId` or `EdgeId`) |
  | `10..12` | 2 B | `u16 BE` | `tf` (term frequency in this doc, clamped at `u16::MAX`) |
  | `12..14` | 2 B | `u16 BE` | `doc_len` (total kept tokens in this doc, clamped at `u16::MAX`) |

  B+Tree leaves apply byte-level prefix compression (`BptLeaf`), so repeated `term_id` and upper `entity_id` bytes within a leaf are stored once in the leaf header.

- **Backend 2 (`backend_kind = 2`, `"blocks"`) — `BlockStore` (`BPlusTree<26>` directory + 4 KB block pages):**
  Splits each term's doc-ID-ordered posting list into contiguous blocks of up to **`BLOCK_CAPACITY = 128`** postings (see §4.6 for operational details):
  - **Block Directory (`BPlusTree<26>`, rooted at `postings_root_page`):** One 26-byte Big-Endian record per block, ordered by `(term_id ASC, first_doc_id ASC)`:

    | Offset | Size | Type | Field |
    | :--- | :---: | :--- | :--- |
    | `0..4` | 4 B | `u32 BE` | `term_id` |
    | `4..10` | 6 B | `u48 BE` | `first_doc_id` (minimum `entity_id` in this block) |
    | `10..14` | 4 B | `u32 BE` | `block_page` (page number of the 4 KB block page) |
    | `14..16` | 2 B | `u16 BE` | `num_docs` (`1..=128`) |
    | `16..18` | 2 B | `u16 BE` | `max_tf` (exact max `tf` within this block) |
    | `18..20` | 2 B | `u16 BE` | `min_doc_len` (exact min `doc_len` within this block) |
    | `20..26` | 6 B | `u48 BE` | `last_doc_id` (maximum `entity_id` in this block) |

  - **Block Page (4096 bytes, one page per block):**

    | Offset | Size | Type | Field |
    | :--- | :---: | :--- | :--- |
    | `0..2` | 2 B | `u16 LE` | `num_docs` (`1..=128`; validated on decode) |
    | `2..4` | 2 B | `u16 LE` | `max_tf` |
    | `4..6` | 2 B | `u16 LE` | `min_doc_len` |
    | `6..` | var | LEB128 | `num_docs` triples: `varint(doc_delta), varint(tf), varint(doc_len)` |

    The first `doc_delta` is the absolute `entity_id`; each subsequent delta is `doc_id - prev_doc_id` (unsigned LEB128). Worst-case payload size is `128 × (7 + 3 + 3) + 6 = 1670 B <= 4096 B`, so a valid block is mathematically guaranteed never to overflow one 4 KB page. Remaining bytes on the page are zeroed.

#### 6. Durability, Transactions & Page Reclamation
- **ACID & crash recovery:** Every page in the header, trie, term-stats B+Tree, postings B+Tree, block directory, and block pages is read/written through `BufferManager` + `PageGuard::write()`. Write transactions record pre-images in the page-level rollback journal automatically; on rollback or crash recovery, `BufferManager` restores the pages and `GraphCatalog::reload_in_memory_state()` reopens live `Bm25Index` handles from the restored headers.
- **Page reclamation:** Pages are freed back into Page 0's `PageAllocator` free list (reused by `BufferManager::allocate_page`) on:
  1. `DROP BM25 INDEX` (`Bm25Index::free_all_pages` frees header + trie + all postings/directory/block pages + term-stats tree),
  2. `REINDEX` (`GraphCatalog::refresh_bm25_stats` frees the superseded `term_stats` tree after updating the header), and
  3. Block-emptying deletes in backend 2 (`BlockStore::remove_posting` frees the emptied block page through `PageReclaim`).

### 4.2 Design Justification — Why These Structures?

Each component of the BM25 on-disk format is chosen to fit TucoDB's single-file, 4 KB-paged, ACID-transactional architecture rather than mimicking an immutable-segment search engine (like Lucene):

| Structure / Choice | Why we use it | Alternatives rejected & trade-offs |
| :--- | :--- | :--- |
| **Dedicated BM25 Header Page** (`root_page` → 4 KB header) | Keeps `SecondaryIndexMeta` generic across index kinds (`root_page` only), localizes `doc_count`/`total_tokens` counter updates to one page instead of dirtying Page 0 on every write, and lets `REINDEX` swap `term_stats_root_page` atomically in a single page write. | Storing 3 root pointers + 2 `u64` counters inside Page 0 `CatalogStats` would bloat catalog metadata and force Page 0 rewrites on every document mutation. |
| **`PagedTrie` for Vocabulary** (`token → (term_id, df)`) | Already proven in `TextIndex`; maps variable-length UTF-8 strings directly to compact 4-byte `term_id`s with prefix sharing, stores `df` inline on the terminal node (one lookup fetches both `term_id` and `df`), and journals natively through `BufferManager`. | A string-keyed B+Tree cannot hold variable-length keys in TucoDB's fixed-width `BPlusTree<N>` without external string indirection (`StrExt` extra hops); an on-disk hash table loses sorted iteration and deterministic term-id ordering. |
| **Fixed-width `BPlusTree<N>` with Big-Endian keys** (`BPlusTree<14>`, `<8>`, `<26>`) | Reuses TucoDB's core B+Tree engine (prefix-compressed leaves, bottom-up transactional bulk loader, page-level rollback journal). Big-Endian encoding allows raw `[u8; N]` lexicographic comparison, giving exact `(term_id ASC, entity_id ASC)` order, $O(\log_B N)$ point probes (`BM25_SCORE`, hybrid backfill), monotonic `seek()` (MaxScore), and live $O(\log_B N)$ `INSERT`/`SET`/`DELETE` without compaction. | Append-only LSM / Lucene segments require tombstones, multi-segment merge/compaction, and a separate transactional recovery layer; they also penalize live per-row point probes (`BM25_SCORE`) across $S$ unmerged segments. |
| **Inline `doc_len: u16` in every posting** | Eliminates a random secondary lookup per scored posting in the MaxScore inner loop; keeps scores exact as `avgdl` drifts and under per-query `k1`/`b` overrides; makes deletes self-contained from `old_value`. Clamping at `u16::MAX` (65,535 tokens) covers virtually all graph text properties in 2 bytes (often 1 byte after LEB128 varint in backend 2). | A separate `entity_id → doc_len` table adds a random page read per scored candidate; precomputed quantized impact scores break live `avgdl` updates and query-time `k1`/`b` overrides. |
| **Separate `BPlusTree<8>` for `(max_tf, min_doc_len)`** | Stores parameter-independent extrema rather than a baked float `max_impact`, so upper bounds stay mathematically exact under any query-time `k1`/`b` and shifting `avgdl`. Keeping it outside `PagedTrie` preserves `PagedTrie` v1 compatibility with `TextIndex` and lets `REINDEX` rebuild and swap the entire stats tree in one pass without touching vocabulary or postings. | Storing a float `max_score` invalidates on `k1`/`b`/`avgdl` changes; maintaining exact extrema on delete would require a per-term heap of all `(tf, doc_len)` pairs (prohibitive storage/write cost); embedding bounds in `PagedTrie` would fork the trie format. |
| **Dual Postings Backends (`bpt` vs `blocks`)** | `"bpt"` (`BPlusTree<14>`) minimizes write amplification (one 14 B record touched per update) and avoids allocating a 4 KB page for rare 1-doc terms—best for small or write-heavy indexes. `"blocks"` (`BlockStore`) amortizes one 4 KB page read over up to 128 varint-compressed postings (~1.7× faster top-k at 20k docs) while storing `(first_doc, last_doc, max_tf, min_doc_len)` in the 26 B directory record so `seek()` skips entire blocks using only directory leaves (zero block-page I/O) and exposes exact per-block bounds for Block-Max WAND. | Forcing `"blocks"` on every index wastes space on tiny/high-cardinality vocabularies (1 page per singleton term) and increases per-update page rewrites; forcing `"bpt"` leaves read locality and block-level skipping on the table for large corpora. |
| **128-doc LEB128 blocks + asymmetric split policy** | 128 postings is small enough for sub-microsecond block decode and guarantees worst-case payload `128 × 13 + 6 = 1670 B < 4096 B` (single-page invariant, no multi-page overflow), yet large enough to shrink the directory ~100×. LEB128 is simple, branch-light, and handles arbitrary 48-bit deltas without bit-packing complexity. Splitting at `BLOCK_CAPACITY` on right-edge appends keeps sequential builds ~100% full, while splitting at `BLOCK_CAPACITY / 2` on interior inserts prevents 1-doc page explosion. | PForDelta / SIMD-BP128 adds codec complexity and alignment constraints for modest gains over LEB128 at our current scale (can still be added as a future backend kind if benches justify). |
| **Mixed Endianness (BE in B+Trees, LE in headers/blocks)** | `BPlusTree<N>` compares fixed-size `[u8; N]` records byte-by-byte, requiring Big-Endian for numeric order preservation. Header pages, `PagedTrie` nodes, `Bm25Config`, and block-page headers are decoded by fixed byte offset rather than lexicographically compared, so they follow TucoDB's native Little-Endian page convention (matching x86-64/ARM64/WASM). | Uniform BE on header/block fields would require extra byte-swaps with no ordering benefit; LE in B+Trees would break range scans and `seek()`. |
| **No Forward Index (reconstruct on delete from `old_value`)** | `MutationEvent` already supplies `old_value` from `node_key_value`/`edge_key_value`, and the text analyzer (`tokenize → normalize → stopwords → stem`) is strictly deterministic. Re-analyzing `old_value` reproduces the exact `(term_id, entity_id, tf, doc_len)` tuples to remove, saving an entire second copy of the corpus on disk. | Storing a per-document forward posting list duplicates storage and doubles write amplification on every insert/update. |

### 4.3 Transactional Bottom-Up Bulk Loading
On `CREATE BM25 INDEX`, `GraphCatalog::create_bm25_index` scans `key_value_node` or `key_value_edge` for `StrInl..=StrExt` records and calls `Bm25Index::bulk_build`, which sorts postings and term stats in memory and builds the postings store (`BPlusTree<14>` or `BlockStore`) and `term_stats` (`BPlusTree<8>`) via `BPlusTree::bulk_load_into_buffer_manager` ([`src/storage/bplus_tree/bulk_load.rs`](../../src/storage/bplus_tree/bulk_load.rs)).

The scan is allocation-light and touches the trie once per **term**, not per posting:
- One `AnalyzeScratch` (token vector + term-frequency map) is reused across documents; `TokenizeType::tokenize_into` reuses the vector's string buffers.
- Tokens are interned to provisional dense ids on first sight; `df` and `(max_tf, min_doc_len)` bounds accumulate in `Vec`s indexed by provisional id.
- After the scan, final trie ids are assigned in **sorted token order** (deterministic across builds, §4.5) via `PagedTrie::insert_string_with_df` — one insert per term with its pre-counted df. Postings are remapped to final ids, sorted, and deduplicated; duplicate postings (repeated keys in pre-I1 databases) decrement df afterwards (T2).

Unlike offline `bulk_load` (which writes contiguous page ranges to `W: Write`), `bulk_load_into_buffer_manager`:
- Allocates real (potentially non-contiguous, recycled) pages via `BufferManager::allocate_page`,
- Reuses `BptLeafWriter::write_block_to_slice` for full byte-level prefix compression,
- Back-patches `next_leaf` pointers on the previous leaf as each new leaf is allocated,
- Remaps `BptDirWriter` internal `-idx` directory pointers and `0` (first-leaf) sentinel to actual allocated page numbers in `finish_into_buffer_manager`,
- Deduplicates adjacent identical records automatically and preserves full ACID rollback if the transaction aborts.

### 4.4 Retrieval Engine (`PostingCursor` + Exact MaxScore)
[`src/storage/sparse_search/cursor.rs`](../../src/storage/sparse_search/cursor.rs) decouples retrieval from storage and scoring:
- **`PostingPayload`**: `Bm25 { tf: u16, doc_len: u16 }` | `Weight(f32)` (forward-compatible with learned sparse vectors).
- **`PostingCursor` trait**: `term_id()`, `doc_id()`, `payload()`, `next()`, `seek(target_doc_id)`, `upper_bound()`, `score_current()`, plus optional block-level hooks `block_max_bound()` and `block_end_doc_id()`. `term_id()` is the stable term/dimension identifier used for the canonical score summation order (§4.5).
- **`BptBm25Cursor`**: Wraps `BptIter<14>`; `seek()` delegates to `BptIter::seek` (zero-I/O binary search within the current leaf, $O(\log_B N)$ root descent across leaves).
- **`BmwBm25Cursor`**: Wraps `BlockStore` directory iterator + one decoded block; `seek()` binary-searches within the current block and skips intermediate blocks via 26-byte directory records without reading or decoding skipped block pages.
- **IDF formula**: Lucene-style non-negative $\text{IDF}(t) = \ln\!\left(1 + \frac{\max(0, N - df + 0.5)}{df + 0.5}\right)$.
- **MaxScore (`maxscore_top_k_with_floor_and_cancel`, `maxscore_above_threshold_with_cancel`)**:
  1. Drops empty/zero-UB cursors and sorts remaining cursors by `upper_bound ASC`.
  2. Computes cumulative `prefix_ub[i] = sum(UB[0..=i])`.
  3. **Selective filter fast path**: If `EntityFilter::SortedIds` has `< 256` IDs, `selective_seek_top_k` / `selective_seek_above_threshold` seeks cursors directly through the sorted candidate IDs with upfront grand-UB check and per-doc early exit.
  4. **General MaxScore & Block-Max Skipping (BMW)**: Partitions cursors into non-essential `[0..first_essential)` and essential `[first_essential..m)`. Supports an optional minimum score floor `(threshold, inclusive)` so bounded `WHERE ?s > t ORDER BY ?s DESC LIMIT k` starts pruning at `t` and keeps raising `theta` as the Top-K heap fills. Advances `first_essential` whenever `prefix_ub[first_essential] * ulp_slack(m) < theta` (strict `<` with a small relative ULP guard prevents false pruning from IEEE-754 non-associativity between UB-ordered partial sums and canonical `term_id`-ordered sums, guaranteeing exact `(score DESC, entity_id ASC)` tie-breaking and exact `>=` boundaries). When any cursor exposes storage blocks (`block_end_doc_id().is_some()`), both top-k and fixed-threshold retrieval maintain a block-boundary-cached `BmwWindow`: at each window crossing, `recompute` sums `block_max_bound()` across active cursors (first checking essential block bounds plus global `prefix_ub[first_essential - 1]` to skip without touching non-essential cursors, then refining via directory-only `shallow_seek` on non-essential cursors) and skips the entire `[min_doc, win_end]` span whenever the combined bound cannot reach `theta`. Essential cursors whose current block extends past `win_end` are deferred via `min_unskipped` rather than eagerly decoded, so staggered multi-term low-scoring blocks chain-skip with zero block page reads; inside an unskippable window, per-document non-essential probing uses the tighter local `rem_bmax[i]` prefix sums and skips cursors with `bmax[i] == 0.0`. Non-block backends (`"bpt"`) bypass `BmwWindow` completely with zero overhead. Rejects `EntityFilter` misses *before* probing non-essential cursors.
  5. **Canonical recorded scores**: pruning and pre-canonical heap admission use the traversal-order partial sum (with ULP slack), and candidates that pass are re-summed in ascending `term_id` order (generation-stamped contributions) before exact floor/heap admission, so recorded scores are bit-identical to the point-probe paths (§4.5).
- **Stopwords** ([`stopwords.rs`](../../src/storage/sparse_search/stopwords.rs)): Strictly sorted static slices (`ENGLISH_STOPWORDS`, `SPANISH_STOPWORDS`) checked via `binary_search` *after* `NormalizeType::normalize`. Spanish stopwords are pre-folded under `nfkdCasefold` (diacritics stripped, `ñ` kept). With `identity` normalization, `Bm25Config::is_stopword` folds the token with `nfkdCasefold` for the check only, so `The` and `AND` are still dropped while indexed terms keep their exact form.
- **Precomposed letters** ([`normalize_table.rs`](../../src/storage/text_search/normalize_table.rs)): `nfkdCasefold` maps every precomposed Latin, Greek and Cyrillic letter (`U+00C0`–`U+024F`, `U+0370`–`U+04FF`, `U+1E00`–`U+1FFF`) to the same base as its decomposed form, keeping `ñ`. The table is generated by `scripts/gen_normalize_table.py` from Python's `unicodedata`. Indexes built before this table (or, for `identity`, before the stopword fold) may hold terms a rebuild would fold differently; drop and recreate them to pick up the change.

### 4.5 Deterministic Scoring & `PreparedQuery`

[`bm25.rs`](../../src/storage/sparse_search/bm25.rs) prepares a query once per execution:

- **`PreparedQuery { terms, k1, b, avgdl, scoring }`** — `terms: Vec<PreparedTerm { term_id, idf_weight, upper_bound }>` in **ascending `term_id` order**, the canonical summation order shared by MaxScore retrieval, `score_entities` and `score_entity_prepared`. Corpus statistics are snapshotted at preparation; a query execution holds a read permit for its whole lifetime, so the corpus cannot change underneath it. `prepare_query` validates `k1`/`b` overrides with the same messages as `CALL BM25_SEARCH`.
- **`Bm25Scoring`** ([`cursor.rs`](../../src/storage/sparse_search/cursor.rs)) — precomputed TF-normalization constants (`k1+1`, `k1*(1-b)`, `k1*b/avgdl`) for one snapshot. The denominator is reassociated as `tf + (k1*(1-b) + (k1*b/avgdl)*dl)`, so the per-posting hot path does a multiply-add instead of a division. **Every** scoring path (cursors, point probes, upper bounds) uses this same form — that is what keeps scores bit-identical across paths; the reassociation can shift results in the last ulp relative to the naive formula (oracle fixtures track it).
- **Deterministic term ids** — `bulk_build` and `index_str` insert tokens in sorted order, so term-id assignment (and thus the canonical summation order and the last ulp of multi-term scores) is reproducible across builds of the same corpus, independent of `HashMap` iteration order.
- **`score_entity_prepared(prepared, entity_id)`** — exact per-entity score, one posting point probe per prepared term, no per-row allocation. Bit-identical to retrieval.
- **`has_indexable_content(value)`** — whether a string value analyzes to ≥ 1 kept token under the index config. Documents with no kept tokens are never indexed (`index_str` skips them), so under the live index-sync invariant this decides "score 0" vs "not in the index".

### 4.6 Declarative Scoring (`BM25_SCORE`)

Files: [`src/query/expr/bm25_score.rs`](../../src/query/expr/bm25_score.rs), [`src/query/parser/expr_parser.rs`](../../src/query/parser/expr_parser.rs), [`src/query/optimizer/mod.rs`](../../src/query/optimizer/mod.rs).

- **Syntax**: `BM25_SCORE(object, index_name, query [, k1 [, b]])` → `LogicalExpr::Bm25Score`, lowered by `Optimizer::lower_expr` to `Bm25ScoreExpr`. A **literal index name resolves at plan time** (`Bm25IndexArg::Fixed`, unknown names error with the `CALL BM25_SEARCH` message); dynamic names resolve per row (`Bm25IndexArg::Dynamic`).
- **Semantics**: Index resolution, query string type check, and `k1`/`b` validation run up front (so invalid arguments error consistently even on `NULL` or wrong-kind objects). Then returns `NULL` for a null object, wrong node/edge kind vs the index target, or no indexed value; `0.0` for an indexed entity matching no query term; exact `Double` otherwise. The zero-score case reads the property value and checks `has_indexable_content` to distinguish `0.0` from `NULL`; matched rows pay only the posting probes.
- **Caching**: one `PreparedQuery` memoized per expression, re-prepared only when index, query text or `k1`/`b` change between rows.
- **Top-K rewrite**: `Optimizer::try_build_bm25_top_k_scan` hooks the `Op::TopK` dispatch beside `try_build_tensor_top_k_scan`. Preconditions: top-level scope, no `DISTINCT`, single **DESC** sort item (`BM25_SCORE` directly or via a single-binding `LET`), a single-node BGP binding `target_var` with 0+ fixed labels (optionally preceded by `LET` on `UnitTable`), a **literal** index name targeting nodes, and query/`k1`/`b` as literals, params or pre-LET variables (no property reads). It builds `BM25_SEARCH` `CallArgs` with `limit = offset + limit` (short-circuiting `LIMIT 0 OFFSET N` to `limit = 0, offset = 0`); `Bm25SearchScan::with_order_by_rewrite` evaluates the pre-LETs in `begin` and skips `offset` rows. When an unfiltered rewrite returns fewer than `limit + offset` positive hits, `Bm25SearchScan` lazily backfills indexed `0.0` and then unindexed `NULL` nodes matching the BGP filter so the row count and score sequence match the per-row contract (zero overhead when positive hits fill the window). Tie order is `(score DESC, entity_id ASC)` as in `CALL`; the naive `TopK` may pick different entities among exact ties at the LIMIT boundary (the score prefix is identical). EXPLAIN annotates the scan with `[rewritten from ORDER BY BM25_SCORE]`. Anything else keeps the per-row Tier 1 path.
- **Threshold rewrite (Tier 3)**: `try_build_bm25_threshold_scan` hooks `Op::Where`; the TopK path also peels an `Op::Where` directly below it, combining floor + top-k. A single comparison `score > t` / `score >= t` / `t < score` / `t <= score` against the score expression (or its `LET` var) with a finite numeric **literal** `t` becomes `Bm25SearchScan::with_threshold`. Fire rule: strict needs `t >= 0`, inclusive `t > 0` — at/below zero the naive filter admits indexed 0.0 rows the scan never emits. Unbounded `WHERE`-only scans omit the `limit` arg and call `search_above_threshold_with_cancel` (static essential partition); bounded `WHERE ... ORDER BY ... DESC LIMIT k` scans call `search_top_k_above_threshold_with_cancel` so `theta` starts at `t` and keeps rising with the Top-K heap. Results are `(score DESC, entity_id ASC)`. EXPLAIN shows `threshold>t` / `threshold>=t` and `[rewritten from WHERE BM25_SCORE]`.
- **`REINDEX` maintenance**: `UpdateAction::Reindex` (an update statement, so it runs in a write transaction like CREATE/DROP INDEX) → `GraphCatalog::refresh_bm25_stats` → `Bm25Index::rebuild_term_stats`: one full postings pass (`compute_term_bounds`, both backends) accumulates exact `(max_tf, min_doc_len)` per term, bulk-loads a new stats tree, and rewrites the header's stats-root pointer in place. The catalog reopens the index from the header, swaps the cached `Arc` + hook, and reclaims the old stats pages. Postings, vocabulary and scores are untouched; rollback restores everything (`reload_in_memory_state` reopens handles from the restored header). Needed because incremental deletes can only loosen bounds (§4.1).

### 4.7 Block-Compressed Postings Operations (`backend_kind = 2`)

Files: [`src/storage/sparse_search/blocks.rs`](../../src/storage/sparse_search/blocks.rs). Selected at CREATE time with `WITH { backend: "blocks" }` (default `"bpt"` = backend 1); recorded in both the header's `backend_kind` byte and `Bm25Config` (see §4.1 for exact byte layouts and §4.2 for the design rationale). `PostingsStore` dispatches all posting-level operations; `Bm25Cursor` dispatches `PostingCursor`, so MaxScore/threshold retrieval is backend-agnostic and scores stay bit-identical across backends (model-tested under randomized updates).

- **Build (`BlockStore::bulk_build`):** Chunks the sorted, deduplicated postings into ≤128-doc blocks (keeping repeated-key postings for the same `doc_id` in the same block), encodes one 4 KB page each, and bottom-up bulk-loads the `BPlusTree<26>` directory.
- **Cursor (`BmwBm25Cursor`):** Lazily decodes one block at a time into a reusable `Vec` buffer (`decode_page_into`). `new()`, `doc_id()`, `block_max_bound()` (cached per descriptor), `block_end_doc_id()`, and `shallow_seek()` read only the 26-byte directory records without touching any 4 KB block page; `seek()` also stays lazy whenever the target block begins at or after `target_doc_id`, so chain-skipping consecutive blocks reads zero block pages. Block pages are decoded only on `ensure_current_decoded()` (called by retrieval right before `score_current()`), intra-block `seek()`, or `next()` on a multi-doc block (with a cold fallback if a direct caller reads `score_current()`/`payload()` on an undecoded cursor). `blocks_decoded()` exposes the decoded page count for testing.
- **Point probes (`score_entities`, `BM25_SCORE`):** One reverse-range predecessor probe (`get_range_rev` to `(term_id, doc_id)` with payload bytes maximized to `0xFF` so a block starting exactly at `doc_id` is included) + one page decode + binary search.
- **Insert (`BlockStore::insert_posting`):** Rewrites the target block in place; exact-duplicate postings return `false` (T2 `df` rule). Overflow past `BLOCK_CAPACITY` splits at `BLOCK_CAPACITY` for right-edge appends (`pos == BLOCK_CAPACITY`, keeping full blocks on sequential builds) and at `BLOCK_CAPACITY / 2` for interior inserts (preventing 1-doc page explosion), nudging the split index off equal-`doc_id` boundaries when possible.
- **Delete (`BlockStore::remove_posting`):** Reverse-scans candidate directory entries covering `doc_id`, locates the exact `(doc_id, tf, doc_len)` tuple via full-tuple binary search, and rewrites the block with exact recomputed bounds; when a block empties, its directory entry is deleted and its 4 KB page is freed via `PageReclaim` (catalog `PageAllocator` + pinned Page 0). Term-level bounds keep loosen-on-delete semantics until `REINDEX`.
- **Reclaim (`BlockStore::collect_all_pages` / `free_all_pages`):** Collects all directory B+Tree pages plus every block page listed in the directory.

### 4.8 Stemming

[`stem.rs`](../../src/storage/sparse_search/stem.rs) provides `StemmerType { None, English, Spanish }`,
applied in `analyze_text` to kept tokens **after** stopword filtering (stopword lists hold
unstemmed forms), symmetrically at index and query time — so `BM25_SCORE`, `CALL BM25_SEARCH`,
hybrid backfill and the rewrites all see the same terms. Both stemmers expect lowercased tokens
(paired with the default `nfkdCasefold` normalization; non-lowercase tokens under `identity` pass
through unchanged).

- **English**: the classic Porter (1980) algorithm in pure Rust (measure `m`, steps 1a–5b),
  golden-tested against Porter's sample vocabulary. Lowercase ASCII words of ≥ 3 letters are
  stemmed; shorter, non-ASCII, or non-lowercase tokens pass through. Porter is not idempotent
  in general (`agreed → agre → agr`); that matches the reference algorithm.
- **Spanish**: a *simplified* Snowball-inspired stemmer — acute-accent folding up front (`ñ`
  preserved), two-pronoun (`comérselo`, `hablándoselo`) and single-pronoun (`dándome`,
  `comerlo`) stripping with a 4-char verb-base guard, and iterative longest-match suffix
  removal (plurals with phonotactic guards, verb endings, `-idad`/`-ción`/`-mente`) with
  stem-length guards. It is deliberately not the full RV/R1/R2 Snowball machine; consistency
  between documents and queries is what drives recall.

The stemmer, like the normalization table and backend, is immutable per index — changing it
requires drop + recreate. Both `backend` and `stemmer` are persisted in `Bm25Config` v3 (§4.1)
and exposed in `SHOW INDEX`'s `?options` dictionary.

---

## 5. Dense Nearest Neighbor Internals (`TensorStore` & `TensorTopKScan`)

Files: [`src/catalog/tensor.rs`](../../src/catalog/tensor.rs), [`src/storage/tensor_store.rs`](../../src/storage/tensor_store.rs), [`src/query/executor/binding_iter/tensor_top_k_scan.rs`](../../src/query/executor/binding_iter/tensor_top_k_scan.rs), [`src/query/optimizer/mod.rs`](../../src/query/optimizer/mod.rs).

### 5.1 Storage & Transactional Protocol
- A key can hold tensors of several types (`TensorType { dtype, dim }`), up to `MAX_TENSOR_TYPES` (256).
- Tensors live inside the `.db` file. Each **class** `(key_id, node|edge, dtype, dim)` keeps its vectors in **extents** of consecutive pages, so a class has a fixed stride `s = dim * elem_size` ([`src/storage/extent.rs`](../../src/storage/extent.rs)). An extent holds one class only:
  ```text
  [H header pages: 16-byte slot records][D vector pages: packed little-endian f32/f64 vectors]
  slot record:
    [0..6]   entity_id (u48 BE)
    [6]      flag      (1 = alive, 0 = free)
    [7]      reserved  (0)
    [8..16]  norm: f64 LE (when alive) OR next_free: u32 LE, local to the extent (when free)
  ```
  `H = ceil(16 * capacity / 4096)`. Vectors are a plain array that crosses page boundaries. `D` is chosen so the vectors waste almost nothing: the nearest multiple of `s / gcd(s, 4096)` pages to the target if it is within half of it, else the page count with the least waste among `target..=target + 3`, and never fewer pages than one vector. The targets grow 8, 16, 32, … up to 256 pages (1 MiB) per extent.
- **Extent directory:** each class has a chain of pool pages (`[next u32][count u32]` + 24-byte entries: `first_slot, start_page, data_pages, capacity, alive, free_head`), 170 entries per page. Slot ids are global to the class and never reused across extents; a slot is found by binary search on `first_slot`. When an extent's last tensor is freed (at commit), its entry is marked released (`start_page = 0`) and its pages go to the free extents.
- **Free extents:** one list for all classes (`FreeExtents`: start → length). An allocation takes the best fit and splits it, or extends a run that ends at the end of the file, or grows the file. Neighbouring runs merge. They are kept in the catalog as `StatType::FreeExtent` entries. The page free list (`PageAllocator`) and the free extents are separate: extents never mix with B+Tree pages.
- Main `.db` B+Trees (`node_key_value`, `key_value_node`, etc.) store a compact 9-byte reference that includes the type: `[0x20 | dtype (1B), dim - 1 (2B BE), top 2 bytes of hash32 (BE), slot_id (4B BE)]`. The dtype is `0` for `FLOAT32` and `1` for `FLOAT64`; tags `0x22`–`0x2F` are left for more. The hash only narrows exact lookups; candidates are always compared with the stored vector.
- `CatalogStats::tensor_types` persists one `TensorTypeMeta { key_id, ty, node_next_slot, node_dir_root, edge_next_slot, edge_dir_root }` per key and type in Page 0 / continuation pages.
- **Old tensor format:** Tensors used another layout before, under the same format version (1.0). The catalog entry of a tensor key tells them apart (`StatType` 4 before, 5 now): opening a database with old tensors fails with `DatabaseError::OldTensorFormat`, and its data must be imported again. Databases without tensors open unchanged. Older binaries refuse a database with new tensors, because they do not know the new entry.
- **Replacing a tensor:** a slot alive in the committed state is never overwritten. `SET` to a tensor of any type (the same one or another) writes a new slot in the class of the new value and frees the old slot at commit; `SET` to a non-tensor or `REMOVE` frees it at commit. A slot written earlier in the same transaction can be freed right away.
- **I/O and transaction safety:** header and directory pages go through the buffer pool, so the `.db` journal covers them like any other page. Vector bytes are written directly to the file (`BufferManager::write_direct`), only into slots that no committed state refers to (new slots or committed free ones), so they need no undo. New extents are reserved with `BufferManager::reserve_pages` (the journal is synced first and records the old page count, so rollback and recovery truncate them away), and cached frames over their vector pages are dropped (`discard_pages`). Frees are queued in `deferred_frees` and applied at commit: `TensorStoreManager::prepare_commit` writes them into the header pages, releases empty extents, and stores the class headers and free extents in the catalog stats, all before the normal `.db` commit. Rollback restores the pages from the journal and reopens the stores from the catalog.
- **Integrity:** `Database::check_integrity` checks that every referenced slot is ALIVE for the referencing entity, that each extent's free chain holds only FREE slots and its alive count matches, that every slot is referenced or free, and that directory pages, extents and free extents do not overlap each other or any other page.

### 5.2 Fast-Path Execution & Optimizer Rewrite
1. **Zero-materialization expressions (`TensorPropDistanceExpr`)**: When `COSINE_DISTANCE` / `COSINE_SIMILARITY` / `EUCLIDEAN_DISTANCE` / `MANHATTAN_DISTANCE` / `DOT_PRODUCT` references a tensor property, `Optimizer::lower_expr` lowers it to `TensorPropDistanceExpr`, which calls `TensorStore::distance_to_slot`. It reads the vector directly into a thread-local float buffer (`SCRATCH_F32`, `SCRATCH_F64`), with no per-row heap allocations.
2. **Top-K Scan Rewrite (`try_build_tensor_top_k_scan` in [`src/query/optimizer/mod.rs`](../../src/query/optimizer/mod.rs))**:
   - Rewrites `Op::TopK` (fused from `ORDER BY ... LIMIT` by `rewriter.rs`) into `TensorTopKScan` when:
     - Top-level scope (`safe_assigned_vars.is_empty()`), single sort item,
     - Sort expression is a `TensorDistance` (directly or via single-binding `Op::Let`),
     - Child is a single-node BGP with 0+ fixed labels (no edges, properties, ranges, or paths), optionally preceded by `Op::Let` on `UnitTable`,
     - One side of the distance expression is `target_var.<tensor_key>`.
   - The stores with the query tensor's dimension are scanned (`GraphCatalog::tensor_stores_of_dim`, at most one per datatype) and their hits merged (`top_k_scan`). Nodes with a tensor of another dimension, or a value that is not a tensor, get a NULL distance, like nodes without the property.
   - **Adaptive label filtering inside `TensorTopKScan`:**
     - No labels → `TensorStore::parallel_top_k_scan` across all slots (see below).
     - Selective labels (`candidates.len() * 16 < total_slots`) → direct `get_tensor_slot` + `distance_to_slot` probes with bounded `BinaryHeap`.
     - Broad labels → compact `Vec<u64>` bitset (when `max_id < 16_777_216`, ≤ 2 MB) or binary search passed into `parallel_top_k_scan`.
3. **Parallel scan (`TensorStore::parallel_top_k_scan`)**: the unit of work is a **run**: one extent, or several extents of the class that sit next to each other on disk, up to 256 vector pages (1 MiB). With 2048 tensors or more, up to `min(cpus, 16)` workers (at most one per run) take runs from a shared counter. A worker reads the run's slot records through the buffer pool, and if a slot passes the filter, reads the run's vectors with one direct read. Runs where no slot passes are not read.
   - Each worker reads directly into its own float buffer. It also opens the `.db` file itself, because reads through one shared file handle can wait for each other (on Windows they run one at a time). If that fails, or a probe read fails, it uses the buffer manager's handle. On Windows, where locks block other handles, the database locks only one byte past the data (`try_lock_file`), so worker handles can read.
   - Scores are always computed in `f64` (`compute_metric`), and the datatypes can differ. Distances, parsing, hashing and encoding are written once over the `TensorElement` trait (`f32`, `f64`); `TensorSlice` picks the type at runtime.
   - Measure changes with `cargo bench --bench tensor_scan_bench`. It prints a checksum of the hits and their exact scores, to notice when an optimization changes them.

---

## 6. Hybrid Search Internals

Files: [`src/storage/sparse_search/hybrid.rs`](../../src/storage/sparse_search/hybrid.rs), [`src/query/executor/binding_iter/hybrid_search_scan.rs`](../../src/query/executor/binding_iter/hybrid_search_scan.rs).

### 6.1 Execution Pipeline (`HybridSearchScan::begin`)
1. Evaluates all dynamic expressions (`sparse_*`, `dense_*`, `fusion`, `alpha`, `rrf_k`, `oversample`, `limit`, `labels`) against the current `ExecutionContext` (supporting `$params` and upstream `LET`/`MATCH` variables).
2. Resolves `bm25_idx` and checks `is_edge = (bm25_meta.target == IndexTarget::EdgeProperty)` so the dense side always opens the matching node or edge `TensorStore` (preventing node/edge ID collisions). Opens the stores with the `query_tensor`'s dimension, and fails if the property has tensors but none of that dimension.
3. Resolves any label filter **once** via `resolve_entity_filter` (intersecting `label_node` for nodes or `label_from_to_edge` for edges) into a shared `EntityFilter`.
4. Computes `candidate_k = max(limit * oversample, MIN_HYBRID_CANDIDATES (100))` and executes the sparse branch (`Bm25Index::search_top_k`) and dense branch (`run_dense_top_k`) concurrently inside `std::thread::scope`.
5. **Exact Score Backfill (both ways):** When `fusion` is `Linear` or `Dbsf`, any entity present in `sparse_hits` but absent from `dense_hits` is probed via `get_tensor_slot` + `store.distance_to_slot` so its true dense similarity enters normalization instead of `0.0`; and any entity present only in `dense_hits` gets its exact BM25 score from `Bm25Index::score_entities` (one postings probe per query term and entity), so a dense hit that also matches the text is not scored as a non-match.
6. Calls `fuse_hybrid_results`:
   - `dense_to_similarity`: `Cosine -> 1 - d/2`, `CosineSimilarity -> (s + 1)/2`, `Euclidean | Manhattan -> 1 / (1 + d)`, `DotProduct -> d`.
   - `Rrf`: `(1 - alpha) / (rrf_k + r_sparse) + alpha / (rrf_k + r_dense)`.
   - `Linear`: dense similarities are min-max normalized to `[0, 1]` (span ≤ `1e-12` → `1.0`); BM25 scores, which have a natural zero, are divided by their maximum, so the lowest BM25 hit keeps a positive weight. Absent → `0.0`.
   - `Dbsf`: Normalize via `[mean - 3*std, mean + 3*std]` clamped to `[0, 1]` (`std <= 1e-12` → `1.0`), absent → `0.0`.
   - Final sort: `(score DESC, entity_id ASC)`, truncated to `limit`.

### 6.2 Parser & Optimizer Conventions for `CALL` Procedures
- **One list of procedures ([`src/query/procedures/mod.rs`](../../src/query/procedures/mod.rs)):** each `Procedure` declares its name, arguments (`Arg`: name, type, required, optional or with a default), columns and the function or iterator that runs it. Adding one doesn't touch the parser or the planner.
- **Arguments ([`src/query/procedures/args.rs`](../../src/query/procedures/args.rs)):** the parser reads positional values and then `name=value` ones, without knowing the procedure. `name=` can't start an expression, because equality is `==`. `CallArgs::bind` matches them with the declaration while parsing (unknown, repeated and missing names). `CallArgs::evaluate` checks value types when the call runs, because `$params` and `?x.key` have no value before. An argument is `required`, has a fixed `default`, or is `optional`: then the procedure gets `None` if the query leaves it out, and decides (`k1` and `b` come from the index). `NULL` is a type error for all of them.
- **`Op::Call { args: CallArgs, yield_vars }`:** `CallArgs::exprs` walks every argument expression, so `collect_params`, `collect_properties`, and `collect_derived_exprs` never miss one.
- **Downstream `MATCH` compatibility:** The `"object"` yield slot **must** be allocated with `VarType::Node` (reserving 6 bytes in `BindingId`) so downstream `MATCH` patterns joined via `IndexNestedLoopJoin` can probe `NodeId`/`EdgeId` without `BindingId` overlap.
- **Upstream `LET` compatibility:** `Op::Sequence` flushes `apply_pending_properties` onto the left child before `IndexNestedLoopJoin`, so `LET ?seed = P1 CALL HYBRID_SEARCH(..., dense_property="emb", dense_query=?seed.emb)` automatically materializes `?seed.emb` before `HybridSearchScan::begin`.

---

## 7. Extension Points (For Future Work & AI Agents)

1. **Learned Sparse Vectors (SPLADE / BGE-M3 / miniCOIL):**
   - Reuse `PostingCursor` + `maxscore_top_k_with_floor_and_cancel` directly via `PostingPayload::Weight(f32)`.
   - Postings `BPlusTree<14>`: `[dim_id: 4B BE | entity_id: 6B BE | weight: 4B]`.
   - Term upper bounds `BPlusTree<8>`: `[dim_id: 4B BE | max_weight: 4B f32]`.
   - No `PagedTrie` needed for integer dimension IDs; plug straight into `HybridSearchScan`'s sparse branch.
2. **SIMD Block Compression (PForDelta / BP128):**
   - `backend_kind = 2` (`"blocks"`) and whole-block BMW skipping in MaxScore (both top-k and fixed-threshold retrieval, with lazy block decoding, directory-only `shallow_seek`, and deferred essential skipping across staggered blocks) have landed (§4.4, §4.7).
   - Future codec tuning: consider replacing LEB128 VarInt block payloads with PForDelta/SIMD-BP128 only if benchmarks on large corpora show VarInt decoding becoming a bottleneck.
3. **Approximate Nearest Neighbor (ANN) Vector Indexes:**
   - `IndexKind::VectorHnsw = 3` and `IndexKind::VectorIvf = 4` are already reserved in `src/catalog/stats.rs`.
   - Hook into `TensorTopKScan` and `HybridSearchScan::run_dense_top_k`, keeping exact `TensorStore::distance_to_slot` for reranking and hybrid backfill.
4. **Native Multi-Field BM25F:**
   - Stemming (`WITH { stemmer: "en" | "es" }`), declarative `BM25_SCORE(...)`, Top-K / threshold rewrites, and `REINDEX` have landed (§4.6–§4.8).
   - Weighted multi-index composition covers most multi-field use cases today; native BM25F (exact per-field length normalization) would require per-field `(tf, doc_len)` in postings and field weights in `Bm25Config`.

---

## 8. Verification Commands

```powershell
# Fast compile loop
cargo check --tests --message-format=short

# Unit & Rust integration tests for all search subsystems
cargo test -q --lib sparse_search
cargo test -q --test bm25_hybrid_test --test explain_test --test text_index_test --test tensor_test --test bulk_load_test --test parser_test

# E2E MQL integration suites
scripts\run-tests.cmd --no-color --failures-only bm25
scripts\run-tests.cmd --no-color --failures-only hybrid_search
scripts\run-tests.cmd --no-color --failures-only text_search
scripts\run-tests.cmd --no-color --failures-only tensors
```
