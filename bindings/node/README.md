# HupaluDB for Node.js & TypeScript

Native embedded Node.js / TypeScript bindings (`napi-rs`, Node >= 18) for [HupaluDB](https://github.com/MillenniumDB/HupaluDB) — a local property graph database engine written in Rust with **MQL** (a custom Cypher-inspired graph query language with SPARQL influences), ACID transactions, full-text/BM25 search, and dense vector/tensor hybrid search.

## Quick Start

```js
import { create, importFileAsync, openOrCreate, Tensor } from "hupaludb";

const db = create("my_graph");
try {
  db.execute("INSERT (N1 :Person {name: $name, emb: $emb})", {
    name: "Ada",
    emb: new Tensor([1, 0, 0, 0]),
  });

  db.transaction((tx) => {
    tx.execute('INSERT (N2 :Person {name: "Alan"}), (N1)-[:KNOWS]->(N2)');
  });

  console.log(db.stats());
  console.log(
    db.explain("MATCH (?p :Person) RETURN ?p.name", undefined, { analyze: true }).text
  );
} finally {
  db.close();
}

// Or bulk-import asynchronously from a .qm file (streamed in 4 MB chunks) or stdin
const summary = await importFileAsync("graph.qm", "my_imported_graph");
const reopened = openOrCreate("my_imported_graph");
reopened.close();
```

## Features

- **Database lifecycle:** `open`, `create`, `openOrCreate`, `importFile` / `importFileAsync`, `importStdin` / `importStdinAsync`, `flush`, `stats`, `explain` / `explainAsync`
- **Sync & async queries + streaming:** `query`, `queryAsync`, and lazy `queryStream` (`RowStream` supporting `for..of` and `for await..of`) with `timeoutMs`, `AbortSignal`, and `CancelToken`
- **ACID transactions:** auto-committed `execute` / `executeAsync`, `beginWrite()`, and `transaction((tx) => ...)`
- **First-class TypeScript types:** bundled `index.d.ts`, ESM + CommonJS exports, `Tensor`, and `Symbol.dispose` support

## Tensors

```js
import { Tensor } from "hupaludb";

new Tensor([1, 0]);                   // FLOAT32, like tensor([1.0, 0.0]) in MQL
new Tensor([1, 0], "FLOAT64");        // the names of MQL: FLOAT32, F32, FLOAT64, F64, DOUBLE
new Tensor(new Float64Array([1, 0])); // keeps the datatype of the array

t.dtype; t.dim;                       // "FLOAT32", 2
t.toTypedArray(); t.toArray();        // Float32Array / Float64Array, or number[]
```

Queries return tensors as `Tensor`. A `Float32Array` or `Float64Array` can also be a query parameter as it is. A plain array is a list value, not a tensor, so distances to it are `NULL`: wrap it in `new Tensor(...)`.

## Documentation

- [Main Repository & Overview](https://github.com/MillenniumDB/HupaluDB)
- [MQL Query Execution Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/query_execution.md)
- [Full-Text, BM25 & Hybrid Search Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/search_user_guide.md)

## License

Licensed under the GNU General Public License v2.0 (`GPL-2.0-only`). See [LICENSE](https://github.com/MillenniumDB/HupaluDB/blob/master/LICENSE) for details.
