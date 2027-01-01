# Columnar IPC Protocol (`TIPC` v1)

TucoDB provides a lean, Arrow-IPC-inspired columnar binary wire protocol (**TIPC**, media type `application/vnd.tucodb.ipc`) for passing query results across:

- **HTTP** (`POST /v1/query` and `POST /v1/query/stream` via `Accept: application/vnd.tucodb.ipc`),
- **WebAssembly** (`WasmDatabase.queryIpc`, `WasmRowStream.nextBatchIpc`, and zero-copy `Transferable` Web Worker messaging via `@tucodb/wasm`),
- **Python** (`Database.query_ipc`, `RemoteDatabase.query_ipc`, `RemoteDatabase.query_ipc_stream`, exposing zero-copy `memoryview` buffers for NumPy / PyArrow), and
- **Node.js / TypeScript** (`Database.queryIpc` / `queryIpcAsync` / `queryColumnar` / `queryColumnarAsync` in `tucodb`, and `RemoteDatabase.queryIpc` / `queryIpcStream` in `@tucodb/client`).

## Design Goals

- **Zero external dependencies:** Implemented directly in the core Rust crate (`src/query/ipc.rs`) and decoded with pure stdlib Python (`struct` + `memoryview`) and pure JS/TS (`DataView` + TypedArrays) so WASM and client bundles stay tiny.
- **Zero-copy numeric & tensor buffers:** The stream header, every message frame, and every column buffer inside a `RecordBatch` start on an **8-byte aligned** offset relative to byte `0` of the stream. Decoders map `BigInt64Array` / `Float64Array` / `Float32Array` / `BigUint64Array` (JS) and `memoryview.cast(...)` (Python) directly over the received buffer without copying or per-cell object allocation.
- **Native property-graph & dynamic types:** Supports homogeneous columns (`Int64`, `Float64`, `Bool`, `Decimal`, `DateTime`, `Utf8`, `Label`, `Key`, `Edge`, `Node`, flat `FixedTensorF32` / `FixedTensorF64` matrices) as well as `Mixed` columns (heterogeneous cells, `List`, `Dict`, and `Path`) inferred per batch.
- **Streaming-first:** Results flow as a sequence of self-contained `RecordBatch` frames with an explicit `EndOfStream` summary or in-stream `Error` frame if execution fails or times out mid-stream.

---

## Binary Wire Format (v1)

All multi-byte integers and IEEE 754 floats are **little-endian**.

### 1. Stream Header (8 bytes)

| Offset | Size | Type | Value |
| :--- | :--- | :--- | :--- |
| `0` | 4 | `[u8; 4]` | ASCII magic `"TIPC"` (`0x54 0x49 0x50 0x43`) |
| `4` | 2 | `u16` | Protocol version (`1`) |
| `6` | 2 | `u16` | Stream flags bitmask (`0x0001 = STREAM_FLAG_MULTI_GRAPH`, set when 2+ graphs participated in the query so string/text renderers qualify edges as `_e0@graph`; `0` for single-graph queries) |

### 2. Message Framing

A stream consists of zero or more framed messages following the 8-byte stream header. Every message starts on an 8-byte boundary:

| Offset | Size | Type | Description |
| :--- | :--- | :--- | :--- |
| `0` | 1 | `u8` | `msg_type`: `1 = Schema`, `2 = RecordBatch`, `3 = EndOfStream`, `4 = Error` |
| `1` | 3 | `[u8; 3]` | Reserved (`0, 0, 0`) |
| `4` | 4 | `u32` | `body_len` (unpadded byte length of body) |
| `8` | `body_len` | `[u8]` | Message body |
| `8 + body_len` | `0..7` | `[u8]` | Zero padding so total frame length is a multiple of 8 |

Typical stream sequence:
1. One `Schema` frame (`msg_type = 1`).
2. Zero or more `RecordBatch` frames (`msg_type = 2`).
3. One `EndOfStream` frame (`msg_type = 3`) — or an `Error` frame (`msg_type = 4`) at any point if an error occurs after streaming begins.

### 3. Message Bodies

#### `Schema` (`msg_type = 1`)

- `num_cols: u32`
- Repeated `num_cols` times: `name_len: u32`, followed by `name_len` UTF-8 bytes.

#### `EndOfStream` (`msg_type = 3`, 16 bytes)

- `total_rows: u64`
- `elapsed_ms: f64`

#### `Error` (`msg_type = 4`)

- `code_len: u32`, `msg_len: u32`, followed by UTF-8 `code` and UTF-8 `message`.

#### `RecordBatch` (`msg_type = 2`)

- `num_rows: u32` (offset `0..4`)
- `num_cols: u32` (offset `4..8`)
- `num_cols` fixed **40-byte Column Descriptors** starting at offset `8`:

| Rel. Offset | Size | Type | Description |
| :--- | :--- | :--- | :--- |
| `0` | 1 | `u8` | `encoding` (`ColumnEncoding`, `0..=13`) |
| `1` | 1 | `u8` | `flags` (`0x01 = COL_FLAG_HAS_VALIDITY`: validity bitmap present; `0x02 = COL_FLAG_HAS_GRAPH`: `Edge` column carries graph provenance in `buf1`/`buf2`) |
| `2` | 2 | `u16` | `extra` (for `FixedTensorF32` / `FixedTensorF64`: `dim - 1`; otherwise `0`) |
| `4` | 4 | `u32` | `null_count` |
| `8` | 8 | `(u32, u32)` | `validity`: `(offset, len)` — LSB-first bitmask (`ceil(num_rows / 8)` bytes; bit `1` = valid, `0` = null) |
| `16` | 8 | `(u32, u32)` | `buf0`: `(offset, len)` |
| `24` | 8 | `(u32, u32)` | `buf1`: `(offset, len)` |
| `32` | 8 | `(u32, u32)` | `buf2`: `(offset, len)` |

All buffer offsets are relative to the start of the `RecordBatch` body and guaranteed **8-byte aligned** (padded between buffers with zero bytes).

### 4. Column Encodings

The encoder inspects each column within a `RecordBatch` and picks the tightest physical encoding:

| Tag | Name | `buf0` | `buf1` | `buf2` | Notes |
| :---: | :--- | :--- | :--- | :--- | :--- |
| `0` | `Null` | — | — | — | All rows null |
| `1` | `Bool` | LSB-first bitmask (`ceil(n/8)` B) | — | — | Bit `r` is row `r` |
| `2` | `Int64` | `i64[n]` LE | — | — | Zero-copy `BigInt64Array` / `memoryview('q')` |
| `3` | `Float64` | `f64[n]` LE | — | — | Zero-copy `Float64Array` / `memoryview('d')` |
| `4` | `Decimal` | `i64[n]` LE | — | — | Fixed-point `10^-4` units (`scale = 4`) |
| `5` | `DateTime` | `kinds: u8[n]` (`0=Date, 1=DateTime, 2=Time`) | `offsets: u32[n+1]` | UTF-8 ISO-8601 bytes | `offsets[r]..offsets[r+1]` |
| `6` | `Utf8` | `offsets: u32[n+1]` | UTF-8 bytes | — | Arrow-style string offsets |
| `7` | `Label` | `offsets: u32[n+1]` | UTF-8 bytes | — | Resolved label dictionary name |
| `8` | `Key` | `offsets: u32[n+1]` | UTF-8 bytes | — | Resolved property key name |
| `9` | `Edge` | `edge_ids: u64[n]` LE | *(optional)* graph dict when `COL_FLAG_HAS_GRAPH` (`0x02`) is set | *(optional)* `u16[n]` LE graph indices when `dict_count > 1` | Standalone embedded `Database::query_ipc` omits `buf1`/`buf2` (`flags & 0x02 == 0`). `tucodb serve` and `GraphWorkspace` always set `COL_FLAG_HAS_GRAPH` with canonical graph names in `buf1` (`count: u16` + `count` × `(len: u32, UTF-8)`) so programmatic consumers always know edge ownership; `STREAM_FLAG_MULTI_GRAPH` controls `_e0` vs `_e0@graph` text formatting |
| `10` | `Node` | `node_ids: u64[n]` LE | `offsets: u32[n+1]` | Per-valid-row `[name_kind: u8, payload...]` | `name_kind`: `0=UTF-8`, `1=u64 LE (8B)`, `2=raw hex bytes`, `3=16B UUID` |
| `11` | `FixedTensorF32` | Flat `f32[n * dim]` LE | — | — | `dim = extra + 1`; zero-copy `(n, dim)` matrix! |
| `12` | `FixedTensorF64` | Flat `f64[n * dim]` LE | — | — | `dim = extra + 1`; zero-copy `(n, dim)` matrix! |
| `13` | `Mixed` | `offsets: u32[n+1]` | Per-valid-row `[val_tag: u8, payload...]` | — | Heterogeneous columns, tensors that differ in type or dimension, `List`, `Dict`, `Path` |

#### `Mixed` Value Tags (`val_tag: u8`)

| Tag | Type | Payload |
| :---: | :--- | :--- |
| `0` | `Null` | (none) |
| `1` | `Bool` | `u8` (`0` or `1`) |
| `2` | `Int64` | `i64` LE |
| `3` | `Float64` | `f64` LE |
| `4` | `Decimal` | `i64` LE (`10^-4` units) |
| `5` | `DateTime` | `kind: u8`, `len: u32`, UTF-8 ISO-8601 |
| `6` / `7` / `8` | `String` / `Label` / `Key` | `len: u32`, UTF-8 bytes |
| `9` | `Edge` | `edge_id: u64` LE |
| `10` | `Node` | `node_id: u64` LE, `name_kind: u8`, `len: u32`, payload bytes |
| `11` | `Tensor` | `dtype: u8` (`0=F32, 1=F64`), `dim: u32`, raw LE floats |
| `12` | `List` | `count: u32`, followed by `count` nested `Mixed` values |
| `13` | `Dict` | `count: u32`, followed by `count` entries of `(key_len: u32, key UTF-8, Mixed value)` |
| `14` | `Path` | `n_nodes: u32`, `n_nodes` entries of `(id: u64, name_kind: u8, len: u32, payload)`, `n_steps: u32`, `n_steps` entries of `(edge_id: u64, inverse: u8, label_len: u32, label UTF-8)` |
| `15` | `QualifiedEdge` | `edge_id: u64` LE, `graph_len: u32` LE, UTF-8 canonical graph name *(used in `Mixed` columns when graph provenance is attached)* |
| `16` | `QualifiedPath` | `graph_len: u32` LE, UTF-8 canonical graph name, followed by the exact `Path` (`14`) payload *(used when graph provenance is attached)* |

---

## Usage Examples

### HTTP (`curl`)

```bash
curl -s -X POST http://127.0.0.1:7687/v1/query \
  -H "Content-Type: text/plain" \
  -H "Accept: application/vnd.tucodb.ipc" \
  --data 'MATCH (?n :Item) RETURN ?n.rank, ?n.vec' > result.tipc
```

Streaming batches over HTTP:

```bash
curl -s -X POST "http://127.0.0.1:7687/v1/query/stream?batch_size=1024" \
  -H "Content-Type: text/plain" \
  -H "Accept: application/vnd.tucodb.ipc" \
  --data 'MATCH (?n :Item) RETURN ?n.rank, ?n.vec' > stream.tipc
```

### Python (embedded & remote, zero-copy with NumPy / PyArrow)

```python
import tucodb

# Embedded (materialized or streaming)
with tucodb.open("graph.db") as db:
    res = db.query_columnar("MATCH (?n :Item) RETURN ?n.rank, ?n.vec")
    batch = res.batches[0]
    ranks = batch["?n.rank"].to_numpy()       # zero-copy 1D int64 ndarray (optional numpy)
    embeddings = batch["?n.vec"].to_numpy()   # zero-copy 2D (N, D) float32 ndarray
    table = res.to_pyarrow()                  # zero-copy pyarrow.Table (optional pyarrow)
    cols = res.to_columns()                   # {"n.rank": [...], "n.vec": [...]}

    for b in db.query_ipc_stream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", batch_size=1024):
        print(b.num_rows, b["?n.vec"].dim)

# Remote HTTP (transparent protocol="ipc" or explicit columnar/streaming APIs)
with tucodb.connect("http://127.0.0.1:7687", protocol="ipc") as client:
    rows = client.query("MATCH (?n :Item) RETURN ?n.rank, ?n.vec")  # transported over TIPC
    res = client.query_columnar("MATCH (?n :Item) RETURN ?n.rank, ?n.vec")
    for b in client.query_ipc_stream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", batch_size=1024):
        print(b.num_rows, b["?n.vec"].dim)
```

### Node.js / TypeScript (embedded & `@tucodb/client`)

```ts
import { open } from "tucodb";
import { connect } from "@tucodb/client";

// Embedded Node.js (materialized or streaming)
const db = open("graph.db");
const res = await db.queryColumnarAsync("MATCH (?n :Item) RETURN ?n.rank, ?n.vec");
const batch = res.batches[0];
const ranks: BigInt64Array = batch.column("?n.rank").asInt64()!;
const flatEmbeddings: Float32Array = batch.column("?n.vec").asFloat32()!;
for await (const b of db.queryIpcStream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", undefined, { batchSize: 1024 })) {
  console.log(b.numRows, b.toColumns());
}

// Remote @tucodb/client (Node.js or Browser) — transparent protocol: "ipc" or explicit streaming
const remote = connect("http://127.0.0.1:7687", { protocol: "ipc" });
const qr = await remote.query("MATCH (?n :Item) RETURN ?n.rank, ?n.vec"); // transported over TIPC
for await (const b of remote.queryIpcStream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", undefined, { batchSize: 1024 })) {
  console.log(b.numRows, b.column("?n.vec").asFloat32());
}
```

### Browser / WebAssembly (`@tucodb/wasm`)

```ts
import { open } from "@tucodb/wasm";

const db = await open("graph.db");
// Encoded inside the Worker and transferred zero-copy to the main thread:
const res = await db.queryColumnar("MATCH (?n :Item) RETURN ?n.rank, ?n.vec");
const emb = res.batches[0].column("?n.vec");
const matrix: Float32Array = emb.asFloat32()!; // zero-copy view over transferred ArrayBuffer

// Or stream batches lazily with zero-copy Transferable transfers:
for await (const batch of db.queryIpcStream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", undefined, { batchSize: 1024 })) {
  console.log(batch.numRows, batch.toColumns());
}
```
