# TucoDB for Node.js & TypeScript

[TucoDB](https://github.com/MillenniumDB/TucoDB) is an embedded property graph database with
the **MQL** query language, ACID transactions, and full-text, BM25 and vector search. This
package runs it inside your Node.js process as a native addon, with TypeScript types included.

To talk to a TucoDB **server** instead, use [`@tucodb/client`](https://github.com/MillenniumDB/TucoDB/blob/master/bindings/client-ts/README.md). To
run in a **browser**, use [`@tucodb/wasm`](https://github.com/MillenniumDB/TucoDB/blob/master/bindings/wasm/README.md).

## Install

Requires Node.js **18 or newer**.

```bash
npm install tucodb
```

## Example

```js
import { openOrCreate, Tensor } from "tucodb";

const db = openOrCreate("my_graph.db");
try {
  // Each execute() is its own transaction. Pass values as $parameters.
  db.execute("INSERT (Ada :Person {name: $name, emb: $emb})", {
    name: "Ada Lovelace",
    emb: new Tensor([1, 0, 0, 0]),
  });

  // Several statements in one transaction: commits when the callback returns,
  // rolls back if it throws.
  db.transaction((tx) => {
    tx.execute('INSERT (Alan :Person {name: "Alan Turing"}), (Ada)-[:Inspired]->(Alan)');
  });

  for (const row of db.query("MATCH (?p :Person) RETURN ?p, ?p.name AS ?name")) {
    console.log(row.get("name"));
  }

  console.log(db.explain("MATCH (?p :Person) RETURN ?p.name", undefined, { analyze: true }).text);
} finally {
  db.close();
}
```

`open(path, { readOnly, bufferPoolMb })` opens an existing database, `create(path)` makes a new
one, and `openOrCreate` does whichever is needed. A database is a single file (any filename works;
TucoDB checks the magic number); see
[the database file and backups](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/cli.md#the-database-file-and-backups).
`Database` supports `using` (`Symbol.dispose`), so it can close itself.

## API

| Task | Methods |
| :--- | :--- |
| Read | `query`, `queryAsync`, `queryStream` (lazy `RowStream`, works with `for…of` and `for await…of`) |
| Write | `execute`, `executeAsync` |
| Transactions | `transaction(tx => …)`, or `beginWrite()` with `commit()` / `rollback()` |
| Bulk import | `importFile` / `importFileAsync(qmPath, dbPath, { tempDir, memLimitTuples })`, `importStdin` / `importStdinAsync` |
| Other | `explain` / `explainAsync`, `stats`, `flush`, `checkIntegrity`, `close` |

The `…Async` methods run on libuv's thread pool, so the event loop isn't blocked.

### Timeouts and cancelling

Queries accept `{ timeoutMs, signal, cancelToken }` as their third argument:

```js
const controller = new AbortController();
for await (const row of db.queryStream("MATCH (?a)-[:Knows]->(?b) RETURN ?a, ?b", undefined, {
  timeoutMs: 5_000,
  signal: controller.signal,
})) {
  // ...
}
```

Examples: [`import_example.mjs`](examples/import_example.mjs),
[`crud_and_tx_example.mjs`](examples/crud_and_tx_example.mjs),
[`streaming_and_cancel_example.mjs`](examples/streaming_and_cancel_example.mjs).

## Values

A `Row` gives cells by column name (`row.get("name")`, with or without the `?`) or by position
(`row.at(0)`), and `row.toObject()` returns a plain object.

| MQL | JavaScript |
| :--- | :--- |
| integer | `number`, or `bigint` outside ±2^53 |
| float, string, boolean, `null` | `number`, `string`, `boolean`, `null` |
| decimal | `string` with the exact value, such as `"19.99"` (JavaScript has no decimal type) |
| datetime | `Date` |
| date, time | ISO `string` |
| list, map | `Array`, plain object |
| vector | `Tensor` |
| node | Its name as a `string`; a `Uint8Array` for hex names |
| edge, path | `string`, such as `"_e0"` or `"(Ada)-[:Inspired]->(Alan)"` |

### Tensors

```js
import { Tensor } from "tucodb";

new Tensor([1, 0]);                   // FLOAT32, like tensor([1.0, 0.0]) in MQL
new Tensor([1, 0], "FLOAT64");        // the names of MQL: FLOAT32, F32, FLOAT64, F64, DOUBLE
new Tensor(new Float64Array([1, 0])); // keeps the datatype of the array

t.dtype; t.dim;                       // "FLOAT32", 2
t.toTypedArray(); t.toArray();        // Float32Array / Float64Array, or number[]
```

A `Float32Array` or `Float64Array` can also be a query parameter as it is. A plain array is a list
value, not a tensor, so distances to it are `NULL`: wrap it in `new Tensor(...)`.

## Columnar Binary IPC (`TIPC`)

For large result sets or dense embedding matrices, use TucoDB's zero-copy columnar IPC APIs
(`queryColumnar`, `queryColumnarAsync`, `queryIpcStream`, or raw `queryIpc` / `queryIpcAsync`):

```js
import { open } from "tucodb";

const db = open("my_graph.db");
const res = await db.queryColumnarAsync("MATCH (?n :Item) RETURN ?n.rank, ?n.vec");
const batch = res.batches[0];
const ranks = batch.column("?n.rank").asInt64();   // zero-copy BigInt64Array
const matrix = batch.column("?n.vec").asFloat32(); // zero-copy flat (N * dim) Float32Array
const cols = res.toColumns();                      // { "n.rank": [...], "n.vec": [...] }

for await (const b of db.queryIpcStream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", undefined, { batchSize: 1024 })) {
  console.log(b.numRows, b.column("?n.vec").asFloat32());
}
```

## Embedded HTTP server & Admin UI

The native addon includes the embedded TucoDB HTTP server with Admin UI support:

```js
import { Server, open, ui } from "tucodb";

// Start a multi-graph server with Admin UI at /ui/ (supports nested namespaces & .qm/.bz2/.gz/.zst/.xz imports)
const srv = ui({ dataDir: "./graphs", port: 7687 });
console.log("Admin UI:", srv.uiUrl);

// Or serve an already-open embedded Database handle (shares the same buffer pool & lock)
const db = open("my_graph");
const handle = new Server(db, { port: 0, ui: true });
console.log(handle.uiUrl);
handle.stop();
```

## Documentation

- [MQL reference](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/mql.md)
- [Search: text, BM25, vector and hybrid](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/search.md)
- [Importing data](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/importing-data.md)
- [All documentation](https://github.com/MillenniumDB/TucoDB/blob/master/docs/README.md)

## Development

```bash
cd bindings/node
npm install
npm run build          # debug build of the addon
npm run typecheck
cargo build --bin tucodb && npm test   # some tests use the CLI to build fixtures
```

## License

MIT. See [LICENSE](https://github.com/MillenniumDB/TucoDB/blob/master/LICENSE).
