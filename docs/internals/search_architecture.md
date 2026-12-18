# Search Subsystem Architecture (Developer & AI Agent Reference)

This document is the technical reference for `tucodb`'s search stack: **TextTrie** (`TEXT_SEARCH`), **BM25 Sparse Search** (`BM25_SEARCH`), **Dense Tensor Nearest Neighbor** (`TensorTopKScan`), and **Hybrid Search** (`HYBRID_SEARCH`). It covers storage formats, execution algorithms, invariants, parser/optimizer hooks, and planned extension points.

---

## 1. Subsystem Map

| Component | Source Files | Targeted Tests |
| :--- | :--- | :--- |
| **Text Analysis** (Normalization, Tokenization, Stopwords) | `src/storage/text_search/normalize.rs`, `src/storage/text_search/tokenize.rs`, `src/storage/sparse_search/stopwords.rs` | `cargo test -q --lib text_search`, `cargo test -q --lib sparse_search` |
| **TextTrie Index** (`IndexKind::TextTrie`) | `src/storage/text_search/trie.rs`, `src/storage/text_search/index.rs`, `src/query/executor/binding_iter/text_search_scan.rs` | `cargo test -q --test text_index_test`, `scripts\run-tests.cmd --no-color --failures-only text_search` |
| **BM25 Sparse Index & MaxScore** (`IndexKind::Bm25`) | `src/storage/sparse_search/bm25.rs`, `src/storage/sparse_search/cursor.rs`, `src/query/executor/binding_iter/bm25_search_scan.rs` | `cargo test -q --test bm25_hybrid_test`, `scripts\run-tests.cmd --no-color --failures-only hybrid_search` |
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
- Multi-token and fuzzy/prefix searches accumulate into a `HashMap<u64, EntityAccum>` and rank by `(matched_tokens DESC, missing_weight ASC, total_errors ASC, avg_score ASC, avg_matched_chars ASC, entity_id ASC)`.
- `TextIndexHook` implements `SecondaryIndex::on_event` for `NodePropertySet/Removed` and `EdgePropertySet/Removed`. Deletes reconstruct exact `(trie_id, score, entity_id)` tuples from `old_value` (no forward index required).

---

## 4. BM25 Sparse Search Internals (`IndexKind::Bm25`)

Files: [`src/storage/sparse_search/bm25.rs`](../../src/storage/sparse_search/bm25.rs), [`src/storage/sparse_search/cursor.rs`](../../src/storage/sparse_search/cursor.rs), [`src/storage/sparse_search/stopwords.rs`](../../src/storage/sparse_search/stopwords.rs), [`src/query/executor/binding_iter/bm25_search_scan.rs`](../../src/query/executor/binding_iter/bm25_search_scan.rs).

### 4.1 On-Disk Layout

`SecondaryIndexMeta` stores:
- `kind = IndexKind::Bm25 (2)`
- `root_page` = BM25 Header Page number
- `aux_page` = `0` (reserved)
- `config` = 24-byte encoded `Bm25Config`:
  ```text
  [0..4]   magic       = b"BM25"
  [4]      version     = 1u8
  [5]      normalize   = NormalizeType as u8
  [6]      tokenize    = TokenizeType as u8
  [7]      stopwords   = StopwordList as u8 (0=None, 1=English, 2=Spanish)
  [8..16]  k1          = f64 LE
  [16..24] b           = f64 LE
  ```
  > **Catalog sync invariant:** `GraphCatalog::sync_bm25_indexes_from_stats` checks `Bm25Config::is_encoded_config(&meta.config)` (24+ bytes with `b"BM25"` magic) before opening a `Bm25Index`. This preserves backwards compatibility with tests/callers registering custom placeholder `SecondaryIndexMeta` entries with `IndexKind::Bm25` and arbitrary raw config bytes.

**BM25 Header Page (4096 bytes):**
```text
[0..4]   magic                = b"BM25"
[4..8]   version              = 1u32 LE
[8]      backend_kind         = 1u8 (1 = BPlusTree; extensible to block segments)
[12..16] trie_header_page     = u32 LE (PagedTrie vocabulary)
[16..20] postings_root_page   = u32 LE (BPlusTree<14>)
[20..24] term_stats_root_page = u32 LE (BPlusTree<8>)
[24..32] doc_count (N)        = u64 LE
[32..40] total_tokens         = u64 LE (sum of clamped doc_len; avgdl = total_tokens / N)
```

**Three Sub-Structures:**
1. **Vocabulary (`PagedTrie`)**: Unmodified `PagedTrie` v1 mapping normalized non-stopword token → `(term_id: u32, df: u32)`. Invariant: `df` equals the number of postings stored for the term, in both the BM25 and the text index. An insert that finds its posting already present (two values of a repeated key, possible only in databases imported before I1 was fixed) gives its increment back, and the bulk build drops duplicate postings and their counts. A removal decrements `df` only if it actually deleted a posting (`PagedTrie::remove_posting_with`, one trie walk). `SET`/`REMOVE` report every stored value of a repeated key (one `*PropertyRemoved` event per extra value), so all of them leave the index.
2. **Postings (`BPlusTree<14>`, doc-ID ordered)**:
   ```text
   [0..4]   term_id   (u32 BE)
   [4..10]  entity_id (u48 BE)
   [10..12] tf        (u16 BE, clamped at u16::MAX)
   [12..14] doc_len   (u16 BE, clamped at u16::MAX)
   ```
   - Storing `doc_len: u16` inline eliminates a secondary per-posting doc-length lookup, keeps scores exact up to 65,535 tokens, stays live as `avgdl` drifts over updates, and makes deletes deterministic from `old_value`.
   - Doc-ID ordering enables forward-only monotonic `BptIter::seek` skipping (MaxScore / WAND) and direct sorted intersection with label/graph candidate IDs.
3. **Term Upper-Bound Stats (`BPlusTree<8>`)**:
   ```text
   [0..4]   term_id     (u32 BE)
   [4..6]   max_tf      (u16 BE)
   [6..8]   min_doc_len (u16 BE)
   ```
   - **Exact Live Upper-Bound Invariant:** BM25 TF-norm $f(tf, L) = \frac{tf(k_1 + 1)}{tf + k_1(1 - b + b \cdot L / \text{avgdl})}$ is monotonically increasing in $tf$ and non-increasing in $L$. Therefore $\text{UB}(t) = \text{IDF}(t; N, df) \cdot qtf \cdot f(\text{max\_tf}, \text{min\_doc\_len})$ is a **guaranteed exact upper bound** even as `avgdl` shifts or when the user overrides `k1`/`b` at query time.
   - Inserts update `(max_tf, min_doc_len)` in $O(1)$ (only rewriting the `Record<8>` when a bound expands). Deletes leave bounds monotonically conservative ($O(1)$ delete; MaxScore stays 100% exact).

### 4.2 Transactional Bottom-Up Bulk Loading
On `CREATE BM25 INDEX`, `GraphCatalog::create_bm25_index` scans `key_value_node` or `key_value_edge` for `StrInl..=StrExt` records and calls `Bm25Index::bulk_build`, which sorts postings and term stats in memory and builds both B+Trees via `BPlusTree::bulk_load_into_buffer_manager` ([`src/storage/bplus_tree/bulk_load.rs`](../../src/storage/bplus_tree/bulk_load.rs)).

Unlike offline `bulk_load` (which writes contiguous page ranges to `W: Write`), `bulk_load_into_buffer_manager`:
- Allocates real (potentially non-contiguous, recycled) pages via `BufferManager::allocate_page`,
- Reuses `BptLeafWriter::write_block_to_slice` for full byte-level prefix compression,
- Back-patches `next_leaf` pointers on the previous leaf as each new leaf is allocated,
- Remaps `BptDirWriter` internal `-idx` directory pointers and `0` (first-leaf) sentinel to actual allocated page numbers in `finish_into_buffer_manager`,
- Deduplicates adjacent identical records automatically and preserves full ACID rollback if the transaction aborts.

### 4.3 Retrieval Engine (`PostingCursor` + Exact MaxScore)
[`src/storage/sparse_search/cursor.rs`](../../src/storage/sparse_search/cursor.rs) decouples retrieval from storage and scoring:
- **`PostingPayload`**: `Bm25 { tf: u16, doc_len: u16 }` | `Weight(f32)` (forward-compatible with learned sparse vectors).
- **`PostingCursor` trait**: `doc_id()`, `payload()`, `next()`, `seek(target_doc_id)`, `upper_bound()`, `score_current()`.
- **`BptBm25Cursor`**: Wraps `BptIter<14>`; `seek()` delegates to `BptIter::seek` (zero-I/O binary search within the current leaf, $O(\log_B N)$ root descent across leaves).
- **IDF formula**: Lucene-style non-negative $\text{IDF}(t) = \ln\!\left(1 + \frac{\max(0, N - df + 0.5)}{df + 0.5}\right)$.
- **MaxScore (`maxscore_top_k`)**:
  1. Drops empty/zero-UB cursors and sorts remaining cursors by `upper_bound ASC`.
  2. Computes cumulative `prefix_ub[i] = sum(UB[0..=i])`.
  3. **Selective filter fast path**: If `EntityFilter::SortedIds` has `< 256` IDs, `selective_seek_top_k` seeks cursors directly through the sorted candidate IDs with per-doc early exit.
  4. **General MaxScore**: Partitions cursors into non-essential `[0..first_essential)` and essential `[first_essential..m)`. Advances `first_essential` whenever `heap.len() == top_k && prefix_ub[first_essential] < theta` (**strict `<`** guarantees exact `(score DESC, entity_id ASC)` tie-breaking). Rejects `EntityFilter` misses *before* probing non-essential cursors; seeks non-essential cursors monotonically forward and breaks as soon as `score + prefix_ub[i] < theta`.
- **Stopwords** ([`stopwords.rs`](../../src/storage/sparse_search/stopwords.rs)): Strictly sorted static slices (`ENGLISH_STOPWORDS`, `SPANISH_STOPWORDS`) checked via `binary_search` *after* `NormalizeType::normalize`. Spanish stopwords are pre-folded under `nfkdCasefold` (diacritics stripped, `ñ` kept). With `identity` normalization, `Bm25Config::is_stopword` folds the token with `nfkdCasefold` for the check only, so `The` and `AND` are still dropped while indexed terms keep their exact form.
- **Precomposed letters** ([`normalize_table.rs`](../../src/storage/text_search/normalize_table.rs)): `nfkdCasefold` maps every precomposed Latin, Greek and Cyrillic letter (`U+00C0`–`U+024F`, `U+0370`–`U+04FF`, `U+1E00`–`U+1FFF`) to the same base as its decomposed form, keeping `ñ`. The table is generated by `scripts/gen_normalize_table.py` from Python's `unicodedata`. Indexes built before this table (or, for `identity`, before the stopword fold) may hold terms a rebuild would fold differently; drop and recreate them to pick up the change.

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
   - Reuse `PostingCursor` + `maxscore_top_k` directly via `PostingPayload::Weight(f32)`.
   - Postings `BPlusTree<14>`: `[dim_id: 4B BE | entity_id: 6B BE | weight: 4B]`.
   - Term upper bounds `BPlusTree<8>`: `[dim_id: 4B BE | max_weight: 4B f32]`.
   - No `PagedTrie` needed for integer dimension IDs; plug straight into `HybridSearchScan`'s sparse branch.
2. **Block-Compressed Posting Backend (Block-Max WAND):**
   - `Bm25Index` header already stores `backend_kind: u8` (`1 = BPlusTree`).
   - Add `backend_kind = 2` backed by 128-doc VarInt/PForDelta blocks with per-block `max_impact`, implement `PostingCursor` (plus optional `block_max_bound()` / `block_end_doc_id()`), and keep `Bm25Index`, `Bm25SearchScan`, and `HybridSearchScan` unchanged.
3. **Approximate Nearest Neighbor (ANN) Vector Indexes:**
   - `IndexKind::VectorHnsw = 3` and `IndexKind::VectorIvf = 4` are already reserved in `src/catalog/stats.rs`.
   - Hook into `TensorTopKScan` and `HybridSearchScan::run_dense_top_k`, keeping exact `TensorStore::distance_to_slot` for reranking and hybrid backfill.
4. **Stemming & Multi-Field BM25F:**
   - Stemming: bump `Bm25Config` version (or add a `stemmer: u8` byte) and apply inside `Bm25Index::analyze_text` right after stopword filtering.
   - Declarative MQL (`BM25_SCORE(...)` + optimizer rewrite): can compile directly into the existing `Bm25SearchScan` / `HybridSearchScan` physical operators.

---

## 8. Verification Commands

```powershell
# Fast compile loop
cargo check --tests --message-format=short

# Unit & Rust integration tests for all search subsystems
cargo test -q --lib sparse_search
cargo test -q --test bm25_hybrid_test --test text_index_test --test tensor_test --test bulk_load_test --test parser_test

# E2E MQL integration suites
scripts\run-tests.cmd --no-color --failures-only hybrid_search
scripts\run-tests.cmd --no-color --failures-only text_search
scripts\run-tests.cmd --no-color --failures-only tensors
```
