# HupaluDB Server, Client & Python-Embedded Server Plan

This document outlines the architecture, wire protocol, client design, Python-embedded server integration, and phased implementation plan for adding an optional client/server layer on top of HupaluDB's embedded engine.

---

## 1. Motivation & Design Goals

HupaluDB is embedded-first: a single process opens `graph.db` (plus sidecar files) with an OS file lock (`DatabaseConfig::lock_file` in `src/db.rs`), sharing a thread-safe `BufferManager` and in-process `RwGate` across threads.

Adding an optional server wrapper solves real operational gaps without changing the embedded core:
- **Multi-process access:** Multiple web workers, notebooks, CLIs, or services can share one writer and many concurrent readers through a single server process.
- **Warm caches:** Keeping `Database` open avoids repeated cold opens and preserves the page buffer pool and CSR/index caches across short-lived requests.
- **Polyglot & remote access:** Languages without native bindings (Go, Java, C#, `curl`, dashboards) and remote containers can query HupaluDB over HTTP.
- **Zero-friction Python server workflow:** Python users can run `pip install hupaludb` and launch a native, GIL-free server directly from Python or via a `hupaludb serve` console script.

### Non-Negotiable Constraints
1. **Keep the core `hupaludb` crate lean:** `Cargo.toml` currently has a minimal dependency tree (`regex`, `thiserror`, `unicode-normalization`, optional `tempfile`). Never add `tokio`, `axum`, `hyper`, or `serde` to the default features of the core library crate, and never break WASM (`wasm32`) builds.
2. **Single Rust server implementation:** Implement the HTTP server once in a dedicated Rust workspace crate (`server/`) and reuse it in the CLI, Docker image, and Python bindings. Do not duplicate server logic in Python (FastAPI/Uvicorn) or Node.
3. **API parity between embedded and remote clients:** Switching from embedded to remote should be as close as possible to changing `open(path)` to `connect(url)`.
4. **Safe-by-default networking:** Bind to `127.0.0.1` by default, enforce query timeouts and payload limits, and release database locks cleanly on disconnect and shutdown.

---

## 2. Workspace & Crate Layout

Add a new workspace member `server` (`hupaludb-server`) and keep all HTTP/async dependencies isolated there:

```text
rust-db/
├── Cargo.toml                  # workspace members += "server"; optional CLI feature `server`
├── src/
│   ├── main.rs                 # optional `serve` subcommand gated by #[cfg(feature = "server")]
│   └── cli/
│       └── serve.rs            # CLI arg parsing delegating to hupaludb_server (cfg(feature = "server"))
├── server/
│   ├── Cargo.toml              # hupaludb-server (lib + optional standalone bin)
│   ├── src/
│   │   ├── lib.rs              # ServerConfig, ServerHandle, serve(), start_background()
│   │   ├── state.rs            # AppState (DatabaseManager, TokenStore, semaphore, limits, shutdown)
│   │   ├── db_manager.rs       # Multi-graph registry (--data-dir) + single-graph alias
│   │   ├── auth.rs             # Scoped API tokens (admin / read-write / read-only) & middleware
│   │   ├── routes.rs           # HTTP route handlers (/v1/dbs/*, /v1/tokens/*, /v1/health)
│   │   ├── codec.rs            # Value / Tensor / Params / Error JSON wire encoding
│   │   ├── stream.rs           # NDJSON streaming bridge with disconnect cancellation
│   │   ├── snapshot.rs         # Consistent read-permit snapshot export/import (.tar/bundle)
│   │   ├── mcp.rs              # Optional MCP server adapter (#[cfg(feature = "mcp")])
│   │   ├── ui.rs               # Embedded static Admin UI assets (#[cfg(feature = "ui")])
│   │   └── error.rs            # DatabaseError -> HTTP status + machine error code
│   └── tests/
│       └── http_api_test.rs    # End-to-end HTTP integration tests (ephemeral port 0)
├── ui/                         # Optional lightweight Admin UI SPA (built & embedded via `ui` feature)
├── bindings/
│   ├── python/
│   │   ├── Cargo.toml          # optional `server` feature -> depends on hupaludb-server
│   │   ├── pyproject.toml      # optional `[project.scripts] hupaludb = "hupaludb._cli:main"`
│   │   ├── src/
│   │   │   └── server.rs       # PyServer / serve() wrapping hupaludb_server
│   │   └── python/hupaludb/
│   │       ├── __init__.py     # exports connect, Server, serve alongside open/create
│   │       ├── client.py       # pure-Python HTTP client (RemoteDatabase, RemoteRowStream)
│   │       └── _cli.py         # `hupaludb serve ...` entrypoint
│   └── node/ (or bindings/client-ts/)
│       └── ...                 # fetch-based TypeScript client usable in Node & Browser
└── docs/
    └── server_and_client_plan.md
```

### Recommended Server Dependencies (`server/Cargo.toml`)
Keep feature flags minimal to control compile time and binary/wheel size:
- `hupaludb = { path = ".." }`
- `tokio = { version = "1", features = ["rt-multi-thread", "net", "sync", "time", "signal"] }`
- `axum = { version = "0.8", default-features = false, features = ["http1", "json", "tokio"] }` (add `http2` only if needed)
- `serde = { version = "1", features = ["derive"] }`
- `serde_json = "1"`
- `base64 = "0.22"` (for binary little-endian tensor payloads)
- `tower-http` (optional, only `cors` and `limit` if needed; simple auth middleware is ~20 lines in Axum)

> **Note on `src/main.rs` feature gating:** Make `hupaludb-server` an optional dependency of the root crate (e.g., `server = ["dep:hupaludb-server"]`), or ship `hupaludb-server` as its own binary. Keeping `hupaludb` default features unchanged guarantees `cargo test` and downstream embedded Rust users pay zero extra compile cost.

---

## 3. Concurrency, Execution & Safety Model

HupaluDB's embedded facade (`src/db.rs`) has specific concurrency properties that directly shape the server design:

1. **`Database` is synchronous & blocking:**
   - Queries execute synchronously (and `TensorTopKScan` / hybrid search can spawn internal worker threads).
   - **Rule:** Never run `Database::query`, `RowStream::next_row`, `execute`, `explain`, `flush`, or `check_integrity` directly on a Tokio async worker thread. Always offload to `tokio::task::spawn_blocking` (or a dedicated bounded worker pool) and bound concurrent queries with a `tokio::sync::Semaphore` (e.g., `max_concurrent_queries`, defaulting to `max(4, num_cpus * 2)`).
2. **`RowStream` holds an `OwnedReadPermit` (`src/db.rs`) — critical blocking-thread invariant:**
   - While any `RowStream` is alive, writers wait on the `RwGate` until the stream finishes or is dropped, **and** `RwGate` records the acquiring `ThreadId` in `reader_threads` to catch same-thread deadlocks.
   - **Rule:** Never return an open `RowStream` (or `OwnedWriteTransaction`) out of a Tokio `spawn_blocking` task back to an idle thread pool! If thread `T1` opens a `RowStream`, returns to Tokio's blocking pool, and then picks up a write request while the stream is still open, `RwGate::acquire_write` will reject the write as same-thread reentrant. Instead, **drive each `RowStream` to completion (or cancellation) inside its single `spawn_blocking` task**, pushing row batches to an async `tokio::sync::mpsc` channel and dropping the `RowStream` before the blocking task exits.
   - Every streaming request must also enforce:
     - **Disconnect cancellation:** Wrap the response stream in a `Drop` guard that calls `cancel_token.store(true, Ordering::Relaxed)` and drops the channel receiver so the `spawn_blocking` producer exits and drops `RowStream` immediately when the HTTP client disconnects.
     - **Idle / total stream timeouts:** Abort streams that exceed `max_query_timeout_ms` or stall because a slow client stops reading (backpressure timeout).
3. **`WriteTransaction` holds the exclusive write gate:**
   - While a write transaction is open, *all* other readers and writers block.
   - **Rule for v1:** Do **not** expose unbounded stateful interactive transactions over HTTP in v1. Instead, expose **single-request atomic batch transactions** (`POST /v1/tx`) where the client sends an array of `{ mql, params }` operations and the server runs them inside a single `Database::write_tx()`, committing before returning (or rolling back on the first error).
   - **Rule for v2 (optional interactive transactions):** If stateful multi-request transactions are added later (`/v1/tx/begin` -> `tx_id`), enforce a strict idle TTL (e.g., default 10s, max 60s) with a background reaper that rolls back and drops expired transactions, plus a server-wide cap of 1 active write tx (matching the engine's single-writer model) with a bounded acquire timeout (`503 Service Unavailable` / `409 Conflict` if busy).
4. **Graceful shutdown:**
   - Stop accepting new connections -> signal active query cancel tokens (or wait up to `shutdown_grace_ms`) -> call `db.flush()` -> drop `Arc<Database>` so OS file locks are released before process exit or `ServerHandle::stop()` returns.
5. **Multi-graph lifecycle (`DatabaseManager`):**
   - Support two launch modes using the same core abstraction:
     - **Data-directory mode (`--data-dir ./data`):** Manages multiple named graphs (`./data/<name>/`), lazily opening and caching `Arc<Database>` instances in a `RwLock<HashMap<String, Arc<Database>>>`. Validates graph names strictly (`[a-zA-Z0-9_-]{1,64}`) to prevent path traversal.
     - **Single-graph mode (`hupaludb serve ./my_graph`):** Registers the target folder as the `default` graph and aliases `/v1/query` etc. to `/v1/dbs/default/...`.
   - Deleting a graph removes it from the registry, cancels active queries on that graph, waits for handles to drop (releasing OS locks), and then removes the directory.
6. **Security & scoped access tokens:**
   - Default bind address: `127.0.0.1:7687` (or `127.0.0.1:8080` — pick one consistent default and document it).
   - `--read-only` mode: opens graphs with `DatabaseConfig::with_read_only(true)` and rejects mutating/admin endpoints with `403`.
   - **Scoped API tokens (v1 auth instead of full RBAC):**
     - Bootstrap an admin token via `--admin-token` / `HUPALUDB_ADMIN_TOKEN` (or auto-generate and print once on first start in `--data-dir` mode).
     - Support minting/revoking scoped tokens with `role: admin | read-write | read-only` and optional `graphs: ["*"] | ["family", ...]`.
     - Store only **SHA-256 hashes** of high-entropy random tokens (never plaintext) in `<data-dir>/_server/tokens.json` (with `0600` permissions on Unix) and compare in constant time.
     - Localhost (`127.0.0.1` / `::1`) may run without auth for local dev when explicitly unconfigured; binding to non-loopback interfaces (e.g. `0.0.0.0`) should **require** auth unless `--allow-unauthenticated` is explicitly passed.
   - Request size cap (e.g., 16 MB default for JSON queries; separate configurable limit for `.qm` bulk import uploads).
   - CORS disabled by default; opt-in via `--cors-origin` for external browser clients.

---

## 4. HTTP + JSON Wire Protocol (`/v1`)

The operation set intentionally mirrors the existing RPC surface in `bindings/wasm/js/protocol.ts`.

### 4.1 Endpoints

In `--data-dir` mode, graph operations are scoped under `/v1/dbs/{name}/...`. In single-graph mode (`hupaludb serve ./my_graph`), `/v1/query`, `/v1/execute`, etc. are convenient aliases for `/v1/dbs/default/...`.

#### Server & Admin Endpoints
| Method & Path | Scope | Purpose | Response Body |
| :--- | :--- | :--- | :--- |
| `GET /v1/health` | public | Liveness & server metadata | `{ "status": "ok", "version": "0.1.0", "protocol": 1, "mode": "single" \| "multi", "read_only": false }` |
| `GET /v1/dbs` | auth | List accessible graphs & basic stats | `{ "databases": [{ "name": "family", "loaded": true, "read_only": false }] }` |
| `POST /v1/dbs` | `admin` | Create an empty graph (`{ "name": "social" }`) | `{ "name": "social", "created": true }` |
| `DELETE /v1/dbs/{name}` | `admin` | Close, unlock, and delete a graph | `{ "name": "social", "deleted": true }` |
| `POST /v1/dbs/{name}/import` | `admin` | Bulk-import a `.qm` stream/body into a new graph | `{ "name": "...", "summary": { ... } }` |
| `GET /v1/dbs/{name}/snapshot` | `admin` | Flush + hold read permit briefly to stream a consistent graph snapshot (`.db` + sidecars) | `application/x-tar` (or bundle) stream |
| `POST /v1/dbs/{name}/snapshot` | `admin` | Restore/upload a graph snapshot into a new graph | `{ "name": "...", "restored": true }` |
| `GET /v1/tokens` | `admin` | List token metadata (ID, label, role, graphs, created_at — never secrets) | `{ "tokens": [...] }` |
| `POST /v1/tokens` | `admin` | Mint a scoped API token (`{ "label": "...", "role": "read-only", "graphs": ["family"] }`) | `{ "id": "...", "token": "hdb_..." }` *(shown once)* |
| `DELETE /v1/tokens/{id}` | `admin` | Revoke a token immediately | `{ "id": "...", "revoked": true }` |

#### Per-Graph Query & Data Endpoints (`/v1/dbs/{name}/...` or `/v1/...` for `default`)
| Method & Path | Scope | Purpose | Request Body | Response Body |
| :--- | :--- | :--- | :--- | :--- |
| `GET .../stats` | `read-only` | `DatabaseStats` snapshot | — | `{ "node_count": ..., "edge_count": ..., "page_count": ..., ... }` |
| `GET .../schema` | `read-only` | Labels, property keys, Text/BM25 secondary indexes, tensor dtypes/dims | — | `{ "labels": [...], "keys": [...], "indexes": [...], "tensors": [...] }` |
| `POST .../query` | `read-only` | Materialized MQL read query | `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "format": "typed" \| "plain" }` | `{ "columns": ["?a", ...], "rows": [[...], ...], "elapsed_ms": 4.2 }` |
| `POST .../query/stream` | `read-only` | Streaming MQL read query (NDJSON) | `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "batch_size": 256, "format": "typed" \| "plain" }` | `application/x-ndjson` stream (see §4.2) |
| `POST .../execute` | `read-write` | Single auto-committed mutation / index DDL | `{ "mql": "...", "params": {...}, "timeout_ms": 30000 }` | `{ "summary": { ... }, "elapsed_ms": 2.1 }` |
| `POST .../tx` | `read-write` | Atomic multi-statement write transaction | `{ "statements": [{ "mql": "...", "params": {...}, "mode": "execute" \| "query" }], "timeout_ms": 30000 }` | `{ "results": [...], "elapsed_ms": 5.0 }` |
| `POST .../explain` | `read-only` | Query plan / `EXPLAIN ANALYZE` | `{ "mql": "...", "params": {...}, "analyze": false }` | `{ "text": "...", "report": { ... } }` |
| `POST .../flush` | `read-write` | Flush dirty pages to disk | `{}` | `{ "ok": true }` |
| `POST .../check-integrity` | `admin` | Structural DB integrity check | `{}` | `{ "ok": true, "problems": [] }` |

### 4.2 Streaming Protocol (`POST /v1/query/stream`)

Use **NDJSON** (`Content-Type: application/x-ndjson`) with batched rows to minimize per-row JSON/syscall overhead:

```json
{"type":"meta","columns":["?p","?name","?emb"]}
{"type":"rows","rows":[[...],[...]]}
{"type":"rows","rows":[[...]]}
{"type":"done","row_count":3,"elapsed_ms":12.4}
```

If an error or timeout occurs mid-stream (after HTTP `200 OK` headers are already sent), emit a terminal error frame before closing the body:

```json
{"type":"error","code":"TIMEOUT","message":"Query timed out after 30000 ms"}
```

### 4.3 Typed Value & Tensor Wire Encoding

JSON cannot natively distinguish `i64` (precision loss above $2^{53}$ in JS), `NaN`/`Infinity`, `Decimal`, `DateTime`, `Node`/`Edge`/`Label`/`Key`, `Path`, or `Tensor` (`f32`/`f64`).

Support two formats selected via `"format": "typed"` (default for clients) or `"format": "plain"` (human-friendly for `curl`):

#### `typed` format (lossless, used by official clients)
Keep common JSON primitives lightweight where lossless, and tag rich HupaluDB types with a compact `{"$t": "..."}` envelope (escape user `Dict` keys or tag dicts with `{"$t": "dict", "v": {...}}` so there is **zero ambiguity** with user dicts that happen to contain a `"$t"` key):

| `Value` (`src/catalog/value.rs`) | Wire JSON (`typed`) | Notes |
| :--- | :--- | :--- |
| `Null` | `null` | Native JSON |
| `Bool(b)` | `true` / `false` | Native JSON |
| `String(s)` | `"hello"` | Native JSON |
| `Int(i)` | `42` (or `{"$t":"i64","v":"9007199254740993"}` if `\|i\| > 2^53 - 1`, or always `i64` safe) | Always safe in JS & Python |
| `Double(f)` | `3.14` (or `{"$t":"f64","v":"NaN"\|"Infinity"\|"-Infinity"}` for non-finite) | Preserves IEEE special values |
| `Decimal(d)` | `{"$t":"dec","v":"123.45"}` | Lossless string representation |
| `DateTime(dt)` | `{"$t":"dt","kind":"datetime"\|"date"\|"time"\|"datetimestamp","v":"2026-01-01T00:00:00Z"}` | Matches `DateTimeType` |
| `Node(id)` | `{"$t":"node","v":"N1"}` (resolved via `GraphCatalog`, matching Python/Node bindings) | Preserves named/anon/hex/UUID forms |
| `Edge(id)` | `{"$t":"edge","v":"_e0"}` | Matches bindings |
| `Label(id)` / `Key(id)` | `{"$t":"label","v":"Person"}` / `{"$t":"key","v":"age"}` | Resolved dictionary string |
| `List(xs)` | `[...]` | Recursive wire values |
| `Dict(map)` | `{"$t":"dict","v":{...}}` | Unambiguous vs tagged envelopes |
| `Tensor(t)` | `{"$t":"tensor","dtype":"FLOAT32"\|"FLOAT64","len":384,"b64":"..."}` | Little-endian raw float bytes in base64 (~3x smaller and much faster to parse than JSON float arrays); also accept `{"$t":"tensor","dtype":"FLOAT32","values":[...]}` in *requests* for human/curl convenience |
| `Path(p)` | `{"$t":"path","nodes":[...],"edges":[...]}` | Mirrors resolved path representation in bindings |

> **Shared resolution helper opportunity:** Today `bindings/python/src/values.rs`, `bindings/node/src/values.rs`, and `bindings/wasm/src/values.rs` each implement `Value` -> resolved representation (resolving `NodeId`, `EdgeId`, `LabelId`, `KeyId`, `Path` via `GraphCatalog`). Consider lifting a shared `ResolvedValue` helper into core `hupaludb` (optional or lightweight struct) so the server and all bindings stay 100% consistent.

### 4.4 Error Mapping (`src/error.rs` -> HTTP)

All error responses return a uniform JSON body:

```json
{
  "error": {
    "code": "PARSE_ERROR",
    "message": "Query parse error: unexpected token ..."
  }
}
```

| `DatabaseError` Variant | HTTP Status | `code` |
| :--- | :--- | :--- |
| `ParseError` | `400 Bad Request` | `PARSE_ERROR` |
| `MissingParameter` / `InvalidParameter` | `400 Bad Request` | `INVALID_PARAMETER` |
| `SchemaError` | `400 Bad Request` | `SCHEMA_ERROR` |
| `EntityNotFound` | `404 Not Found` | `ENTITY_NOT_FOUND` |
| `DuplicateNode` / `DuplicateIndex` / `DuplicateRecord` | `409 Conflict` | `CONFLICT` |
| `NodeHasEdges` | `409 Conflict` | `NODE_HAS_EDGES` |
| `DatabaseLocked` | `423 Locked` | `DATABASE_LOCKED` |
| `Interrupted` (timeout) | `408 Request Timeout` | `TIMEOUT` |
| `Interrupted` (cancelled) | `499 Client Closed Request` | `CANCELLED` |
| `QueryExecution` | `400` or `500` (context-dependent) | `QUERY_EXECUTION` |
| `BufferPoolFull` | `503 Service Unavailable` | `BUFFER_POOL_FULL` |
| `NeedsRecovery` / `CorruptedDatabase` / `Io` / `TornPage` | `500 Internal Server Error` | `INTERNAL_ERROR` |
| Unauthorized / Read-only write attempt | `401` / `403` | `UNAUTHORIZED` / `READ_ONLY` |

---

## 5. Official Thin Clients

### 5.1 Python Client (`hupaludb.connect`)

Goal: **Zero mandatory runtime dependencies** (`dependencies = []` in `bindings/python/pyproject.toml` stays empty!) using Python stdlib (`http.client` / `urllib.request`, `json`, `base64`, `array`/`struct` for fast tensor encode/decode).

```python
import hupaludb

with hupaludb.connect("http://127.0.0.1:7687", auth_token="...", timeout_ms=30_000) as db:
    res = db.query(
        "MATCH (?p :Person) WHERE ?p.age >= $min RETURN ?p.name, ?p.emb",
        {"min": 30},
    )
    for row in res:
        print(row["name"], row["emb"])  # row["emb"] is hupaludb.Tensor

    for row in db.stream("MATCH (?a)-[:KNOWS]->(?b) RETURN ?a, ?b"):
        ...

    db.execute('INSERT (N9 :Person {name: $n})', {"n": "Grace"})

    # Atomic batch transaction (v1)
    with db.batch_tx() as tx:
        tx.execute('INSERT (N10 :Person {name: "Linus"})')
        tx.execute('INSERT (N9)-[:KNOWS]->(N10)')
```

**Design notes:**
- Reuse `hupaludb.Tensor`, `DatabaseError`, `QueryCancelledError`, and matching `Row` / `QueryResult` / `RowStream` APIs (`__getitem__`, `to_dict`, `__iter__`, context manager, ASCII table `__str__`).
- Support `timeout_ms` and `CancelToken` (closing the HTTP socket triggers server-side `RowStream` cancellation).
- **Future packaging option:** Publish a tiny pure-Python `hupaludb-client` wheel (sharing the exact same `client.py` + a pure-Python `Tensor` fallback) for minimal Docker images/Lambdas that don't want the compiled Rust extension.

### 5.2 TypeScript / JavaScript Client (`connect`)

Built on standard `fetch`, `ReadableStream`, and `AbortSignal` — works identically in **Node.js (>= 18)** and **Browsers** with zero dependencies:

```ts
import { connect, Tensor } from "hupaludb"; // or "@hupaludb/client"

const db = connect("http://127.0.0.1:7687", { authToken: "...", timeoutMs: 30_000 });
const res = await db.query("MATCH (?p :Person) RETURN ?p.name, ?p.emb");
for await (const row of db.stream("MATCH (?p) RETURN ?p", undefined, { signal })) {
  ...
}
```

- Decode `base64` tensor payloads directly into `Float32Array` / `Float64Array` wrapped in `Tensor`.
- Map `AbortSignal` directly to `fetch(..., { signal })`, which closes the HTTP stream and cancels the server-side query automatically.

---

## 6. Embedding the Server in Python

### 6.1 User Experience

When `bindings/python` compiles with the `hupaludb-server` Rust crate embedded:

1. **CLI out of `pip install hupaludb`:**
   ```bash
   pip install hupaludb
   hupaludb serve ./my_graph --host 127.0.0.1 --port 7687
   ```
   Exposed via `[project.scripts]` in `bindings/python/pyproject.toml`.

2. **Background server from Python (notebooks, tests, RAG pipelines, local UIs):**
   ```python
   import hupaludb

   # Option A: Open a database path in a background Rust HTTP server
   with hupaludb.Server("my_graph", host="127.0.0.1", port=0) as srv:
       print("Listening on", srv.url)
       client = hupaludb.connect(srv.url)
       print(client.stats())

   # Option B: Serve an already-opened embedded Database handle (shares the same Arc<Database>!)
   with hupaludb.open("my_graph") as db:
       with hupaludb.Server(db, port=7687) as srv:
           # Local Python code and external HTTP clients share one BufferManager & RwGate!
           ...
   ```

3. **Blocking server call (for `hupaludb serve` or simple scripts):**
   ```python
   hupaludb.serve("my_graph", host="127.0.0.1", port=7687)  # blocks until Ctrl+C
   ```

### 6.2 Technical Details & Pitfalls to Handle

1. **Share `Arc<Database>` in `bindings/python`:**
   - Ensure `PyDatabase` stores `Arc<Database>` (or `Option<Arc<Database>>` for `close()`) so `Server(db)` can clone the `Arc` cleanly with zero lock conflicts.
2. **GIL freedom & signal handling:**
   - `Server.start()` spawns a dedicated OS thread running a Tokio runtime (`current_thread` or small `multi_thread`), immediately releasing Python's GIL.
   - Blocking `hupaludb.serve(...)` must release the GIL while waiting, periodically polling `py.check_signals()` (e.g., every 100ms) or hooking Python's `SIGINT` handler so `Ctrl+C` triggers graceful Rust shutdown promptly instead of hanging.
3. **`fork()` safety warning:**
   - Never call `os.fork()` / `multiprocessing` (with `fork` start method) *after* starting `hupaludb.Server`, because forked processes inherit a broken Tokio thread pool. Document this clearly and reject/warn if PID changes across calls.
4. **Wheel size & Cargo feature:**
   - Put the embedded server behind a Cargo feature in `bindings/python/Cargo.toml` (e.g., `default = ["server"]` or opt-in during development). Measure the release wheel size delta (expected ~2–4 MB stripped with minimal `tokio`/`axum` features).
5. **Prevent accidental per-worker servers:**
   - Document clearly that multi-worker web apps (Gunicorn/Uvicorn) should run **one** `hupaludb serve` process and connect from each worker with `hupaludb.connect(...)` rather than calling `hupaludb.Server(...)` inside every worker.

---

## 7. Embedded Admin UI (`/ui`)

Provide an optional, self-contained web studio inspired by **PocketBase / Qdrant Dashboard / Neo4j Browser** (rather than a heavy enterprise pgAdmin clone).

### 7.1 Packaging & Security
- **Zero runtime frontend dependencies:** Build the SPA under `ui/` into static gzipped assets and embed them directly into `hupaludb-server` behind a `ui` Cargo feature (`include_bytes!` / `rust-embed`). Keep the built bundle lightweight (~100–200 KB gzipped) using vanilla TypeScript or Preact/Svelte, reusing UX patterns from `bindings/wasm/playground/index.html`.
- **Opt-in / clean separation:** Enable via `--ui` (or default on for `hupaludb serve` on localhost, off by default in minimal headless/Python wheels if wheel size matters).
- **Auth:** The UI talks exclusively to the public `/v1/*` REST API using the browser's `fetch` client. When auth is enabled, prompt for the admin/scoped API token and keep it in `sessionStorage` (or an `HttpOnly; SameSite=Strict` session cookie exchanged from the token — avoid persisting admin tokens in `localStorage`).

### 7.2 High-Value v1 Screens
1. **MQL Studio:**
   - Query editor with syntax highlighting, schema-backed autocomplete (via `GET .../schema`), query history, `$param` + `Tensor` JSON/array inputs, cancel button (`AbortController`), and elapsed time display.
   - Multiple result views: **Table**, **JSON**, **Simple Graph Canvas** (when results contain nodes/edges/paths), and **`EXPLAIN [ANALYZE]`** plan viewer.
2. **Graphs & Schema Manager:**
   - List graphs, create empty graphs, upload/import `.qm` files, download/upload snapshots, and delete graphs (with confirmation).
   - View `DatabaseStats`, schema sidebar (labels, property keys, tensor dimensions/dtypes, Text/BM25 secondary indexes), and run `check_integrity`.
3. **Access Tokens:**
   - Mint scoped API tokens (`admin`, `read-write`, `read-only`, restricted to specific graphs), copy-once secret banner, and revoke existing tokens.

### 7.3 One-Command Local Explorer (`hupaludb ui`)
- Provide `hupaludb ui <db_dir>` (and `hupaludb.ui(path)` in Python) for embedded-only users: opens the graph `--read-only` (shared OS lock, safe alongside other readers), binds to `127.0.0.1:0`, prints the URL, and opens the default browser directly to `/ui`.

### 7.4 Built-in MCP Server (`hupaludb mcp` / `/mcp`)
- Expose a thin Model Context Protocol adapter (gated by Cargo feature `mcp`) for GraphRAG / AI-agent workflows in two transports:
  - **Stdio (`hupaludb mcp <db_dir>`):** Zero-config local integration with MCP-compatible coding/AI agents.
  - **Streamable HTTP (`/mcp` on `hupaludb-server`):** Reuses the same `DatabaseManager` and scoped bearer tokens.
- **Read-only by default** (explicit `--allow-writes` opt-in), exposing concise tools backed by existing endpoints: `list_databases`, `get_schema`, `query`, `explain`, and a guided `hybrid_search` / `bm25_search` helper.

---

## 8. Phased Implementation Plan

Each phase is independently shippable and testable.

### Phase 0 — Small Core Ergonomics Prep *(Completed)*
- Audited `src/db.rs`: verified `Database`, `SchemaSummary`, and `ResolvedValue` are `Send + Sync` and `RowStream`/`OwnedWriteTransaction` are `Send`; verified OS file locks are released cleanly when the final `Arc<Database>` drops; documented the `RwGate` `reader_threads` invariant in §3.2 (`spawn_blocking` tasks must drive `RowStream` to drop rather than returning open streams across pooled threads).
- Added shared `ResolvedValue`, `ResolvedNode`, `ResolvedPath`, `ResolvedPathStep`, and caching `ValueResolver` in `src/catalog/resolved.rs` (zero new dependencies; existing bindings left untouched).
- Added `Database::schema_summary()` and `SchemaSummary` (`LabelSchema`, `PropertyKeySchema`, `TensorPropertySchema`, `SecondaryIndexMeta`) in `src/db.rs` and re-exported them from `src/lib.rs`.
- Added unit and concurrency tests in `tests/embedded_db_test.rs`.

### Phase 1 — `hupaludb-server` Crate (Core HTTP Server + Multi-Graph + Scoped Tokens) *(Completed)*
- Created `server/` workspace crate (`hupaludb-server`) with `ServerConfig`, `DatabaseManager` (`--data-dir` multi-graph + single-graph `default` alias), `TokenStore` (SHA-256 hashed scoped API tokens persisted to `_server/tokens.json`), `ServerHandle`, `start_server_single`, and `start_server_multi`.
- Implemented `codec.rs` (typed + plain JSON value encoding, base64 + array tensor codec, ISO-8601 `DateTime`, params decoder), `error.rs` (`DatabaseError` -> HTTP status + error code), `snapshot.rs` (consistent `.tar` export via `Database::with_read_lock` + validated restore), and `stream.rs` (NDJSON streaming driven inside `spawn_blocking` with `CancelOnDropStream`).
- Implemented `/v1/health`, `/v1/dbs` (list/create/delete/import/snapshot), `/v1/tokens` (list/mint/revoke), per-graph `/v1/dbs/{name}/...`, and single-graph `/v1/...` shorthand routes with auth scopes, `--read-only`, non-loopback auth guard, CORS, concurrency semaphore, and query timeouts.
- Verified with `server/tests/http_api_test.rs`, `cargo clippy`, and core integration tests.

### Phase 2 — CLI Subcommands (`serve`, Remote `query`) & Docker *(Completed)*
- Added `hupaludb-server` binary (`server/src/main.rs`) supporting both single-graph (`hupaludb-server <db_dir>`) and multi-graph (`--data-dir <dir>`) modes, `--host`, `--port`, `--read-only`, `--create-if-missing`, `--buffer-pool-mb`, `--admin-token` / `HUPALUDB_ADMIN_TOKEN`, `--allow-unauthenticated`, `--timeout-ms`, `--max-timeout-ms`, `--max-concurrent`, `--cors-origin`, and clean `SIGINT`/`SIGTERM` graceful shutdown.
- Added `hupaludb serve` subcommand in `src/main.rs` delegating to the sibling `hupaludb-server` binary without adding circular or HTTP dependencies to core `hupaludb`.
- Added zero-dependency HTTP/1.1 + JSON remote client (`src/cli/remote.rs`) and wired `--url`, `--db`, `--token` (`HUPALUDB_TOKEN`), and `--timeout-ms` into `hupaludb query` (single query, `--file`, `--csv`, table, `EXPLAIN`, updates, and interactive REPL with `Ctrl+C` cancellation).
- Added CLI integration tests (`server/tests/cli_serve_test.rs`), multi-stage `Dockerfile`, and updated `README.md` and `AGENTS.md`. (`--ui` and `--mcp` flags will be added alongside Phases 6 and 7.)

### Phase 3 — Python Thin Client (`hupaludb.connect`)
- Add `bindings/python/python/hupaludb/client.py` (stdlib-only HTTP client) and type stubs in `__init__.pyi`.
- Support `connect(url, database="default", auth_token=..., timeout_ms=...)` plus admin helpers (`list_databases()`, `create_database()`, `delete_database()`, `schema()`, `download_snapshot()`, `upload_snapshot()`).
- Implement `RemoteDatabase`, `RemoteRow`, `RemoteQueryResult`, `RemoteRowStream`, `RemoteBatchTx` with API parity to embedded classes.
- Write `bindings/python/tests/test_client.py` running the same query/tensor/mutation/streaming/cancellation scenarios against a running server and asserting identical results to embedded `Database`.
- **Done criteria:** `pytest bindings/python/tests` passes with zero new Python runtime dependencies.

### Phase 4 — Python-Embedded Server (`hupaludb.Server` & `hupaludb serve`)
- Add optional `server` feature in `bindings/python/Cargo.toml` depending on `hupaludb-server`.
- Expose `Server(path_or_db, ...)`, `serve(path_or_db, ...)` in `bindings/python/src/server.rs`, releasing the GIL and handling `SIGINT` cleanly.
- Add `[project.scripts] hupaludb = "hupaludb._cli:main"` in `bindings/python/pyproject.toml`.
- Add `bindings/python/tests/test_embedded_server.py` testing:
  - `with hupaludb.Server(path, port=0) as srv:` + `hupaludb.connect(srv.url)` round-trip.
  - Serving an already-open `Database` handle concurrently with in-process Python reads/writes.
  - Clean shutdown releasing the OS file lock so another `hupaludb.open(path)` succeeds immediately afterward.
  - Wheel size check with `maturin build --release`.
- **Done criteria:** `pip install` / `maturin develop` enables both `hupaludb serve` CLI and `hupaludb.Server(...)` in Python.

### Phase 5 — TypeScript / JavaScript Client (`connect`)
- Add `fetch`-based client (in `bindings/node` / shared package `@hupaludb/client`) usable in both Node.js and browsers (and reused directly by the embedded Admin UI in Phase 6).
- Support `database` selection, bearer token auth, `AbortSignal` cancellation, `AsyncIterable` NDJSON streaming, `schema()`, snapshot export/import, and typed `Tensor` (`Float32Array`/`Float64Array`) decoding.
- Add Node + browser tests mirroring `bindings/node/tests/` and `bindings/wasm/tests/`.
- **Done criteria:** `npm run typecheck && npm test` passes against a live `hupaludb serve` instance.

### Phase 6 — Embedded Admin UI (`/ui`) & Local Explorer (`hupaludb ui`)
- Build the lightweight SPA under `ui/` consuming the Phase 5 TypeScript client.
- Implement the three v1 screens: MQL Studio (schema-backed autocomplete + table + graph canvas + `EXPLAIN ANALYZE`), Graphs & Schema Manager (create/delete/import `.qm`/snapshots/stats/schema/indexes/integrity), and Access Tokens (mint/revoke scoped tokens).
- Embed built static assets in `server/src/ui.rs` behind the `ui` Cargo feature, add `hupaludb ui <db_dir>` (read-only local browser launch), and add Playwright E2E smoke tests against a live server.
- **Done criteria:** Opening `http://127.0.0.1:7687/ui` or running `hupaludb ui ./family` works cleanly end-to-end.

### Phase 7 — Built-in MCP Server (`hupaludb mcp` & `/mcp`)
- Add `server/src/mcp.rs` behind Cargo feature `mcp`, exposing `list_databases`, `get_schema`, `query`, `explain`, and `hybrid_search` / `bm25_search` (read-only by default, opt-in `--allow-writes`).
- Wire both stdio (`hupaludb mcp <db_dir>`) and Streamable HTTP (`/mcp` on `hupaludb-server` using scoped tokens).
- Add MCP protocol tests verifying tool schemas, read-only enforcement, and query timeouts.
- **Done criteria:** An MCP client can inspect schema and run MQL + hybrid search queries against a local or remote HupaluDB instance.

### Phase 8 — Future Enhancements (Deferred Until Needed)
- **Lease-based interactive transactions:** `/v1/dbs/{name}/tx/begin` with strict idle TTL reaper (only if users genuinely need multi-roundtrip read-modify-write over HTTP).
- **Full user/role RBAC:** Multi-user accounts, passwords/OIDC, and fine-grained per-label/property ACLs if multi-tenant deployments demand it.
- **Binary wire format / Arrow / MessagePack:** Optional `Accept: application/msgpack` or Arrow IPC for ultra-high-throughput vector/graph transfers if base64 JSON ever becomes a bottleneck.
- **Observability:** OpenAPI 3.1 spec (`/v1/openapi.json`) and Prometheus `/metrics`.

---

## 9. Open Decisions to Confirm Before Starting Phase 1

1. **Default port:** `7687` (familiar to graph DB users) or `8080` / `8484`?
2. **CLI packaging:** Gate `hupaludb serve` behind a Cargo feature on the main `hupaludb` binary, or make `hupaludb-server` a separate binary (or both)?
3. **Python wheel default:** Enable the embedded Rust server (and optionally `--ui`) in default PyPI wheels (~2–4 MB extra) or ship it as a separate wheel/extra?
4. **Value resolution sharing:** Extract a shared `ResolvedValue` struct in core `hupaludb` upfront (Phase 0) or keep the initial codec local to `server/src/codec.rs` and unify later?
5. **Admin UI stack:** Vanilla TypeScript (matching `bindings/wasm/playground/`) or Preact/Svelte for cleaner component state?
