# Pending Roadmap & Resume Guide

This document summarizes what has been completed in **Phases 0–2**, where to inspect and manually test the current codebase, and everything **pending** for **Phases 3–4** (plus deferred polish items) so work can resume cleanly at any time.

---

## 1. Completed So Far (Baseline for Manual Testing & Reading)

| Phase | Scope Delivered | Key Files | Automated Tests |
| :--- | :--- | :--- | :--- |
| **Phase 0** | Order-preserving numeric keys (`Int`/`Double`/`Decimal`), extensible Catalog Secondary Index Registry, `$param` query parameters, `Arc<AtomicBool>` cancellation, embedded `Database` / `RowStream` API + OS file locking | [`src/catalog/value.rs`](../src/catalog/value.rs), [`src/catalog/header.rs`](../src/catalog/header.rs), [`src/db.rs`](../src/db.rs), [`src/query/params.rs`](../src/query/params.rs) | `embedded_db_test`, `catalog_test` |
| **Phase 1** | Unified `PageAllocator` (`OFFSET_GC_PAGE`), page-level rollback journal (`<db>-journal`) with crash recovery, 14-B+Tree CRUD + `SecondaryIndex` mutation hooks, `WriteTransaction`, MQL `INSERT`/`SET`/`REMOVE`/`[DETACH] DELETE` | [`src/storage/journal.rs`](../src/storage/journal.rs), [`src/storage/buffer_manager.rs`](../src/storage/buffer_manager.rs), [`src/catalog/index_hook.rs`](../src/catalog/index_hook.rs), [`src/query/executor/update.rs`](../src/query/executor/update.rs) | `transaction_test`, `update_test` |
| **Phase 2** | Logical Rewriter (`TopK` heap fusion, numeric range pushdown, `SemiJoin`/`AntiJoin`, `HashJoin`), MillenniumDB `OPTIONAL { ... }`, `EXISTS`/`NOT EXISTS`, `UNION [ALL]`, `BptIter::seek()`, Leapfrog Triejoin (WCOJ), `HashJoin`, `GROUP BY`/`HAVING`/aggregates, MillenniumDB RPQs (`=[...]=>(?b)` / `<=[...]=(?a)`) with Bidirectional BFS & `ALL SHORTEST` | [`src/query/optimizer/rewriter.rs`](../src/query/optimizer/rewriter.rs), [`src/query/executor/binding_id_iter/leapfrog.rs`](../src/query/executor/binding_id_iter/leapfrog.rs), [`src/query/optimizer/join_order/leapfrog_optimizer.rs`](../src/query/optimizer/join_order/leapfrog_optimizer.rs), [`src/query/executor/binding_iter/`](../src/query/executor/binding_iter/), [`src/query/executor/binding_id_iter/path_iter.rs`](../src/query/executor/binding_id_iter/path_iter.rs) | `phase2_optimizer_test`, `optional_union_test`, `join_test`, `aggregation_test`, `path_query_test`, `explain_test`, and 83/83 E2E MQL integration tests |

### Quick Manual Testing Commands

```bash
# Interactive MQL REPL (supports MATCH, OPTIONAL, EXISTS, UNION, GROUP BY, RPQs, INSERT/SET/DELETE, EXPLAIN [ANALYZE])
cargo run -- query <path-to-db>

# Run all self-contained Rust test suites (Phase 0 + 1 + 2)
cargo test -q --lib --test bplus_tree_test --test buffer_manager_test --test bulk_load_test \
  --test catalog_test --test explain_test --test embedded_db_test --test transaction_test \
  --test update_test --test phase2_optimizer_test --test optional_union_test \
  --test join_test --test aggregation_test --test path_query_test

# Run end-to-end MQL integration suite (Windows / Unix)
scripts\run-tests.cmd --no-color --failures-only
./scripts/run-tests.sh --no-color --failures-only
```

---

## 2. Pending Roadmap

### Phase 3 — `Tensor` Value Type, Exact Vector Similarity & Python / JS-TS Embedded Bindings

> **Why this order:** All core storage formats, transactions, `$param`, streaming rows, and `TopK` heap execution are now stable. Adding `Tensor` is the last core `Value` variant needed before freezing the FFI boundary for Python and Node.js.

#### Milestone 3.1 — `Tensor` Storage & Exact Vector Math
- **Data type & binary encoding:**
  - Add `Value::Tensor(Arc<[f32]>)` (and decide whether to support `f16` / `u8` quantized storage or start with `f32`).
  - Persist tensor payloads in the existing external blob / string page store (with a dedicated `ValueDiskType::Tensor` tag + header storing element type & dimension count; verify free-page reclamation / deletion compatibility with Phase 1).
  - Support tensor literals in MQL / `.qm` bulk import (e.g., `TENSOR[0.1, 0.2, ...]` or typed list syntax) AND direct zero-copy binding via `$param` (`Params::insert_tensor(...)`) so large embeddings never need string formatting.
- **Vector similarity & distance expressions:**
  - Add built-in MQL functions in lexer, `ExprParser`, `LogicalExpr`, and `BindingExpr`:
    - `COSINE_SIMILARITY(a, b)`
    - `DOT_PRODUCT(a, b)`
    - `L2_DISTANCE(a, b)` / `EUCLIDEAN_DISTANCE(a, b)`
    - Optional helper: `VECTOR_NORM(a)` / dimension mismatch error or `NULL` semantics (to finalize during Phase 3 planning).
  - Compose directly with Phase 2's `ORDER BY COSINE_SIMILARITY(?n.embedding, $q) DESC LIMIT $k` → automatically fused into **`Op::TopK`** ($O(N \log K)$ time, $O(K)$ memory) without extra planner changes!
  - Optional SIMD / auto-vectorized inner loops for `f32` dot product and norms.

#### Milestone 3.2 — Cargo Workspace Split & Embedded Language Bindings
- **Workspace refactor (minimal churn):**
  - Split into a Cargo workspace while preserving existing CLI binaries:
    - `rust-db-core` (pure Rust library crate, zero FFI dependencies)
    - `rust-db-cli` (`bulk_import`, `query`, `inspect_db`, `test_bpt`)
    - `bindings/python` (`PyO3` + `maturin`)
    - `bindings/node` (`napi-rs`)
- **Python bindings (`PyO3` / `maturin`):**
  - Expose `Database`, `DatabaseConfig`, `WriteTransaction` (Python context manager `with db.write_tx() as tx:`), `QueryResult`, and lazy `RowStream` iterator.
  - Release the Python GIL (`py.allow_threads`) during query execution and commits (safe because `BindingIter: Send`!).
  - Hook Python `KeyboardInterrupt` / timeout into `ExecutionContext`'s `Arc<AtomicBool>` cancel token.
  - Zero-copy / low-copy `numpy.ndarray` (`float32`) ↔ `Value::Tensor` conversion for `$param` inputs and result rows.
- **JavaScript / TypeScript bindings (`napi-rs`):**
  - Expose TypeScript-typed `Database`, `WriteTransaction`, `Params`, `QueryResult`, and async query execution running on the libuv worker pool (off the JS event loop).
  - Hook `AbortSignal` into `Arc<AtomicBool>` cancellation.
  - Direct `Float32Array` ↔ `Value::Tensor` mapping.

---

### Phase 4 — Unified Text Search (Custom Trie + Inverted Index + BM25) & Hybrid Search

> **Why this order:** Purely additive on top of Phase 1's `SecondaryIndex` mutation hooks, Phase 0's persistent Catalog Secondary Index Registry, Phase 2's `TopK` / `HashJoin`, and Phase 3's `Tensor` / `COSINE_SIMILARITY`.

#### Milestone 4.1 — Custom On-Disk Trie + Inverted Index + BM25
- **Build Custom Trie + Inverted Index + BM25 as one cohesive `SecondaryIndex` subsystem:**
  - **Custom paged Trie** (allocated via `PageAllocator` and journaled through `BufferManager` so it gets full ACID rollback & crash recovery automatically!):
    - Term dictionary supporting exact lookup, prefix search (`foo*`), and fuzzy / edit-distance lookup.
    - Pluggable tokenization & normalization (lowercase, ASCII/Unicode folding, stop words / optional stemming).
  - **Compressed posting lists** stored in linked index pages:
    - `(EntityId, term_frequency)` with delta + varint encoding (and skip pointers / block-max scores for fast top-$K$).
    - Per-document length table + corpus statistics (`N` document count, `avgdl` average document length).
  - **BM25 ranking:**
    - Standard Okapi BM25 (`k1`, `b` configurable per index) with **WAND / Block-Max WAND** pruning for fast top-$K$ retrieval.
  - **DDL & Maintenance:**
    - MQL DDL (e.g., `CREATE TEXT INDEX ...` / `DROP INDEX ...`) persisting metadata in Page 0's Secondary Index Registry (`IndexKind::TextTrie` / `IndexKind::Bm25`).
    - Automatic incremental updates on `INSERT` / `SET` / `REMOVE` / `DELETE` via Phase 1's `SecondaryIndex` trait (`on_event`, `on_commit`, `on_rollback`).

#### Milestone 4.2 — Composable Search Operator & Hybrid Search
- **Table-valued search operator in MQL:**
  - Expose text / vector search via a clean, composable logical operator (e.g., `CALL text.search('idx_name', $query, $k) YIELD ?node, ?score` or equivalent MQL syntax) rather than hacking special cases into `BasicGraphPattern`.
  - Composes cleanly with `MATCH`, `OPTIONAL { ... }`, `WHERE`, `GROUP BY`, `HashJoin`, and `LeapfrogJoin`.
- **Hybrid Search (BM25 + Vector Cosine Similarity):**
  - Support **Reciprocal Rank Fusion (RRF)** and **weighted score fusion** combining BM25 text scores and exact (or ANN) cosine similarity scores over graph-filtered candidates.

#### Milestone 4.3 — On-Disk ANN Vector Index (Optional / Benchmark-Driven)
- Only add an on-disk ANN index (HNSW or IVF-Flat/PQ, registered under `IndexKind::VectorAnn` via `SecondaryIndex`) if exact `Value::Tensor` scans + graph pre-filtering become a measured latency bottleneck at target scale.

---

## 3. Deferred / Polish Items from Phases 1–2 (Nice-to-Have Anytime)

These items are **not** blocking Phase 3, but are worth revisiting when refining the query engine or optimizer:

1. **Optimizer & Leapfrog refinements** (see also [`docs/leapfrog_triejoin.md`](leapfrog_triejoin.md)):
   - Cardinality-aware / MillenniumDB-style variable elimination ordering (currently degree-based with cyclic rotations).
   - **Mixed BGP plans:** run Leapfrog on the cyclic/multi-way core while letting `GreedyOptimizer` attach property ranges, RPQs, self-loops (`(?a)-[:E]->(?a)`), or 0-free-var existence checks, instead of falling back for the whole BGP.
   - **Leaf-reuse cursor & galloping seek** in `BptTrieIter` / `BptIter::seek()`.
2. **Relational operator edge cases:**
   - **Hash-based `OPTIONAL` / `AntiJoin`:** when the right side of `OPTIONAL { ... }` or `NOT EXISTS { ... }` is a non-indexable subplan (e.g., `GROUP BY` or `UNION`), automatically plan it with `HashJoin(LeftOuter / Anti)` instead of correlated `IndexLeftOuterJoin`.
   - **String & DateTime range pushdown:** extend `rewriter.rs` range extraction beyond numeric (`Int`/`Double`) properties to inline string prefixes and `DateTime` bounds.
   - **RPQ wildcard edge label** (e.g. `(?a)=[:*]=>(?b)` or `(?a)=[_+]=>(?b)` traversing any edge label without enumerating labels).
   - **RPQ edge-list vs node-list path representation** (currently `?p` binds `Value::List` of `Value::Node`; could optionally include edge IDs/directions if needed for path inspection).
3. **Test suite hygiene:**
   - Add end-to-end MQL fixtures under `integration_tests/` covering Phase 2 clauses (`OPTIONAL`, `EXISTS`, `UNION`, `GROUP BY`, `HAVING`, RPQs, `TopK`) so `scripts\run-tests.cmd` exercises them via the CLI as well as Cargo tests.
   - Migrate or remove the 4 legacy tests (`bulk_import_test`, `optimizer_test`, `parser_test`, `query_test`) that still depend on an untracked local `db.graph` file.

---

## 4. Suggested Resume Prompt

When you're ready to continue after your manual testing and code review, you can pick up directly with:
- *"Start planning Phase 3 (Tensor + Cosine Similarity + Python/JS bindings)"*, or
- *"Let's refine [specific Phase 2 area / Leapfrog optimizer / E2E fixtures] first, then start Phase 3."*
