# Columnar IPC Subsystem Architecture (`TIPC` v1)

This document is the internal architecture reference for TucoDB's Arrow-IPC-inspired columnar binary protocol (**TIPC**, media type `application/vnd.tucodb.ipc`). For the public wire specification and client usage examples, see [`docs/reference/ipc-protocol.md`](../reference/ipc-protocol.md).

---

## 1. Subsystem Map

| Component | Source Files | Targeted Tests |
| :--- | :--- | :--- |
| **Core Encoder / Decoder** | `src/query/ipc.rs`, `src/query/mod.rs` | `cargo test -q --lib query::ipc` |
| **Embedded Engine Entrypoints** | `src/db.rs` (`query_ipc*`), `src/lib.rs` | `cargo test -q --lib query::ipc` |
| **HTTP Content Negotiation & Streaming** | `src/server/routes.rs`, `src/server/stream.rs` | `cargo test -q --test http_api_test test_query_and_stream_ipc_protocol` |
| **TypeScript Remote Client (`@tucodb/client`)** | `bindings/client-ts/src/ipc.ts`, `bindings/client-ts/src/client.ts` | `npm --prefix bindings/client-ts run typecheck && node --test bindings/node/tests/ipc.test.mjs` |
| **Python Embedded FFI & Remote Client** | `bindings/python/src/lib.rs`, `bindings/python/python/tucodb/ipc.py`, `bindings/python/python/tucodb/client.py` | `pytest bindings/python/tests/test_ipc.py` |
| **Node.js Native Addon & Decoder** | `bindings/node/src/lib.rs`, `bindings/node/ipc.cjs`, `bindings/node/index.cjs` | `node --test bindings/node/tests/ipc.test.mjs` |
| **WebAssembly FFI & Worker Transfer** | `bindings/wasm/src/lib.rs`, `bindings/wasm/js/ipc.ts`, `bindings/wasm/js/protocol.ts`, `bindings/wasm/js/worker_host.ts`, `bindings/wasm/js/client.ts` | `cargo check -p tucodb_wasm` |

---

## 2. Why a Custom Columnar Format (Instead of `arrow-ipc`)

TucoDB's core crate has a strict **minimal-dependency & tiny-WASM** design goal, and its property-graph value model (`src/catalog/value.rs`) differs from relational SQL tables in two key ways:

1. **Dynamic per-cell typing:** In MQL, a single projected column (e.g., `?n.prop`) can contain heterogeneous types across rows (`Int`, `String`, `List`, `Dict`, `Path`, `Tensor` of varying dimensions, or `Null`). Representing this in Arrow requires nested dense unions + Flatbuffers schema renegotiation.
2. **Graph & ML first-class types:** `Node` (u64 ID + polymorphic name: UTF-8 / u64 / raw hex / UUID), `Edge` (u64 ID), `Path` (nodes + directed labeled steps), `Decimal` (`i64` fixed-point `10^-4`), and fixed-dimension `Tensor` (`f32`/`f64`) are native engine values.
3. **Zero external dependencies:** `src/query/ipc.rs` adds **0 crates** to `Cargo.toml`, compiles under `--no-default-features` for `wasm32-unknown-unknown`, and is decoded in ~400 lines of dependency-free TypeScript (`DataView` + TypedArrays) and stdlib Python (`struct` + `memoryview`).

---

## 3. End-to-End Dataflow

```mermaid
flowchart TD
    Exec["RowStream + ValueResolver (src/query/executor/)"]
    Exec --> BatchBuf["Row Batch Accumulator (batch_size rows)"]
    BatchBuf --> Infer["Pass 1: Per-Column Encoding Inference"]
    Infer --> Encode["Pass 2: 8-Byte Aligned Columnar Encoder (IpcStreamWriter)"]

    Encode --> EmbeddedPy["Python: PyBytes (GIL released)"]
    Encode --> EmbeddedNode["Node.js: N-API Buffer (libuv worker)"]
    Encode --> EmbeddedWasm["WASM: Uint8Array -> Transferable postMessage"]
    Encode --> HttpUnary["HTTP /v1/query (Vec&lt;u8&gt; response)"]
    Encode --> HttpStream["HTTP /v1/query/stream (mpsc channel per frame)"]

    EmbeddedPy --> PyDec["ipc.py: memoryview.cast (zero-copy NumPy/Arrow)"]
    HttpUnary --> PyDec
    HttpStream --> PyDec

    EmbeddedNode --> JsDec["ipc.ts / ipc.cjs: TypedArray views (zero-copy)"]
    EmbeddedWasm --> JsDec
    HttpUnary --> JsDec
    HttpStream --> JsDec
```

### Core Encoding Pipeline (`src/query/ipc.rs`)

`Database::query_ipc_to_writer<W: Write>` (and every HTTP / Python / Node / WASM streaming path) drives an engine `RowStream` through two zero-steady-state-allocation building blocks:

1. **Column-major `IpcBatchBuffer`:** Allocates one `Vec<ResolvedValue>` per projected column once and reuses its capacity across batches via `clear()`. Each incoming `Row` is resolved directly into `columns[c]` via `IpcBatchBuffer::push_row` — eliminating per-row `Vec<ResolvedValue>` heap allocations and giving Pass 1 & Pass 2 contiguous `&[ResolvedValue]` column slices in L1 cache (with automatic rollback of partial columns if a mid-row resolution fails).
2. **Single-arena `IpcStreamWriter<W>`:** Holds a reusable `body_buf: Vec<u8>` arena across frames. Inside `encode_record_batch_body_columns`, every column's validity bitmap and fixed/variable buffers (`buf0`, `buf1`, `buf2`) are written **directly into `body_buf`** in a single pass per column (fixed-width headers/offsets are reserved in-place and patched as variable payloads stream directly after them) — eliminating all temporary per-column `Vec<u8>` allocations and second `memcpy`s.
3. **Lifecycle:** Emits the 8-byte `"TIPC"` header + `Schema` frame, flushes `RecordBatch` frames whenever `batch.num_rows() >= batch_size` (clamped to `[1, 65_536]`, default `4096`), drops `RowStream` (releasing `OwnedReadPermit` on the database's `RwGate`), and writes `EndOfStream(total_rows, elapsed_ms)`.

---

## 4. Per-Batch Column Encoding Inference

Because MQL has no mandatory static column schema, `encode_record_batch_body` runs a fast **two-pass** encoding per column inside each `RecordBatch`:

### Pass 1: Type Lattice (`infer_column_encoding`)

Scans the column slice for the current batch and computes `(ColumnEncoding, extra: u16, null_count: u32)`:

- Starts with `None`. `ResolvedValue::Null` increments `null_count` without constraining the encoding.
- If all rows in the batch are `Null` -> `ColumnEncoding::Null` (0 bytes of data buffers).
- Homogeneous scalar / graph types stay in their tightest fixed-width or offset-indexed encoding (`Bool`, `Int64`, `Float64`, `Decimal`, `DateTime`, `Utf8`, `Label`, `Key`, `Edge`, `Node`).
- **Tensor promotion lattice:**
  - All non-null cells are `Tensor::F32` with identical `dim` in `1..=65_536` -> `FixedTensorF32` with `extra = (dim - 1) as u16` (stored as a single flat `f32[num_rows * dim]` matrix!).
  - All non-null cells are `Tensor::F64` with identical `dim` in `1..=65_536` -> `FixedTensorF64` with `extra = (dim - 1) as u16`.
  - Mixed `F32`/`F64`, varying dimensions, `dim == 0`, or `dim > 65_536` -> widens to `Mixed`, which stores each tensor with its own type and dimension.
  - Tensor mixed with any non-tensor type -> widens to `Mixed`.
- **Composite or heterogeneous columns:** Any `List`, `Dict`, `Path`, or two incompatible scalar encodings widen immediately to `Mixed`, then finish counting remaining `Null`s so `null_count` is exact.

Notice that encoding is inferred **per `RecordBatch`**, not globally across the stream: if batch 1 happens to be all-null (`Null`) and batch 2 has integers (`Int64`), or batch 1 is `Int64` and batch 2 has a mixed string (`Mixed`), every batch is self-describing via its 40-byte column descriptors.

### Pass 2: Aligned Buffer Emission

Inside `encode_record_batch_body`:

1. Reserves `[0..8]` for `(num_rows: u32, num_cols: u32)` and `[8..8 + 40 * num_cols]` for the column descriptor table.
2. For each column:
   - Pads the body vector to an **8-byte boundary** (`pad_to_8`) before appending each non-empty buffer (`validity`, `buf0`, `buf1`, `buf2`) and records its `(offset: u32, len: u32)` relative to byte 0 of the `RecordBatch` body.
   - If `null_count == 0`, omits the validity bitmap entirely (`flags = 0`, `validity = (0, 0)`).
   - If `null_count > 0` (and encoding is not `Null`), emits an LSB-first bitmask of `ceil(num_rows / 8)` bytes (`flags = COL_FLAG_HAS_VALIDITY (0x01)`).
   - For fixed-width buffers (`Int64`, `Float64`, `Decimal`, `Edge`, `Node` IDs, `FixedTensorF32/F64`), null slots are zero-filled so the array always has length `num_rows` (or `num_rows * dim`) and can be indexed directly by row index `r` without compacting.
   - For offset-indexed buffers (`Utf8`, `Label`, `Key`, `DateTime`, `Node` names, `Mixed`), `offsets` has length `num_rows + 1` (`u32` LE), and null rows emit a zero-length span (`offsets[r + 1] == offsets[r]`).
3. Writes each 40-byte descriptor back into `[8 + c * 40 .. 8 + (c + 1) * 40]`.

---

## 5. Alignment & Zero-Copy Invariants

Every offset in a TIPC stream obeys a strict **8-byte alignment invariant**:

```text
Offset 0                  Offset 8                 Offset 8 + 8 (16)        Next 8B boundary
+-------------------------+------------------------+------------------------+-------------------+
| Stream Header (8 B)     | Frame Header (8 B)     | Body (body_len B)      | Zero Pad (0..7 B) |
+-------------------------+------------------------+------------------------+-------------------+
```

Because:
- `STREAM_HEADER_SIZE == 8`,
- `MESSAGE_HEADER_SIZE == 8`,
- every message frame is zero-padded to `align8(body_len)`,
- `RecordBatch` header (8 B) + `num_cols * 40 B` descriptors is always a multiple of 8, and
- every column buffer inside `RecordBatch` is padded to an 8-byte offset relative to the start of the `RecordBatch` body,

**every numeric, tensor, offset, and ID buffer is guaranteed to lie at an 8-byte aligned offset from byte 0 of the stream.**

How each runtime exploits this:

| Runtime | Transport Path | Zero-Copy Mechanism | Alignment Guard |
| :--- | :--- | :--- | :--- |
| **JS / TS (`decodeIpcStream`)** | Unary HTTP `resp.arrayBuffer()`, Node `Buffer`, WASM `Uint8Array` | `new BigInt64Array(buf, byteOffset, n)`, `new Float64Array(...)`, `new Float32Array(...)`, `new BigUint64Array(...)` directly over the incoming `ArrayBuffer` | `bytes.byteOffset % 8 === 0` checked once up front; slices only if caller passed an unaligned subarray |
| **JS / TS (`IpcStreamDecoder`)** | Chunked HTTP `ReadableStream` | Each completed `RecordBatch` body is sliced into its own freshly allocated (naturally 8-byte aligned) `Uint8Array`, allowing transport chunks to be GC'd immediately while keeping all column views inside the batch zero-copy | Guaranteed `byteOffset === 0` per batch |
| **WebAssembly Worker (`@tucodb/wasm`)** | Worker -> Main thread RPC | `WasmDatabase.queryIpc` returns an exclusively owned `Uint8Array`; `collectTransferables` in `bindings/wasm/js/protocol.ts` moves its `ArrayBuffer` via `postMessage(msg, [buf])` with **zero copy and zero structured cloning** | `byteOffset === 0` on transferred buffer |
| **Python (`decode_ipc_stream`)** | Embedded `db.query_ipc` (`PyBytes`) & HTTP `resp.read()` | `memoryview(data)` slices + `mv.cast('q' | 'd' | 'f' | 'Q' | 'I')` on little-endian hosts (zero-copy into `numpy.asarray(...)` / `pyarrow`) | `struct`/`array` byte-swap fallback on big-endian |
| **Python (`IpcStreamDecoder`)** | Chunked `http.client` reads | Copies each completed `RecordBatch` body into immutable `bytes`, immediately releasing the `memoryview` lock on the internal `bytearray` (`body_view.release()`) before trimming `del self._buf[:pos]` | Prevents `BufferError: Existing exports of data` |

---

## 6. HTTP Server Streaming & Concurrency Safety

Files: [`src/server/routes.rs`](../../src/server/routes.rs), [`src/server/stream.rs`](../../src/server/stream.rs).

### Content Negotiation (`negotiate_query_format`)

`/v1/query` and `/v1/query/stream` inspect the `Accept` header with full HTTP `q=` quality weight parsing:

- Default (absent `Accept` or `*/*`): `text/csv; charset=utf-8` (unchanged backwards compatibility).
- `Accept: application/vnd.tucodb.ipc` (with higher quality than `text/csv` and `>= application/json`): `application/vnd.tucodb.ipc`.
- `Accept: application/json` or `application/x-ndjson`: JSON / NDJSON.

### Streaming Invariants (`spawn_ipc_query_stream`)

1. **Single owning blocking thread (`RwGate` invariant):** `RowStream` holds an `OwnedReadPermit` tied to its owning `ThreadId`. `spawn_ipc_query_stream` opens, drains, and drops `RowStream` entirely inside one `tokio::task::spawn_blocking` task, releasing `OwnedReadPermit` *before* emitting `EndOfStream` (or immediately on error/timeout/disconnect).
2. **Bounded backpressure & cooperative cancellation:** Encoded frames are drained from `IpcStreamWriter<Vec<u8>>` via `std::mem::take(ipc.get_mut())` and sent over a bounded `mpsc::channel(8)` using `tokio::select!` against `worker_notify.notified()`. If the HTTP client disconnects (`CancelOnDropStream::drop`) or the timeout fires, the blocking worker unblocks immediately instead of stalling with an open read permit.
3. **In-stream `Error` frames:** Because HTTP `200 OK` headers are committed once `/v1/query/stream` starts streaming, any parse error, execution error, or query timeout is encoded via `IpcStreamWriter::write_error(code, message)`. `IpcStreamWriter::write_error` automatically prepends the 8-byte `"TIPC"` stream header if no frame was written yet, guaranteeing clients always parse a well-formed TIPC stream and map `code` to their native error hierarchy (`ParseError`, `TimeoutError`, `QueryError`, etc.).

---

## 7. Language Value Mapping Consistency

Each binding decodes TIPC columns into the **exact same host-language types** as its existing row-oriented `query()` API:

| TIPC Encoding | Rust (`DecodedBatch`) | Python (`ipc.py`) | Node / `@tucodb/client` | WASM (`@tucodb/wasm`) |
| :--- | :--- | :--- | :--- | :--- |
| `Int64` | `ResolvedValue::Int(i64)` | `int` (view: `'q'`) | `number` if safe int else `bigint` (view: `BigInt64Array`) | `number` if safe int else `bigint` (view: `BigInt64Array`) |
| `Decimal` | `Decimal` (`10^-4` units) | `decimal.Decimal` (view: `'q'`) | Plain decimal `string` (view: `BigInt64Array`) | Plain decimal `string` (view: `BigInt64Array`) |
| `DateTime` | `DateTime` | `date` / `datetime` / `time` (or ISO `str`) | `Date` for datetime; ISO `string` for date/time | `Date` for datetime; ISO `string` for date/time |
| `Node` | `ResolvedNode { id, name }` | `str` / `_n{u64}` / `bytes` / `uuid.UUID` (IDs view: `'Q'`) | `string` / `Uint8Array` or `Buffer` (IDs view: `BigUint64Array`) | `GraphNode(id, name)` (IDs view: `BigUint64Array`) |
| `Edge` | `ResolvedValue::Edge(u64)` | `f"_e{id}"` (IDs view: `'Q'`) | `` `_e${id}` `` (IDs view: `BigUint64Array`) | `GraphEdge(id)` (IDs view: `BigUint64Array`) |
| `FixedTensorF32/F64` | `Tensor::F32/F64` | `tucodb.Tensor` (flat view: `'f'` / `'d'`) | `Tensor` (flat view: `Float32Array` / `Float64Array`) | `Tensor` (flat view: `Float32Array` / `Float64Array`) |
| `Path` (in `Mixed`) | `ResolvedPath` | Formatted path `str` | Formatted path `string` | `GraphPath(nodes, steps)` |

---

## 8. Evolution & Invariants Checklist (For Future Changes)

When modifying TIPC or adding a new `Value` variant to TucoDB:

1. **Never break existing tags in v1:** Existing `IpcMessageType` (`1..=4`), `ColumnEncoding` (`0..=13`), and `Mixed` value tags (`0..=14`) are wire-stable for `IPC_VERSION = 1` from the first release on. Until then (alpha) they can change, with every client and the golden fixture updated together.
2. **Adding a new type:** Either allocate a new `Mixed` tag / `ColumnEncoding` tag and bump `IPC_VERSION` (if non-backwards-compatible) or negotiate via stream header `flags: u16`.
3. **Preserve 8-byte alignment:** Any new frame type or `RecordBatch` buffer must keep `STREAM_HEADER_SIZE`, `MESSAGE_HEADER_SIZE`, descriptor stride (`40`), and per-buffer offsets multiples of 8.
4. **Update all four decoders in lockstep:**
   - Rust reference decoder: `src/query/ipc.rs`
   - TypeScript remote client: `bindings/client-ts/src/ipc.ts`
   - Node.js embedded decoder: `bindings/node/ipc.cjs`
   - WebAssembly decoder: `bindings/wasm/js/ipc.ts`
   - Python decoder: `bindings/python/python/tucodb/ipc.py`
5. **Run cross-language round-trip verification:**
   - `cargo test -q --lib query::ipc`
   - `cargo test -q --test http_api_test test_query_and_stream_ipc_protocol`
   - `node --test bindings/node/tests/ipc.test.mjs`
   - `pytest bindings/python/tests/test_ipc.py`
