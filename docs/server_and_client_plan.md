# HupaluDB Server, Client & Python-Embedded Server Plan

This document outlines the architecture, wire protocol, client design, Python-embedded server integration, and phased implementation plan for adding an optional client/server layer on top of HupaluDB's embedded engine.

---

## 1. Motivation & Design Goals

HupaluDB is embedded-first: a single process opens `graph.db` with an OS file lock (`DatabaseConfig::lock_file` in `src/db.rs`), sharing a thread-safe `BufferManager` and in-process `RwGate` across threads.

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
│   │   └── error.rs            # DatabaseError -> HTTP status + machine error code
│   └── tests/
│       └── http_api_test.rs    # End-to-end HTTP integration tests (ephemeral port 0)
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
| `GET /v1/dbs/{name}/snapshot` | `admin` | Flush + hold read permit briefly to stream a consistent graph snapshot (`graph.db`) | `application/x-tar` (or bundle) stream |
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
Keep common JSON primitives lightweight where lossless, and tag rich HupaluDB types with a compact `{"$t": "..."}` envelope. The shapes below are the **implemented** contract in `server/src/codec.rs`, pinned by the golden fixture `server/tests/fixtures/wire_values.json` (asserted by `server/tests/wire_codec_test.rs` and reused by the official client tests):

| `Value` (`src/catalog/value.rs`) | Wire JSON (`typed`) | Notes |
| :--- | :--- | :--- |
| `Null` | `null` | Native JSON |
| `Bool(b)` | `true` / `false` | Native JSON |
| `String(s)` | `"hello"` | Native JSON |
| `Int(i)` | `42`, or `{"$t":"i64","v":"9007199254740999"}` when `\|i\| > 2^53 - 1` | JS-safe integers stay native JSON |
| `Double(f)` | `3.14`, or `{"$t":"f64","v":"NaN"\|"Infinity"\|"-Infinity"}` for non-finite | Preserves IEEE special values |
| `Decimal(d)` | `{"$t":"dec","v":"123.45"}` | Lossless string representation |
| `DateTime(dt)` | `{"$t":"dt","kind":"date"\|"datetime"\|"time","v":"2026-01-01T00:00:00"}` | ISO-8601 lexical value; `kind` matches `DateTimeType` |
| `Node(id)` | `{"$t":"node","id":1,"kind":"string"\|"uint64"\|"hex"\|"uuid","v":"N1"}` | `id` is the internal numeric ID; `v` is the resolved name (`uint64`/`hex`/`uuid` render as decimal / `0x…` / canonical UUID) |
| `Edge(id)` | `{"$t":"edge","id":5}` | Internal numeric edge ID |
| `Label(id)` / `Key(id)` | `{"$t":"label","v":"Person"}` / `{"$t":"key","v":"age"}` | Resolved dictionary string |
| `List(xs)` | `[...]` | Recursive wire values |
| `Dict(map)` | `{"$t":"dict","v":{...}}` | Always wrapped, so a user dict may carry a literal `"$t"` key |
| `Tensor(t)` | `{"$t":"tensor","dtype":"FLOAT32"\|"FLOAT64","dim":384,"b64":"..."}` | Little-endian raw float bytes in base64; requests may also use `{"$t":"tensor","dtype":"FLOAT32","values":[...]}` for human/curl convenience |
| `Path(p)` | `{"$t":"path","nodes":[<node>...],"steps":[{"edge_id":5,"label":"KNOWS","inverse":false}]}` | `nodes` are typed node envelopes; `steps` carry edge ID, resolved label, and direction |

**Request-side (`params`) decoding rule.** An object is treated as a tagged envelope **only** when its `"$t"` value is one of the recognized tags (`i64`, `f64`, `dec`, `dt`, `dict`, `node`, `edge`, `tensor`). Any other object — including one with a literal `"$t"` key such as `{"$t":"hello","x":1}` — decodes as a plain dict. A dict that itself looks exactly like an envelope (e.g. `{"$t":"i64","v":"42"}`) must be wrapped as `{"$t":"dict","v":{"$t":"i64","v":"42"}}` to disambiguate; note that values *inside* a dict envelope are still decoded recursively, so an envelope-shaped nested value is interpreted as its tagged type.

**`plain` format** is human-friendly and lossy: non-finite doubles render as Rust's `f64` strings (`"NaN"`, `"inf"`, `"-inf"`), tensors become JSON float arrays (`null` for non-finite), nodes/edges/labels/keys become strings, and paths become `{"nodes":[names],"steps":[...]}`. Official clients must always request `typed`.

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

### 4.5 Client Conformance Requirements

Every official client (Python, TypeScript, Admin UI) must:

1. **Negotiate the protocol version.** `GET /v1/health` returns `"protocol": 1`. Clients check it on connect and fail fast with a clear error on mismatch rather than mis-decoding responses.
2. **Always request `"format": "typed"`.** `plain` is lossy and intended only for `curl`/ad-hoc inspection.
3. **Decode against the golden fixture.** `server/tests/fixtures/wire_values.json` is the shared wire contract; client test suites decode the same cases so the server and all clients cannot drift.
4. **Never auto-retry mutations.** A network failure on `execute`/`tx` may occur *after* the server committed; blind retries duplicate writes. Reads and streams are safe to retry. Surface transport errors to the caller instead.
5. **Map error codes to the native exception hierarchy** (§4.4), e.g. `PARSE_ERROR` → `ParseError`, `INVALID_PARAMETER` → `ParameterError`, `TIMEOUT` → `TimeoutError`, `CANCELLED` → `QueryCancelledError`.

**Batch-transaction parity gap (document, do not emulate).** The embedded `WriteTransaction` allows host-language logic *between* statements (read-your-writes, conditional branches). The remote `POST /v1/tx` is a single atomic round-trip: statements are buffered and committed together, so per-statement results are only available after commit. Interactive multi-request transactions remain deferred to Phase 8.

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

> **Removed.** The Admin UI, the server's `ui` feature, `--ui` and `hupaludb ui` were removed in favour of the WebAssembly browser playground in `ui/` ([ui_plan.md](ui_plan.md)). Serving the playground from the server, with a remote connection, is on that plan's backlog. This section and Phases 6a–6b are kept as history.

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

### Phase 3 — Python Thin Client (`hupaludb.connect`) *(Completed)*
- Added `bindings/python/python/hupaludb/client.py` (stdlib-only HTTP client: `http.client`, `json`, `base64`, `array`) and type stubs in `__init__.pyi`; exported `connect` and the `Remote*` classes from `hupaludb/__init__.py`. `dependencies = []` stays empty.
- `connect(url, database="default", auth_token=..., timeout_ms=...)` (token falls back to `HUPALUDB_TOKEN`) plus admin helpers: `list_databases()`, `create_database()`, `delete_database()`, `import_qm()`, `schema()`, `download_snapshot()`, `upload_snapshot()`, `list_tokens()`, `mint_token()`, `revoke_token()`.
- Implemented `RemoteDatabase`, `RemoteRow`, `RemoteQueryResult`, `RemoteRowStream`, `RemoteBatchTx`, `RemoteCancelToken`, `RemoteMutationSummary`, `RemoteDatabaseStats`, `RemoteExplainReport` with API parity to the embedded classes (including `?`-prefix column lookup, ASCII-table `__str__`, and millisecond-precision temporal params matching `bindings/python/src/values.rs`).
- Honors §4.5: checks `protocol` on connect (fails fast on mismatch), always requests `typed`, decodes the shared golden fixture, never auto-retries mutations, and maps error codes onto the native exception classes (`ParseError`, `ParameterError`, `QueryError`, `QueryCancelledError`, `TimeoutError`, `PermissionError`, …). Streaming cancellation closes the HTTP connection so the server aborts the query and releases its read permit.
- Added `bindings/python/tests/test_client.py` (28 tests): query/param/tensor/path parity vs embedded `Database`, streaming + cancellation, batch-tx commit/rollback, error mapping, admin/token/snapshot helpers, and golden-fixture decode conformance.
- **Done criteria met:** `pytest bindings/python/tests` passes (41 passed, 1 skipped) with zero new Python runtime dependencies. Dev setup: `python -m venv .venv && pip install maturin pytest && maturin develop` in `bindings/python`.

### Phase 4 — Python-Embedded Server (`hupaludb.Server` & `hupaludb serve`) *(Completed)*
- Added a default-on `server` feature in `bindings/python/Cargo.toml` (`dep:hupaludb-server` + `dep:tokio`); `ui` stays off. **Measured release wheel delta: ~1.0 MB** (3.93 MB with server vs 2.92 MB without, arm64 macOS) — well under the 2–4 MB estimate, confirming default-on.
- Added `bindings/python/src/server.rs`: `Server(path_or_db, ...)` and blocking `serve(...)` run `hupaludb-server` on a dedicated OS thread owning a multi-thread Tokio runtime (GIL released while serving). Supports server-owned path mode, shared `Server(db)` mode (clones `PyDatabase`'s `Arc<Database>`), and `data_dir=` multi-graph mode. `serve()` polls `py.check_signals()` every 100 ms so `Ctrl+C` triggers graceful shutdown.
- **Shared-handle shutdown safety:** added `ServerConfig::flush_on_shutdown` (default `true`) and `DatabaseManager::shutdown_all_with_flush`. `Server(db)` sets it `false` so shutdown drops only the server's `Arc` clone without flushing — flushing acquires the exclusive write gate and would otherwise block on an owner-held `WriteTransaction`. The Python `Database` stays open and usable.
- Added `[project.scripts] hupaludb = "hupaludb._cli:main"` and `bindings/python/python/hupaludb/_cli.py` (`hupaludb serve ...`, single + `--data-dir` modes, `SIGINT` → exit 130). Exported `Server`/`serve` from `__init__.py` (guarded for no-server builds) with type stubs in `__init__.pyi`.
- Added `bindings/python/tests/test_embedded_server.py` (7 tests): path round-trip + lock release, shared-handle concurrent reads/writes, **shutdown with an open embedded write tx does not block**, read-only enforcement, multi-graph `data_dir`, CLI `SIGINT` graceful shutdown + unlock, idempotent `stop()`.
- **Done criteria met:** `pip install -e .` installs the `hupaludb serve` console script; `hupaludb.Server(...)` works in Python. `pytest bindings/python/tests` passes (48 passed, 1 skipped). Note: `maturin develop` builds the extension but does not install console scripts — use `pip install -e .` (or a built wheel) for the `hupaludb` entrypoint.

### Phase 5 — TypeScript / JavaScript Client (`connect`) *(Completed)*
- Added a standalone zero-dependency package `bindings/client-ts/` (`@hupaludb/client`), `fetch`-based and usable in Node.js >= 18 and browsers (reused by the Admin UI in Phase 6). TypeScript compiled to ESM + `.d.ts`; `dependencies = {}`.
- `connect(url, { database, authToken, timeoutMs })` (Node `HUPALUDB_TOKEN` fallback) with `RemoteDatabase`, `Row`, `QueryResult`, `RowStream` (`AsyncIterable` NDJSON), `RemoteBatchTx` + `transaction(fn)`, and admin helpers (`listDatabases`, `createDatabase`, `deleteDatabase`, `importQm`, `downloadSnapshot`, `uploadSnapshot`, `listTokens`, `mintToken`, `revokeToken`).
- Typed decoding mirrors the Node binding: `bigint` for large `i64`, exact decimal strings, `Date`, `Uint8Array` (hex nodes), canonical UUID strings, formatted path strings, and `Tensor` backed by `Float32Array`/`Float64Array`. Error hierarchy mapped from server codes.
- `AbortSignal` cancellation closes the connection so the server aborts the query and releases its read permit. The user-signal link is kept alive for the whole stream lifetime (a bug where it was detached once headers arrived was fixed), with per-row abort checks.
- Added `tests/golden.test.mjs` (shared-fixture decode conformance), `tests/client.test.mjs` (15 live-server tests), `tests/types.test.ts` (compile-time API check), and `tests/browser.e2e.mjs` + harness (Playwright Chromium against a live server with CORS).
- **Done criteria met:** `npm run typecheck` clean; `npm test` 15/15 pass; `npm run test:browser` 1/1 pass against a live `hupaludb-server`.

### Phase 6a — Embedded Admin UI Core (`/ui`) & Local Explorer (`hupaludb ui`) *(Completed)*
- Built a vanilla-TS SPA under `ui/` (`@hupaludb/ui`, zero runtime deps) consuming the Phase 5 client source; esbuild (build-time only) bundles client + UI into a single `ui/dist/app.js` (**26 KB raw / ~9 KB gzipped**, far under the 100–200 KB target) plus `index.html`/`style.css`.
- Core screens: **MQL Studio** (Table / JSON / Plan views, query history in `sessionStorage`, `AbortController` cancel, Ctrl/Cmd+Enter run, elapsed time), **Graphs & Schema Manager** (list/create/delete graphs, `.qm` import, snapshot download/restore, stats, schema sidebar with labels/keys/tensors/indexes, integrity check), and **Access Tokens** (mint scoped tokens with copy-once secret banner, revoke). Auth token prompted via dialog and kept in `sessionStorage` (never `localStorage`).
- Embedded assets in `server/src/ui.rs` behind the **opt-in `ui` Cargo feature** (`include_bytes!`), served at `/ui` (redirects to `/ui/` so relative assets resolve), `/ui/app.js`, `/ui/style.css`. Gated by `ServerConfig::serve_ui` / `--ui`; default builds/tests are unaffected (no asset dependency). `/ui` → `/ui/` redirect fixed a relative-asset 404.
- Added `hupaludb ui <db_dir> [--port N]` in `src/main.rs`: delegates to the sibling `hupaludb-server --ui --read-only --port 0 <db_dir>`, prints the URL, and opens the browser to `/ui` (platform `open`/`xdg-open`/`start`).
- Added `ui/tests/ui.e2e.mjs` (Playwright Chromium, 3 smoke tests: query execution, Explain plan, Graphs stats/schema) against a live `--ui` server.
- **Done criteria met:** `http://127.0.0.1:<port>/ui` works end-to-end (3/3 E2E pass); `hupaludb ui` delegates correctly. Build: `npm run build` in `ui/`, then `cargo build -p hupaludb-server --features ui --bin hupaludb-server`. UI is opt-in via `--ui` (not default-on); `ui/dist` is gitignored, so build the UI before compiling with the `ui` feature.

### Phase 6b — Admin UI Graph Canvas & Autocomplete Polish *(Completed)*
- Added a **Graph** result view (`ui/src/graph.ts`): extracts typed `node`/`path` envelopes from the raw wire JSON, lays nodes out with a Fruchterman–Reingold force simulation, and renders interactive SVG — draggable nodes, scroll-to-zoom, background pan, directed edge arrowheads + labels. Edges come from path steps (standalone `edge` envelopes carry no endpoints).
- Added `RemoteDatabase.queryRaw()` to `@hupaludb/client` (returns raw `typed` JSON with envelopes intact) so the UI can distinguish node/edge/path cells; `query()` now delegates to it. Client tests still 15/15.
- Added **schema-backed autocomplete** (`ui/src/autocomplete.ts`) to the MQL editor: suggests labels after `:`, property keys after `.`, both otherwise; keyboard navigation (↑/↓/Enter/Tab/Esc) and click-to-accept. Suggestions come from a cached `GET .../schema`, refreshed on connect and graph switch.
- Added a `ui` TypeScript typecheck (`tsc --noEmit`, DOM + `ESNext.Disposable` libs); fixed `Params` typing and `Blob`/`ArrayBuffer` handling. UI bundle now ~33 KB raw.
- Extended `ui/tests/ui.e2e.mjs` with Graph-view (nodes + edges from a path result) and autocomplete (suggests `Person`, accepts via Enter) tests.
- **Done criteria met:** graph results render interactively and autocomplete suggests labels/keys from the schema — `npm run typecheck` clean and `npm test` 5/5 E2E pass.

### Phase 7 — Built-in MCP Server (`hupaludb mcp` & `/mcp`) *(Completed)*
- Added `server/src/mcp.rs` behind the opt-in `mcp` Cargo feature: a thin JSON-RPC 2.0 adapter (`initialize` with protocol-version negotiation, `ping`, `tools/list`, `tools/call`) exposing `list_databases`, `get_schema`, `query`, `explain`, `bm25_search`, `hybrid_search`, and a gated `execute`. Each tool advertises a JSON Schema `inputSchema`. Read-only by default; `execute` is listed only with `--allow-writes` (`ServerConfig::mcp_allow_writes`) and respects server read-only mode. Search helpers build `CALL BM25_SEARCH` / `CALL HYBRID_SEARCH` MQL with safely-escaped string literals; queries run with a condvar-based timeout watchdog.
- Wired **Streamable HTTP** (`POST /mcp`, scoped bearer-token auth via the existing `AuthIdentity`, per-tool graph read-scope checks, `Mcp-Session-Id` header on initialize, blocking work offloaded to `spawn_blocking` under the concurrency semaphore) and **stdio** (`hupaludb-server mcp <db_dir>` / `--data-dir`, newline-delimited JSON-RPC). Added `hupaludb mcp` in `src/main.rs` delegating to the sibling binary.
- Added `server/tests/mcp_test.rs` (gated `#![cfg(feature = "mcp")]`, 6 tests): initialize + tool schemas, query/schema/explain/list tools, BM25 + hybrid search, read-only enforcement + `--allow-writes`, query timeout, and the stdio transport via the spawned binary.
- **Done criteria met:** an MCP client can inspect schema and run MQL + hybrid search over both HTTP and stdio — `cargo test -p hupaludb-server --features mcp --test mcp_test` 6/6 pass; `hupaludb mcp` delegation verified end-to-end; clippy clean (default / `mcp` / `ui` / `mcp,ui`). Build: `cargo build -p hupaludb-server --features mcp --bin hupaludb-server`.

### Phase 8 — Future Enhancements (Deferred Until Needed)
- **Lease-based interactive transactions:** `/v1/dbs/{name}/tx/begin` with strict idle TTL reaper (only if users genuinely need multi-roundtrip read-modify-write over HTTP).
- **Full user/role RBAC:** Multi-user accounts, passwords/OIDC, and fine-grained per-label/property ACLs if multi-tenant deployments demand it.
- **Binary wire format / Arrow / MessagePack:** Optional `Accept: application/msgpack` or Arrow IPC for ultra-high-throughput vector/graph transfers if base64 JSON ever becomes a bottleneck.
- **Observability:** OpenAPI 3.1 spec (`/v1/openapi.json`) and Prometheus `/metrics`.

---

## 9. Resolved Decisions

Decisions made during Phases 0–2 (recorded so they are not re-litigated):

1. **Default port:** `7687` (`server/src/state.rs::DEFAULT_PORT`), bound to `127.0.0.1`.
2. **CLI packaging:** `hupaludb-server` is a **separate binary**; `hupaludb serve` delegates to the sibling binary, keeping HTTP/async dependencies out of the core `hupaludb` crate (no Cargo feature on the main binary).
3. **Python wheel default:** the embedded `server` feature ships **default-on** (Phase 4) so `hupaludb serve` works out of the box; `ui` stays off by default.
4. **Value resolution sharing:** shared `ResolvedValue` / `ValueResolver` live in core `hupaludb` (`src/catalog/resolved.rs`, Phase 0); the server codec builds on them. Existing bindings were left untouched.
5. **Admin UI stack:** deferred to Phase 6a; vanilla TypeScript (matching `bindings/wasm/playground/`) is the leading candidate.

Still open (decide when the relevant phase starts):

- **Admin UI stack** final choice (vanilla TS vs Preact/Svelte) — Phase 6a.
- **MCP vs graph-canvas priority** (Phase 7 vs 6b) if AI-agent workflows matter more than the canvas — user call.
