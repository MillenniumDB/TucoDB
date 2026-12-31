# HTTP API Reference

The `/v1` JSON API of `tucodb serve`. To run the server, see the [server guide](../guides/server.md).

- Requests and responses are JSON (`Content-Type: application/json`) by default, except imports,
  snapshots and streams.
- `/query`, `/query/stream`, `/execute`, and `/explain` also accept raw MQL with
  `Content-Type: text/plain` (or `application/mql`), taking optional `?timeout_ms=...&format=plain|typed&batch_size=...&analyze=true`
  query parameters (`format` defaults to `plain` for `text/plain` bodies). Use `application/json`
  when passing `$params`.
- `/query` and `/query/stream` return RFC 4180 **CSV by default** (`Content-Type: text/csv; charset=utf-8`,
  streamed in batches on `/query/stream`). Pass `Accept: application/json` (or `application/x-ndjson`
  for streaming) to receive JSON/NDJSON instead (which the official Python/TS clients do automatically).
- With authentication on, send `Authorization: Bearer <token>`. Each endpoint needs the role
  shown in its **Scope** column; `admin` can do everything. See
  [tokens](../guides/server.md#authentication-and-tokens).
- In `--data-dir` mode, use `/v1/dbs/{path}/...`, where `{path}` can be a flat name (`social`)
  or an arbitrary nested namespace path (`org/team/social`, up to 8 segments). In single-database
  mode, `/v1/query`, `/v1/execute` and the rest act on that database (its name is `default`).
- `GET /v1/health` returns `"protocol": 1`. A client should check it and stop if it doesn't know
  that version.

## Endpoints

### Server and admin

| Method & Path | Scope | Purpose | Response Body |
| :--- | :--- | :--- | :--- |
| `GET /v1/health` | public | Liveness & server metadata (`503` with `"status": "draining"` during graceful shutdown) | `{ "status": "ok" \| "draining", "version": "0.1.0", "protocol": 1, "mode": "single" \| "multi", "read_only": false, "auth_enabled": true, "ui_enabled": true }` |
| `GET /v1/metrics` | `admin` | Runtime concurrency, drain state, and `DatabaseManager` cache/hydration/eviction counters | `{ "draining": false, "max_concurrent_queries": 8, "available_concurrency_permits": 8, "loaded_graphs": 3, "cached_bytes": ..., ... }` |
| `GET /v1/namespaces` | auth | List accessible namespaces and their graph counts (optional `?prefix=org`) | `{ "namespaces": [{ "name": "org/team", "graph_count": 2, "direct_graph_count": 2 }] }` |
| `POST /v1/namespaces` | `admin` | Create a (possibly nested) namespace (`{ "name": "org/team" }`) with an empty `default` graph | `{ "name": "org/team", "created": true }` |
| `DELETE /v1/namespaces/{*name}` | `admin` | Delete an empty namespace (pass `?force=true` to delete all graphs inside it) | `{ "name": "org/team", "deleted": true, "deleted_graphs": 0 }` |
| `GET /v1/dbs` | auth | List accessible graphs (optional `?namespace=org/team&recursive=true\|false`) | `{ "databases": [{ "name": "org/team/social", "namespace": "org/team", "loaded": true, "read_only": false }] }` |
| `POST /v1/dbs` | `admin` | Create an empty graph (`{ "name": "org/team/social" }` or `{ "namespace": "org/team", "name": "social" }`) | `{ "name": "org/team/social", "namespace": "org/team", "created": true }` |
| `DELETE /v1/dbs/{*name}` | `admin` | Close, unlock, and delete a graph | `{ "name": "org/team/social", "deleted": true }` |
| `POST /v1/dbs/{*name}/import` | `admin` | Stream-import a `.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz` body into a new graph (auto-detected by magic bytes, pipelined decompression) | `{ "name": "...", "namespace": "...", "summary": { ... } }` |
| `GET /v1/dbs/{*name}/snapshot` | `admin` | Flush + hold read permit while streaming the raw binary database file (tensors and secondary indexes included) | `application/octet-stream` (`<short>.db`) |
| `POST /v1/dbs/{*name}/snapshot` | `admin` | Stream-restore a raw TucoDB database file (verified by magic number) or legacy `.tar` snapshot into a new graph | `{ "name": "...", "namespace": "...", "restored": true }` |
| `GET /v1/tokens` | `admin` | List token metadata (ID, label, role, graphs, created_at — never secrets; `501` with a custom `AuthProvider`) | `{ "tokens": [...] }` |
| `POST /v1/tokens` | `admin` | Mint a scoped API token (`{ "label": "...", "role": "read-only", "graphs": ["org/team/*"] }`; `501` with a custom `AuthProvider`) | `{ "id": "tok_...", "token": "tdb_...", ... }` (the token is shown only once) |
| `DELETE /v1/tokens/{id}` | `admin` | Revoke a token immediately (`501` with a custom `AuthProvider`) | `{ "id": "...", "revoked": true }` |

### Each database (`/v1/dbs/{*name}/...`, or `/v1/...` in single-database mode)

| Method & Path | Scope | Purpose | Request Body | Response Body |
| :--- | :--- | :--- | :--- | :--- |
| `GET .../stats` | `read-only` | `DatabaseStats` snapshot | — | `{ "node_count": ..., "edge_count": ..., "page_count": ..., ... }` |
| `GET .../schema` | `read-only` | Labels, property keys, Text/BM25 secondary indexes, tensor dtypes/dims | — | `{ "labels": [...], "keys": [...], "indexes": [...], "tensors": [...] }` |
| `GET .../export` | `read-only` | Stream the graph in lossless Quad Model (`.qm`) text format | — | `text/plain; charset=utf-8` stream (`<short>.qm`) |
| `GET .../snapshot` | `admin` | Stream the raw binary database file (also available at `/v1/snapshot` in single-DB mode) | — | `application/octet-stream` stream (`<short>.db`) |
| `POST .../query` | `read-only` | Materialized MQL read query | Raw MQL (`text/plain` / `application/mql`) or JSON `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "format": "typed" \| "plain" }` | CSV (`text/csv`, default) or JSON (`Accept: application/json`) |
| `POST .../query/stream` | `read-only` | Streaming MQL read query (CSV or NDJSON) | Raw MQL (`text/plain` / `application/mql`) or JSON `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "batch_size": 256, "format": "typed" \| "plain" }` | `text/csv` stream (default) or `application/x-ndjson` stream (`Accept: application/json` / `application/x-ndjson`) |
| `POST .../execute` | `read-write` | Single auto-committed mutation / index DDL | Raw MQL (`text/plain` / `application/mql`) or JSON `{ "mql": "...", "params": {...}, "timeout_ms": 30000 }` | `{ "summary": { ... }, "elapsed_ms": 2.1 }` |
| `POST .../tx` | `read-write` | Atomic multi-statement write transaction | `{ "statements": [{ "mql": "...", "params": {...}, "mode": "execute" \| "query" }], "timeout_ms": 30000 }` | `{ "results": [...], "elapsed_ms": 5.0 }` |
| `POST .../run` | by statement | Any single statement: a query, a mutation or an `EXPLAIN` | As `.../query/stream` | A query: as `.../query/stream`. A mutation: `{ "kind": "update", "summary": { ... }, "elapsed_ms": 2.1 }`. An `EXPLAIN`: `{ "kind": "explain", "text": "...", "report": { ... } }` |
| `POST .../explain` | `read-only` | Query plan / `EXPLAIN ANALYZE` | Raw MQL (`text/plain` / `application/mql`, `?analyze=true`) or JSON `{ "mql": "...", "params": {...}, "analyze": false }` | `{ "text": "...", "report": { ... } }` |
| `POST .../flush` | `read-write` | Flush dirty pages to disk | `{}` | `{ "ok": true }` |
| `POST .../check-integrity` | `admin` | Structural DB integrity check | `{}` | `{ "ok": true, "problems": [] }` |

`export` and `snapshot` answer in pieces, without a `Content-Length`. If the server can't finish the file
(it runs out of time, for example), it breaks the connection instead of ending the answer, so a client never
takes a cut file for a whole one.

## Any statement (`POST .../run`)

For clients that send whatever a person typed, such as the web UI: the server parses the statement and
answers according to what it is. A mutation needs the `read-write` role and is refused with `403`
otherwise; queries and `EXPLAIN` need `read-only`. Errors in the statement are a plain `400`, also when
the answer would have been a stream.

In one-database mode, `GET /v1/dbs` also gives the `file` name of the database, whose `name` is `default`.

## Streaming (`POST .../query/stream`)

The response is **NDJSON** (`Content-Type: application/x-ndjson`) with rows sent in batches:

```json
{"type":"meta","columns":["?p","?name","?emb"]}
{"type":"rows","rows":[[...],[...]]}
{"type":"rows","rows":[[...]]}
{"type":"done","row_count":3,"elapsed_ms":12.4}
```

If an error or timeout happens after the `200 OK` headers were sent, the stream ends with an error frame:

```json
{"type":"error","code":"TIMEOUT","message":"Query timed out after 30000 ms"}
```

### Columnar Binary IPC (`Accept: application/vnd.tucodb.ipc`)

`POST /v1/query`, `POST /v1/query/stream` and `POST /v1/run` support TucoDB's Arrow-IPC-inspired columnar binary protocol (**TIPC**) via `Accept: application/vnd.tucodb.ipc` (with optional `batch_size` query parameter or JSON body field). Numeric, tensor, edge, and node-ID columns are 8-byte aligned for zero-copy decoding in Python, Node.js, browsers, and WebAssembly. See [Columnar IPC Protocol](ipc-protocol.md) for the full wire specification and client examples.

## How values are encoded

JSON cannot natively distinguish `i64` (precision loss above $2^{53}$ in JS), `NaN`/`Infinity`, `Decimal`, `DateTime`, `Node`/`Edge`/`Label`/`Key`, `Path`, or `Tensor` (`f32`/`f64`).

Choose with the `format` field of the request: `"typed"` (the default) or `"plain"` (easier to read with `curl`):

### `typed` (default, exact)

Plain JSON values are used where they are exact; other types are wrapped in an object with a `"$t"` tag. The encoding is implemented in `src/server/codec.rs`, and `tests/fixtures/wire_values.json` has an example of every case:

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
| `Edge(id)` | `{"$t":"edge","id":5}` *(or `{"$t":"edge","id":5,"graph":"finance"}` in multi-graph queries)* | Internal numeric edge ID; `"graph"` is omitted on single-graph queries and carries the canonical graph name on multi-graph queries |
| `Label(id)` / `Key(id)` | `{"$t":"label","v":"Person"}` / `{"$t":"key","v":"age"}` | Resolved dictionary string |
| `List(xs)` | `[...]` | Recursive wire values |
| `Dict(map)` | `{"$t":"dict","v":{...}}` | Always wrapped, so a user dict may carry a literal `"$t"` key |
| `Tensor(t)` | `{"$t":"tensor","dtype":"FLOAT32"\|"FLOAT64","dim":384,"b64":"..."}` | Little-endian raw float bytes in base64; requests may also use `{"$t":"tensor","dtype":"FLOAT32","values":[...]}` for human/curl convenience |
| `Path(p)` | `{"$t":"path","nodes":[<node>...],"steps":[{"edge_id":5,"label":"KNOWS","inverse":false}]}` *(adds `"graph":"finance"` on multi-graph queries)* | `nodes` are typed node envelopes; `steps` carry edge ID, resolved label, and direction |

### Multi-graph queries (`USE`, `GRAPH { ... }`, `CALL { ... }`)

In multi-database (`--data-dir`) mode, `/v1/query`, `/v1/query/stream`, `/v1/execute`, `/v1/run`, and `/v1/explain` (as well as `/v1/dbs/{*name}/...`, where `{*name}` acts as the default ambient graph) accept multi-graph MQL directly. The server enforces bearer-token RBAC on **every** referenced graph before opening any database (`read-only` on all read graphs, `read-write` on the single write target), acquires locks in canonical sorted order, and streams results in JSON, CSV, or TIPC with graph provenance on edges and paths. See the [Multi-graph guide](../guides/multi-graph.md).

**Request-side (`params`) decoding rule.** An object is treated as a tagged envelope **only** when its `"$t"` value is one of the recognized tags (`i64`, `f64`, `dec`, `dt`, `dict`, `node`, `edge`, `tensor`). Any other object — including one with a literal `"$t"` key such as `{"$t":"hello","x":1}` — decodes as a plain dict. A dict that itself looks exactly like an envelope (e.g. `{"$t":"i64","v":"42"}`) must be wrapped as `{"$t":"dict","v":{"$t":"i64","v":"42"}}` to disambiguate; note that values *inside* a dict envelope are still decoded recursively, so an envelope-shaped nested value is interpreted as its tagged type.

**`plain` format** is human-friendly and lossy: non-finite doubles render as Rust's `f64` strings (`"NaN"`, `"inf"`, `"-inf"`), tensors become JSON float arrays (`null` for non-finite), nodes/edges/labels/keys become strings, and paths become `{"nodes":[names],"steps":[...]}`. Official clients must always request `typed`.


## Errors

Errors have this body:

```json
{ "error": { "code": "PARSE_ERROR", "message": "Query parse error: ..." } }
```

| Status | `code` | When |
| :--- | :--- | :--- |
| 400 | `PARSE_ERROR` | The MQL doesn't parse |
| 400 | `INVALID_PARAMETER` | A `$parameter` is missing or has a wrong value |
| 400 | `SCHEMA_ERROR`, `QUERY_EXECUTION`, `INVALID_INPUT`, `INVALID_DB_NAME`, `INVALID_SNAPSHOT`, `SNAPSHOT_TOO_LARGE`, `SINGLE_DB_MODE` | Other invalid requests |
| 401 | `UNAUTHORIZED` | Missing or unknown token |
| 403 | `FORBIDDEN` | The token's role or databases don't allow this |
| 403 | `READ_ONLY` | A write to a read-only database |
| 404 | `DATABASE_NOT_FOUND`, `ENTITY_NOT_FOUND`, `TOKEN_NOT_FOUND`, `NOT_FOUND` | Something doesn't exist |
| 408 | `TIMEOUT` | The query ran longer than its timeout |
| 409 | `CONFLICT`, `NODE_HAS_EDGES`, `ALREADY_EXISTS`, `PATH_CONFLICT`, `NAMESPACE_NOT_EMPTY`, `DATABASE_BUSY` | The change conflicts with existing data or namespaces |
| 413 | `PAYLOAD_TOO_LARGE` | Request body or upload exceeds server limit |
| 423 | `DATABASE_LOCKED` | Another process holds the database |
| 499 | `CANCELLED` | The client closed the connection |
| 503 | `BUFFER_POOL_FULL`, `SHUTTING_DOWN` | Try again later |
| 500 | `INTERNAL_ERROR` | I/O errors, corruption, bugs |

## Writing a client

Every client (the official ones and any you write) should:

1. **Negotiate the protocol version.** `GET /v1/health` returns `"protocol": 1`. Clients check it on connect and fail fast with a clear error on mismatch rather than mis-decoding responses.
2. **Always request `"format": "typed"`.** `plain` is lossy and intended only for `curl`/ad-hoc inspection.
3. **Test against the fixture.** Decode every case in `tests/fixtures/wire_values.json`, as the official clients do.
4. **Never auto-retry mutations.** A network failure on `execute`/`tx` may occur *after* the server committed; blind retries duplicate writes. Reads and streams are safe to retry. Surface transport errors to the caller instead.
5. **Map error codes to the native exception hierarchy** ([errors](#errors)), e.g. `PARSE_ERROR` → `ParseError`, `INVALID_PARAMETER` → `ParameterError`, `TIMEOUT` → `QueryTimeoutError`, `CANCELLED` → `QueryCancelledError`.

**Transactions are a single request.** The embedded `WriteTransaction` allows host-language logic *between* statements (read-your-writes, conditional branches). The remote `POST /v1/tx` is a single atomic round-trip: statements are buffered and committed together, so per-statement results are only available after commit. Interactive transactions that span several requests are not supported.
