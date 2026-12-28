# Roadmap & Pending Work

This document tracks what has been delivered across **Phases 0–4.2** and summarizes the remaining high-leverage workstreams so contributors can pick up cleanly at any time.

---

## 1. Completed Baseline

| Phase / Milestone | Scope Delivered | Key Files | Automated Tests |
| :--- | :--- | :--- | :--- |
| **Phase 0** | Order-preserving numeric keys (`Int`/`Double`/`Decimal`), extensible Catalog Secondary Index Registry, `$param` query parameters, `Arc<AtomicBool>` cancellation, embedded `Database` / `RowStream` API + OS file locking | [`src/catalog/value.rs`](../../src/catalog/value.rs), [`src/catalog/header.rs`](../../src/catalog/header.rs), [`src/db.rs`](../../src/db.rs), [`src/query/params.rs`](../../src/query/params.rs) | `embedded_db_test`, `catalog_test` |
| **Phase 1** | Unified `PageAllocator` (`OFFSET_GC_PAGE`), page-level rollback journal (`<db>-journal`) with crash recovery, 14-B+Tree CRUD + `SecondaryIndex` mutation hooks, `WriteTransaction`, MQL `INSERT`/`SET`/`REMOVE`/`[DETACH] DELETE` | [`src/storage/journal.rs`](../../src/storage/journal.rs), [`src/storage/buffer_manager.rs`](../../src/storage/buffer_manager.rs), [`src/catalog/index_hook.rs`](../../src/catalog/index_hook.rs), [`src/query/executor/update.rs`](../../src/query/executor/update.rs) | `transaction_test`, `update_test` |
| **Phase 2** | Logical Rewriter (`TopK` heap fusion, numeric range pushdown, `SemiJoin`/`AntiJoin`, `HashJoin`), MillenniumDB `OPTIONAL { ... }`, `EXISTS`/`NOT EXISTS`, `UNION [ALL]`, `BptIter::seek()`, Leapfrog Triejoin (WCOJ), `HashJoin`, `GROUP BY`/`HAVING`/aggregates, RPQs (`=[...]=>(?b)` / `<=[...]=(?a)`) with Bidirectional BFS & `ALL SHORTEST`, `EXPLAIN [ANALYZE]` | [`src/query/optimizer/rewriter.rs`](../../src/query/optimizer/rewriter.rs), [`src/query/executor/binding_id_iter/leapfrog.rs`](../../src/query/executor/binding_id_iter/leapfrog.rs), [`src/query/executor/binding_id_iter/paths/`](../../src/query/executor/binding_id_iter/paths/) | `phase2_optimizer_test`, `optional_union_test`, `join_test`, `aggregation_test`, `path_query_test`, `explain_test`, `integration_tests/mql_clauses/` |
| **Phase 3 (Core + MVP Bindings)** | `TensorF32` / `TensorF64` store (extents inside the `.db`, transaction-safe), exact vector similarity/distance functions + parallel `TensorTopKScan` with adaptive label filtering, Cargo workspace with Python (`PyO3` / `maturin`) and Node.js/TypeScript (`napi-rs`) read-query MVP bindings | [`src/storage/tensor_store.rs`](../../src/storage/tensor_store.rs), [`bindings/python/`](../../bindings/python/), [`bindings/node/`](../../bindings/node/) | `tensor_test`, `integration_tests/tensors/`, `bindings/python/tests/`, `bindings/node/tests/` |
| **Phase 4.1–4.2** | ACID-journaled Paged Trie text index (`CREATE TEXT INDEX` / `CALL TEXT_SEARCH`), Okapi BM25 inverted index with MaxScore top-K (`CREATE BM25 INDEX` / `CALL BM25_SEARCH`), concurrent sparse + dense `CALL HYBRID_SEARCH` (`rrf`, `linear`, `dbsf` fusion with exact dense backfill) | [`src/storage/text_search/`](../../src/storage/text_search/), [`src/storage/sparse_search/`](../../src/storage/sparse_search/), [`src/query/executor/binding_iter/hybrid_search_scan.rs`](../../src/query/executor/binding_iter/hybrid_search_scan.rs) | `text_index_test`, `bm25_hybrid_test`, `integration_tests/text_search/`, `integration_tests/hybrid_search/` |
| **Engineering Hygiene & CI** | Zero-warning `cargo clippy --all-targets -- -D warnings`, self-contained Cargo tests (no untracked `db.graph` dependency), Phase 2 E2E MQL integration dataset (`mql_clauses`), GitHub Actions CI across Rust, E2E, Python, and Node | [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml), [`integration_tests/mql_clauses/`](../../integration_tests/mql_clauses/) | `cargo test`, `cargo clippy`, `scripts/run-tests.sh` / `run-tests.cmd` |

### Quick Verification Commands

```bash
# Lint & all Rust test suites
cargo clippy --all-targets -- -D warnings
cargo test -q

# End-to-end MQL integration suite (Windows / Unix)
scripts\run-tests.cmd --no-color --failures-only
./scripts/run-tests.sh --no-color --failures-only
```

---

## 2. Pending Workstreams

### Track A — Graduate Python & Node.js Bindings (Feature Parity Complete → Distribution)
[`bindings/python/`](../../bindings/python/) and [`bindings/node/`](../../bindings/node/) now expose `open`/`create`/`open_or_create`, streaming `import_file`/`import_stdin`, parameterized `query`/`queryAsync`, lazy `RowStream` iteration with timeouts & cancellation (`timeout_ms`/`CancelToken`/`KeyboardInterrupt` in Python; `timeoutMs`/`AbortSignal`/`CancelToken` + `for..of`/`for await..of` in Node), auto-committed `execute`/`executeAsync` (`INSERT`/`SET`/`REMOVE`/`DELETE` and `CREATE`/`DROP` search indexes), explicit ACID `WriteTransaction` (`with db.write_tx() as tx:` in Python; `db.beginWrite()` and `db.transaction(tx => ...)` in Node), `flush()`, `stats()`, `explain()`, and `Tensor` conversion. Distribution is done: `.github/workflows/release.yml` builds wheels, an sdist and prebuilt Node addons on every `v*` tag.

### Track B — Next-Gen Search Scaling (Milestone 4.3+)
A repeatable baseline benchmark harness is available in [`benches/engine_bench.rs`](../../benches/engine_bench.rs) (`cargo bench --bench engine_bench -- --scale 20000`) covering B+Tree `seek()`, Leapfrog triangles, `DateTime`/`String` range pushdown, BM25, dense `TensorTopKScan`, and `HYBRID_SEARCH`. Remaining work (see [`docs/internals/search_architecture.md`](../internals/search_architecture.md#7-extension-points-for-future-work--ai-agents) for the reserved storage hooks):
- **On-disk ANN vector index:** implement HNSW or IVF-Flat/PQ (`IndexKind::VectorHnsw = 3` and `IndexKind::VectorIvf = 4` are already reserved in `src/catalog/stats.rs`) hooked into `TensorTopKScan` and `HybridSearchScan::run_dense_top_k`, keeping exact `TensorStore::distance_to_slot` for reranking and hybrid backfill.
- **Block-compressed postings (`backend_kind = 2`):** landed — `WITH { backend: "blocks" }`, 128-doc VarInt blocks with per-block `(max_tf, min_doc_len)` bounds, ~1.7× top-k at 20k docs ([`bm25_score_plan.md`](bm25_score_plan.md) Phase 5). Follow-ups: whole-block skipping inside MaxScore (bounds already exposed on `PostingCursor`), PForDelta only if benches justify.
- **Learned sparse vectors (SPLADE / BGE-M3 / miniCOIL):** plug into `PostingCursor` + `maxscore_top_k` via `PostingPayload::Weight(f32)`.
- **Stemming & multi-field BM25F:** stemming landed — `WITH { stemmer: "en" | "es" }` (Porter EN, simplified ES), config v3 ([`bm25_score_plan.md`](bm25_score_plan.md) Phase 6). Remaining: native multi-property BM25F (per-field tf/lengths in postings); the weighted multi-index composition recipe covers most use cases today.

### Track C — Query Optimizer & MQL Refinements
- **Leapfrog Triejoin refinements** (see also [`docs/internals/leapfrog_triejoin.md`](../internals/leapfrog_triejoin.md)):
  - Cardinality-aware / MillenniumDB-style variable elimination ordering (currently degree-based with cyclic rotations).
  - **Mixed BGP plans:** run Leapfrog on the cyclic/multi-way core while letting `GreedyOptimizer` attach property ranges, RPQs, self-loops (`(?a)-[:E]->(?a)`), or 0-free-var existence checks, instead of falling back for the whole BGP.
- **Relational & expression edge cases:**
  - **Hash-based `OPTIONAL` / `AntiJoin`:** automatically plan non-indexable right-hand subplans (e.g. `GROUP BY` or `UNION`) with `HashJoin(LeftOuter / Anti)` instead of correlated `IndexLeftOuterJoin`.
  - **RPQ wildcard edge label** (e.g. `(?a)=[:*]=>(?b)`) and optional edge-inclusive path formatting.
  - **Declarative MQL dict literals & `BM25_SCORE(...)`:** `BM25_SCORE` landed with per-row exact scoring (bit-identical to `CALL BM25_SEARCH`), the `ORDER BY BM25_SCORE ... DESC LIMIT k` rewrite to `Bm25SearchScan`, `WHERE BM25_SCORE(...) > t` threshold pushdown, and `REINDEX` bound maintenance ([`bm25_score_plan.md`](bm25_score_plan.md) Phases 1–4); remaining: `{ ... }` map expressions.
