# HTTP API Reference

The `/v1` JSON API of `tucodb-server`. To run the server, see the [server guide](../guides/server.md).

- Requests and responses are JSON (`Content-Type: application/json`), except imports, snapshots
  and streams.
- With authentication on, send `Authorization: Bearer <token>`. Each endpoint needs the role
  shown in its **Scope** column; `admin` can do everything. See
  [tokens](../guides/server.md#authentication-and-tokens).
- In `--data-dir` mode, use `/v1/dbs/{name}/...`. In single-database mode, `/v1/query`,
  `/v1/execute` and the rest act on that database (its name is `default`).
- `GET /v1/health` returns `"protocol": 1`. A client should check it and stop if it doesn't know
  that version.

## Endpoints

### Server and admin

| Method & Path | Scope | Purpose | Response Body |
| :--- | :--- | :--- | :--- |
| `GET /v1/health` | public | Liveness & server metadata | `{ "status": "ok", "version": "0.1.0", "protocol": 1, "mode": "single" \| "multi", "read_only": false, "auth_enabled": true }` |
| `GET /v1/dbs` | auth | List accessible graphs & basic stats | `{ "databases": [{ "name": "family", "loaded": true, "read_only": false }] }` |
| `POST /v1/dbs` | `admin` | Create an empty graph (`{ "name": "social" }`) | `{ "name": "social", "created": true }` |
| `DELETE /v1/dbs/{name}` | `admin` | Close, unlock, and delete a graph | `{ "name": "social", "deleted": true }` |
| `POST /v1/dbs/{name}/import` | `admin` | Bulk-import a `.qm` stream/body into a new graph | `{ "name": "...", "summary": { ... } }` |
| `GET /v1/dbs/{name}/snapshot` | `admin` | Flush + hold read permit briefly to stream a consistent graph snapshot (`graph.db`, tensors included) | `application/x-tar` stream |
| `POST /v1/dbs/{name}/snapshot` | `admin` | Restore/upload a graph snapshot into a new graph | `{ "name": "...", "restored": true }` |
| `GET /v1/tokens` | `admin` | List token metadata (ID, label, role, graphs, created_at — never secrets) | `{ "tokens": [...] }` |
| `POST /v1/tokens` | `admin` | Mint a scoped API token (`{ "label": "...", "role": "read-only", "graphs": ["family"] }`) | `{ "id": "tok_...", "token": "tdb_...", ... }` (the token is shown only once) |
| `DELETE /v1/tokens/{id}` | `admin` | Revoke a token immediately | `{ "id": "...", "revoked": true }` |

### Each database (`/v1/dbs/{name}/...`, or `/v1/...` in single-database mode)

| Method & Path | Scope | Purpose | Request Body | Response Body |
| :--- | :--- | :--- | :--- | :--- |
| `GET .../stats` | `read-only` | `DatabaseStats` snapshot | — | `{ "node_count": ..., "edge_count": ..., "page_count": ..., ... }` |
| `GET .../schema` | `read-only` | Labels, property keys, Text/BM25 secondary indexes, tensor dtypes/dims | — | `{ "labels": [...], "keys": [...], "indexes": [...], "tensors": [...] }` |
| `POST .../query` | `read-only` | Materialized MQL read query | `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "format": "typed" \| "plain" }` | `{ "columns": ["?a", ...], "rows": [[...], ...], "elapsed_ms": 4.2 }` |
| `POST .../query/stream` | `read-only` | Streaming MQL read query (NDJSON) | `{ "mql": "...", "params": {...}, "timeout_ms": 30000, "batch_size": 256, "format": "typed" \| "plain" }` | `application/x-ndjson` stream (see [Streaming](#streaming-post-querystream)) |
| `POST .../execute` | `read-write` | Single auto-committed mutation / index DDL | `{ "mql": "...", "params": {...}, "timeout_ms": 30000 }` | `{ "summary": { ... }, "elapsed_ms": 2.1 }` |
| `POST .../tx` | `read-write` | Atomic multi-statement write transaction | `{ "statements": [{ "mql": "...", "params": {...}, "mode": "execute" \| "query" }], "timeout_ms": 30000 }` | `{ "results": [...], "elapsed_ms": 5.0 }` |
| `POST .../explain` | `read-only` | Query plan / `EXPLAIN ANALYZE` | `{ "mql": "...", "params": {...}, "analyze": false }` | `{ "text": "...", "report": { ... } }` |
| `POST .../flush` | `read-write` | Flush dirty pages to disk | `{}` | `{ "ok": true }` |
| `POST .../check-integrity` | `admin` | Structural DB integrity check | `{}` | `{ "ok": true, "problems": [] }` |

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

## How values are encoded

JSON cannot natively distinguish `i64` (precision loss above $2^{53}$ in JS), `NaN`/`Infinity`, `Decimal`, `DateTime`, `Node`/`Edge`/`Label`/`Key`, `Path`, or `Tensor` (`f32`/`f64`).

Choose with the `format` field of the request: `"typed"` (the default) or `"plain"` (easier to read with `curl`):

### `typed` (default, exact)

Plain JSON values are used where they are exact; other types are wrapped in an object with a `"$t"` tag. The encoding is implemented in `server/src/codec.rs`, and `server/tests/fixtures/wire_values.json` has an example of every case:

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
| 409 | `CONFLICT`, `NODE_HAS_EDGES`, `ALREADY_EXISTS`, `DATABASE_BUSY` | The change conflicts with existing data |
| 423 | `DATABASE_LOCKED` | Another process holds the database |
| 499 | `CANCELLED` | The client closed the connection |
| 503 | `BUFFER_POOL_FULL`, `SHUTTING_DOWN` | Try again later |
| 500 | `INTERNAL_ERROR` | I/O errors, corruption, bugs |

## Writing a client

Every client (the official ones and any you write) should:

1. **Negotiate the protocol version.** `GET /v1/health` returns `"protocol": 1`. Clients check it on connect and fail fast with a clear error on mismatch rather than mis-decoding responses.
2. **Always request `"format": "typed"`.** `plain` is lossy and intended only for `curl`/ad-hoc inspection.
3. **Test against the fixture.** Decode every case in `server/tests/fixtures/wire_values.json`, as the official clients do.
4. **Never auto-retry mutations.** A network failure on `execute`/`tx` may occur *after* the server committed; blind retries duplicate writes. Reads and streams are safe to retry. Surface transport errors to the caller instead.
5. **Map error codes to the native exception hierarchy** ([errors](#errors)), e.g. `PARSE_ERROR` → `ParseError`, `INVALID_PARAMETER` → `ParameterError`, `TIMEOUT` → `QueryTimeoutError`, `CANCELLED` → `QueryCancelledError`.

**Transactions are a single request.** The embedded `WriteTransaction` allows host-language logic *between* statements (read-your-writes, conditional branches). The remote `POST /v1/tx` is a single atomic round-trip: statements are buffered and committed together, so per-statement results are only available after commit. Interactive transactions that span several requests are not supported.
