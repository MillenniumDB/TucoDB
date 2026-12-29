# `@tucodb/wasm` — TucoDB for Browsers & WebAssembly

Browser-safe WebAssembly bindings for **TucoDB**, an embedded property graph database engine with MQL queries, ACID rollback-journaled transactions, full-text & BM25 search, and dense vector / hybrid search.

## Install

```bash
npm install @tucodb/wasm
```

## Architecture (Main-Thread Safe by Default)

- **Main-thread client (`@tucodb/wasm`)**: 100% `async` (`Promise` / `AsyncIterable`). Automatically spawns a Dedicated Web Worker so queries, indexing, and I/O never freeze UI rendering or input.
- **Persistent OPFS storage**: Uses a synchronous OPFS `FileSystemSyncAccessHandle` pool inside the Dedicated Worker (no `COOP`/`COEP` headers required, no Asyncify overhead) plus browser **Web Locks API** (`navigator.locks`) for multi-tab shared/exclusive locking. Safari does not allow OPFS in Private Browsing: opening OPFS storage there fails with `ERR_TUCODB_IO` ("OPFS is not available in this browser context"), so use in-memory storage instead.
- **In-memory storage & snapshots**: Works everywhere (including Private Browsing and edge runtimes) with zero-copy `exportBundle()` / `openFromBundle()` / `openFromBytes()` for `graph.db` (tensors included). `db.exportFile()` gives the same file as a `Blob`, copied in pieces, for databases of any size and storage. `db.exportQm()` gives the graph as `.qm` text, without its secondary indexes.
- **Cooperative cancellation**: Supports `AbortSignal`, `CancelToken`, and `timeoutMs`. Automatically upgrades to mid-query `SharedArrayBuffer` cancellation (`Atomics.store` / `Atomics.load`) when the page is cross-origin isolated, and falls back cleanly to batched stream cancellation (plus optional `terminateOnTimeout`) otherwise.
- **Direct Worker entrypoint (`@tucodb/wasm/worker`)**: Exposes synchronous `WasmDatabase`, `WasmMemFs`, `WasmOpfsPool`, and `attachWorkerHost` for custom Workers, Service Workers, Deno, Bun, Cloudflare Workers, or Node.js.

## Quick Start (Browser Main Thread)

```ts
import { openOrCreate, Tensor } from "@tucodb/wasm";

// Runs in a Dedicated Web Worker; persists in OPFS automatically when available.
await using db = await openOrCreate("/graphs/demo");

await db.execute(`
  INSERT
    (a :Doc {title: "graph database engine", emb: $v1}),
    (b :Doc {title: "browser webassembly storage", emb: $v2}),
    (a)-[:CITES]->(b)
`, {
  v1: new Tensor([1, 0, 0]),
  v2: new Tensor([0, 1, 0]),
});

const result = await db.query(
  "MATCH (?a :Doc)-[:CITES]->(?b :Doc) RETURN ?a.title, ?b.title"
);
console.log(result.toObjects());

// Batched async streaming (`for await..of`)
const stream = await db.queryStream("MATCH (?d :Doc) RETURN ?d.title", undefined, {
  batchSize: 256,
  timeoutMs: 5000,
});
for await (const row of stream) {
  console.log(row.get("?d.title"));
}

// Explicit ACID transaction (auto-commits on return, auto-rolls back on throw)
await db.transaction(async (tx) => {
  await tx.execute('INSERT (c :Doc {title: "transactional"})');
  const count = await tx.query("MATCH (?d :Doc) RETURN count(?d)");
  console.log("In-tx count:", count.at(0).at(0));
});
```

## Running any statement

`run()` accepts any MQL text and tells you what it was. Use it when you do not write the statement yourself, such as in a query editor:

```ts
const result = await db.run(text);

switch (result.kind) {
  case "rows":
    for await (const row of result) console.log(row.toObject());
    break;
  case "update":
    console.log(result.summary.nodesCreated); // already committed
    break;
  case "explain":
    console.log(result.report.text);
    break;
}
```

Rows are loaded as you read them: one by one as above, all with `await result.collect()`, or some with `await result.nextBatch(1000)`. Writes to the database fail while a result is open. It closes at the end, or when you leave the `for await`; call `await result.close()` if you stop earlier with `nextBatch()`.

## Tensors

```ts
import { Tensor } from "@tucodb/wasm";

new Tensor([1, 0]);                   // FLOAT32, like tensor([1.0, 0.0]) in MQL
new Tensor([1, 0], "FLOAT64");        // the names of MQL: FLOAT32, F32, FLOAT64, F64, DOUBLE
new Tensor(new Float64Array([1, 0])); // keeps the datatype of the array

t.dtype; t.dim;                       // "FLOAT32", 2
t.toTypedArray(); t.toArray();        // Float32Array / Float64Array, or number[]
```

It is the same class as in the Node.js package, and queries return it. A `Float32Array` or `Float64Array` can also be a query parameter as it is. A plain array is a list value, not a tensor, so distances to it are `NULL`: wrap it in `new Tensor(...)`.

Results cross the Worker boundary as [TIPC](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/ipc-protocol.md), the binary format the HTTP server uses too, whichever method you call.

`toRawRows()` and `nextRawBatch()` of `@tucodb/wasm/worker` return tensors as typed arrays, which can be transferred between threads without a copy. Nodes, edges and paths are `Map`s there, in an internal format.

## Nodes, edges and paths

Queries return them as `GraphNode`, `GraphEdge` and `GraphPath`:

```ts
import { GraphEdge, GraphNode, GraphPath } from "@tucodb/wasm";

node.id; node.name;     // 5, "alice"
edge.id;                // 12
path.nodes; path.steps; // steps[i] joins nodes[i] and nodes[i + 1]

const { edge, label, from, to } = path.steps[0];

String(node); String(edge); String(path); // "alice", "_e12", "(alice)-[:KNOWS]->(bob)"
```

An edge is only its id: return its endpoints too if you need them, as in `MATCH (?a)-[?e]->(?b) RETURN ?a, ?e, ?b`. Labels and properties are not loaded either. A node or edge can be a parameter, so ask for them when you need them:

```ts
await db.query("RETURN LABELS($n) AS ?labels, PROPERTIES($n) AS ?props", { n: node });
```

Ids are only valid in the database they came from.

## Custom Bundler / CDN Configuration (Vite, Webpack 5, Next.js)

```ts
import { createClient } from "@tucodb/wasm";

const client = await createClient({
  // Optional overrides when hosting assets on a CDN or custom bundler path:
  workerUrl: new URL("./worker.js", import.meta.url),
  wasmUrl: new URL("./tucodb_wasm_bg.wasm", import.meta.url),
  opfsPoolDir: "my-app-tucodb",
  opfsPoolCapacity: 16,
});

const db = await client.openOrCreate("/my-graph", { storage: "opfs" });
// ...
await db.close();
await client.close();
```

## Columnar Binary IPC (`TIPC`) & Zero-Copy Worker Transfer

`db.queryColumnar`, `db.queryIpc`, and `db.queryIpcStream` encode results inside the Dedicated Web
Worker into 8-byte-aligned TIPC buffers and move the underlying `ArrayBuffer` **zero-copy** across
`postMessage` (no structured-clone overhead per row/cell):

```ts
import { open } from "@tucodb/wasm";

const db = await open("my_graph.db");
const res = await db.queryColumnar("MATCH (?n :Item) RETURN ?n.rank, ?n.vec");
const emb = res.batches[0].column("?n.vec");
const matrix: Float32Array = emb.asFloat32()!; // zero-copy view over transferred ArrayBuffer

for await (const batch of db.queryIpcStream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", undefined, { batchSize: 1024 })) {
  console.log(batch.numRows, batch.toColumns());
}
```

## Building from Source

Prerequisites:
- Rust target: `rustup target add wasm32-unknown-unknown`
- `wasm-bindgen-cli` matching the workspace `wasm-bindgen` version
- Node.js >= 20 (`npm install` inside `bindings/wasm`)
- Optional: `wasm-opt` (from `binaryen`) to optimize release binaries further

```bash
cd bindings/wasm
npm install
npm run build:release
npm run typecheck
npm test
# Real-browser Playwright E2E tests (OPFS, Web Locks, mid-flight SAB cancel)
npx playwright install chromium firefox webkit
npm run test:browser
npm run test:browser:firefox
npm run test:browser:webkit
```

## Documentation

- [MQL reference](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/mql.md)
- [Search: text, BM25, vector and hybrid](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/search.md)
- [Importing data](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/importing-data.md) (`importQm` takes the same `.qm` format, as text or as a `File`/`Blob`, also compressed)
- [All documentation](https://github.com/MillenniumDB/TucoDB/blob/master/docs/README.md)

## License

MIT. See [LICENSE](https://github.com/MillenniumDB/TucoDB/blob/master/LICENSE).
