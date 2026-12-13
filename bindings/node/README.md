# HupaluDB for Node.js & TypeScript

Native embedded Node.js / TypeScript bindings (`napi-rs`, Node >= 18) for [HupaluDB](https://github.com/MillenniumDB/HupaluDB) — a local property graph database engine written in Rust with **MQL** (a custom Cypher-inspired graph query language with SPARQL influences), ACID transactions, full-text/BM25 search, and dense vector/tensor hybrid search.

## Quick Start

```js
import { create, importFileAsync, openOrCreate, tensorF32 } from "hupaludb";

const db = create("my_graph");
try {
  db.execute("INSERT (N1 :Person {name: $name, emb: $emb})", {
    name: "Ada",
    emb: tensorF32([1, 0, 0, 0]),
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
- **First-class TypeScript types:** bundled `index.d.ts`, ESM + CommonJS exports, `Float32Array` / `Float64Array` tensors (`tensorF32` / `tensorF64`), and `Symbol.dispose` support

## Documentation

- [Main Repository & Overview](https://github.com/MillenniumDB/HupaluDB)
- [MQL Query Execution Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/query_execution.md)
- [Full-Text, BM25 & Hybrid Search Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/search_user_guide.md)

## License

Licensed under the GNU General Public License v2.0 (`GPL-2.0-only`). See [LICENSE](https://github.com/MillenniumDB/HupaluDB/blob/master/LICENSE) for details.
