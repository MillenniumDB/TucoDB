# Changelog

All notable changes to TucoDB will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before `1.0`, the on-disk
file format may change in minor releases; incompatible databases are rejected on open rather than
silently misread.

## [Unreleased]

### Added

- **New web UI** at `/ui` (`tucodb ui`, `tucodb serve --ui`), in place of the Admin UI: databases on the
  server, on other servers and in the browser itself (WebAssembly), side by side. Import and download
  `.db` and `.qm` files, check integrity, and see labels, indexes and stats in a tree. `tucodb ui` now
  uses port 7688 instead of a random one, so the browser keeps your history and saved queries. Not in it
  yet: token management, namespaces, and results as a graph.
- **`POST /v1/run` and `/v1/dbs/{*name}/run`:** run any statement; the answer depends on its kind.
  `Database::statement_kind` tells the kind of a statement in Rust.
- **Database compaction / defragmentation (`tucodb compact`, `Database::compact_file`, `Database::compact_to`):**
  regenerates a single-file `.db` directly at the binary level with optimal physical layout —
  all 14 core B+Trees bottom-up bulk-loaded with 100%-packed, strictly adjacent leaves in key
  order, deduplicated and garbage-collected external strings/lists/dicts, tightly repacked
  tensor extents with zero free slots/extents, freshly bulk-built `TEXT` and `BM25` (`bpt` and
  `blocks`) secondary indexes onto contiguous pages with tight bounds, zero free-list pages,
  and preserved `NodeId`/`EdgeId` assignments. Supports both atomic in-place replacement
  (`tucodb compact graph.db [--verify]`) and live read-locked copy (`-o out.db`).
- **BM25 stemming:** `CREATE BM25 INDEX ... WITH { stemmer: "en" | "es" }` conflates
  morphological variants at index and query time (`running`/`runs`/`run` match each other).
  English uses the classic Porter algorithm (golden-tested against the reference vocabulary);
  Spanish is a simplified Snowball-inspired stemmer (documented as such). Applied after
  stopword filtering, symmetric for documents and queries, on both postings backends.
  Config version 3 adds the stemmer byte; v1/v2 payloads decode unchanged.
- **Block-compressed BM25 postings backend:** `CREATE BM25 INDEX ... WITH { backend: "blocks" }`
  stores postings as 128-doc varint blocks with per-block upper bounds behind a block
  directory (header `backend_kind = 2`). ~1.7× faster top-k retrieval at 20k documents;
  hits and scores are bit-identical to the default `"bpt"` backend, including under
  incremental updates, `REINDEX` and rollback. Existing indexes are unaffected (config
  version 2 decodes version-1 payloads as the B+Tree backend).
- **BM25 threshold pushdown:** `WHERE BM25_SCORE(?x, "idx", q) > t` (also `>=` and flipped
  forms, numeric literal `t`) over a single-node label pattern is rewritten into a fixed-floor
  MaxScore scan that prunes everything below `t`, alone or combined with
  `ORDER BY ... DESC LIMIT k`. Results are exact and ordered `(score DESC, entity_id ASC)`.
- **`REINDEX "name"` statement:** rebuilds a BM25 index's term-stats upper bounds from its
  postings, restoring tight MaxScore pruning that incremental updates only ever loosen.
  Runs as an update statement inside a write transaction (fully journaled, rollback-safe);
  postings, vocabulary and scores are untouched. `MutationSummary` gains `indexes_reindexed`.
- **Declarative BM25 scoring (`BM25_SCORE(object, index_name, query [, k1 [, b]]))`:** the exact
  BM25 score of a node or edge as an MQL expression, composable with `LET`, `WHERE`, `ORDER BY`,
  arithmetic and vector-distance functions (re-scored joins, manual hybrid fusion, weighted
  multi-field ranking). Scores are bit-identical to `CALL BM25_SEARCH` and reproducible across
  index rebuilds: all scoring paths now sum term contributions in a canonical order
  (`PreparedQuery`), and term ids are assigned deterministically. `NULL` marks entities the
  index does not cover; `0.0` marks indexed entities matching no query term.
  `ORDER BY BM25_SCORE(...) DESC LIMIT k [OFFSET o]` over a single-node label pattern is
  automatically rewritten into the exact MaxScore top-k scan behind `CALL BM25_SEARCH`
  (visible in `EXPLAIN`), so declarative top-k runs at retrieval speed, not per-row speed.
- **Columnar Binary IPC (`TIPC` v1, `application/vnd.tucodb.ipc`):** Arrow-IPC-inspired,
  8-byte-aligned binary format for zero-copy query results across Rust, HTTP (`/v1/query`,
  `/v1/query/stream`), Python (including optional NumPy/PyArrow helpers), Node.js,
  `@tucodb/client`, and WebAssembly (`Transferable` Worker RPC).
- **Streaming `.qm` export:** lossless Quad Model export via Rust API, `tucodb export` CLI, HTTP
  (`GET /v1/export`, `GET /v1/dbs/{*name}/export`), Python, `@tucodb/client`, and Admin UI.
- **Compressed `.qm` bulk import:** streaming pure-Rust decompression for `.qm.bz2`, `.qm.gz`,
  `.qm.zst`, and `.qm.xz` across CLI, Rust, Python, Node.js, HTTP uploads, and Admin UI.
- **Nested namespaces in the HTTP server:** hierarchical graph paths (`/v1/dbs/{*path}/...`),
  `/v1/namespaces` CRUD, auto-initialized `default` graphs, namespace wildcard token scopes, and a
  namespace browser in the Admin UI.
- **Plain-text MQL & CSV-by-default HTTP responses:** `/query`, `/query/stream`, `/execute`, and
  `/explain` accept `text/plain` MQL bodies; `/query` and `/query/stream` return CSV by default
  (JSON/NDJSON and TIPC via `Accept`).
- **Embedded server & Admin UI in bindings:** bundled Admin UI and `Server` / `serve` / `ui`
  helpers in both Python (`tucodb ui`) and Node.js.

### Changed

- **Faster BM25 indexing and scoring:** `CREATE BM25 INDEX` is ~2.4× faster on large corpora
  (document frequencies counted in memory, one trie insert per term instead of per posting,
  reused analyzer buffers). Scoring precomputes the TF-normalization constants per query
  (`Bm25Scoring`), removing a division from the per-posting hot path; scores can differ from
  earlier versions in the last floating-point ulp, while all scoring paths remain bit-identical
  to each other.
- **Single-file databases (arbitrary filenames):** databases are now single files verified by
  Page 0's magic number rather than folders containing `graph.db` (breaking change for v0.1.0
  directory paths).
- **Raw streaming snapshots:** `GET`/`POST /v1/dbs/{*name}/snapshot` now stream raw `.db` files
  directly without `.tar` wrapping (legacy `.tar` restores remain supported).
- **Single consolidated `tucodb` binary & crate:** merged `tucodb-server` into the `tucodb`
  crate (`tucodb::server`) with `server`, `ui`, and `mcp` enabled by default so
  `cargo install tucodb`, GitHub Release archives, and the Docker image (`ENTRYPOINT ["tucodb"]`)
  ship a single self-contained binary where `tucodb serve`, `tucodb ui`, and `tucodb mcp` work
  out of the box. Rust library users wanting zero HTTP/async dependencies can opt into
  `default-features = false, features = ["embedded"]`.
- **Streaming server & Admin UI uploads:** `POST /v1/dbs/{*name}/import` streams directly into
  decompression and bulk import in bounded memory (default limit 1024 MB); Admin UI assets are
  pre-built in `assets/ui/`.

## [0.1.0] - 2026-12-21

Initial public beta release of TucoDB.

### Added

- **Core embedded engine (`tucodb`):**
  - Single-file property graph storage (`graph.db`) with B+tree indexes, page-level rollback
    journal, crash recovery, and OS file locking (single writer, multiple concurrent readers).
  - MQL query execution with Leapfrog Triejoin (worst-case optimal joins), hash/index joins,
    `OPTIONAL`, `EXISTS`/`NOT EXISTS`, `UNION [ALL]`, `GROUP BY`/`HAVING`, `ORDER BY`/`LIMIT`,
    `EXPLAIN [ANALYZE]`, parameterized queries (`$param`), and cooperative cancellation/timeouts.
  - Regular path queries (RPQs) with GQL-style modes (`ANY`, `ALL`, `ANY SHORTEST`,
    `ALL SHORTEST`, `SHORTEST k`, `SHORTEST k GROUPS`, `WALKS`, `TRAILS`, `SIMPLE`, `ACYCLIC`).
  - ACID write transactions and MQL updates (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`), plus
    bulk `.qm` import.
  - Full-text trie index (`CREATE TEXT INDEX` / `CALL TEXT_SEARCH`), Okapi BM25 inverted index
    (`CREATE BM25 INDEX` / `CALL BM25_SEARCH`), exact vector search (`TensorF32` / `TensorF64`),
    and hybrid search (`CALL HYBRID_SEARCH` with `rrf`, `linear`, and `dbsf` fusion).
- **Command-line tool (`tucodb`):** `import`, `query` (including interactive shell), `inspect`,
  `serve`, `ui`, and `mcp`.
- **Optional HTTP server (`tucodb-server`) & Docker image (`tucodb/tucodb`):**
  - Multi-graph and single-graph modes, `/v1` JSON API with NDJSON streaming, atomic batch
    transactions, consistent tar snapshots, and scoped bearer API tokens (`admin`, `read-write`,
    `read-only`).
  - Embedded Admin UI (`--ui`) and built-in MCP server for AI agents (`mcp` feature).
- **Language bindings & clients:**
  - Python (`tucodb` on PyPI): embedded engine, remote HTTP client (`connect`), and embedded
    background server (`Server` / `serve`).
  - Node.js / TypeScript (`tucodb` on npm): prebuilt native addons for Linux, macOS, and Windows.
  - Browser / WebAssembly (`@tucodb/wasm` on npm): Dedicated Web Worker client with OPFS
    persistence, Web Locks, and in-memory snapshot bundles.
  - Remote TypeScript client (`@tucodb/client` on npm): zero-dependency `fetch` client for Node.js
    and browsers.
