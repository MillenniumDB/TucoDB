# Changelog

All notable changes to TucoDB will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before `1.0`, the on-disk
file format may change in minor releases; incompatible databases are rejected on open rather than
silently misread.

## [Unreleased]

### Added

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
