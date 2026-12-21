# Changelog

All notable changes to TucoDB will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before `1.0`, the on-disk
file format may change in minor releases; incompatible databases are rejected on open rather than
silently misread.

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
