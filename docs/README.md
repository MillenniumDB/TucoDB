# TucoDB Documentation

## Guides: using TucoDB

| Guide | For |
| :--- | :--- |
| [Command line](guides/cli.md) | Installing `tucodb`, importing, querying, the shell, backups |
| [Rust](guides/rust.md) | Embedding the `tucodb` crate |
| [Python](../bindings/python/README.md) | The embedded database, the remote client and the server in Python |
| [Node.js / TypeScript](../bindings/node/README.md) | The native embedded addon |
| [Browser / WebAssembly](../bindings/wasm/README.md) | `@tucodb/wasm`, with Web Workers and OPFS storage |
| [Server](guides/server.md) | `tucodb serve`, authentication, snapshots, Docker, web UI, MCP |
| [Deploy on GCP (Cloud Run + GCS)](guides/gcp-cloud-run.md) | Step-by-step serverless Cloud Run + GCS deployment and HTTP/MCP usage guide |
| [TypeScript client](../bindings/client-ts/README.md) | `@tucodb/client`, for Node.js and browsers |
| [Importing data](guides/importing-data.md) | The `.qm` file format and bulk import |
| [Full-text and hybrid search](guides/full-text-search.md) | BM25 from import to ranked search, `BM25_SCORE`, stemming, fusion, `REINDEX` |

## Reference

| Document | Contents |
| :--- | :--- |
| [MQL](reference/mql.md) | The query language: patterns, paths, aggregation, updates |
| [Expressions and functions](reference/expressions.md) | Operators, types, `null` rules and built-in functions |
| [Search](reference/search.md) | Text, BM25, vector and hybrid search |
| [HTTP API](reference/http-api.md) | The server's `/v1` endpoints, value encoding and errors |
| [Columnar IPC (`TIPC`)](reference/ipc-protocol.md) | Zero-copy Arrow-IPC-inspired binary wire format for HTTP, WASM, Python, and Node.js |

## Internals: how the engine works

| Document | Contents |
| :--- | :--- |
| [Architecture](internals/architecture.md) | Buffer manager, page eviction, the journal, free pages, B+tree internals |
| [Storage format](internals/storage.md) | Page types, ids, value encodings and the B+tree indexes |
| [Catalog](internals/catalog_architecture.md) | Header layout, strings, dictionaries, secondary indexes, statistics |
| [Transactions and updates](internals/transactions_and_updates.md) | Rollback journal, crash recovery, how updates run, the `Database` API |
| [Bulk import](internals/import_architecture.md) | `.qm` parsing and the bottom-up B+tree loader |
| [Query execution](internals/query_execution.md) | Parser, planner, optimizer and operators |
| [Leapfrog Triejoin](internals/leapfrog_triejoin.md) | The worst-case optimal join and why it is correct |
| [Path query optimizations](internals/rpq_optimizations.md) | How regular path queries are evaluated |
| [Search internals](internals/search_architecture.md) | The trie text index, BM25, vector storage and hybrid search |
| [Columnar IPC internals](internals/ipc_architecture.md) | TIPC binary framing, encoding inference, alignment invariants, and binding decoders |

## Development notes

Plans, audits and the roadmap. These describe the project at the date written in each one, and
may be out of date.

| Document | Contents |
| :--- | :--- |
| [Roadmap](dev/roadmap_pending.md) | What's done and what's next |
| [BM25_SCORE plan](dev/bm25_score_plan.md) | Declarative BM25 scoring: design, semantics, rewrites and the BM25 improvement roadmap |
| [Server and client plan](dev/server_and_client_plan.md) | The design and phases of the server, clients, UI and MCP |
| [Crash simulator plan](dev/crash_simulator_plan.md) | Testing crash consistency on a simulated file system |
| [Review findings](dev/review_findings.md) | Code review of the whole engine (2026-12-11) |
| [Path review findings](dev/path_review_findings.md) | Audit of path queries (2026-12-14) |

To build, test or contribute, see [CONTRIBUTING.md](../CONTRIBUTING.md).
