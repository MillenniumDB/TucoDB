# HupaluDB for Python

Native embedded Python bindings (`PyO3` / `maturin`, Python >= 3.11) for [HupaluDB](https://github.com/MillenniumDB/HupaluDB) — a local property graph database engine written in Rust with **MQL** (a custom Cypher-inspired graph query language with SPARQL influences), ACID transactions, full-text/BM25 search, and dense vector/tensor hybrid search.

## Quick Start

```python
import hupaludb

# Create a fresh DB, mutate atomically, and query with $params + tensors
with hupaludb.create("my_graph") as db:
    db.execute(
        "INSERT (N1 :Person {name: $name, emb: $emb})",
        {"name": "Ada", "emb": hupaludb.tensor_f32([1.0, 0.0, 0.0, 0.0])},
    )

    with db.write_tx() as tx:
        tx.execute('INSERT (N2 :Person {name: "Alan"}), (N1)-[:KNOWS]->(N2)')
        print(tx.query("MATCH (?a)-[:KNOWS]->(?b) RETURN ?a.name, ?b.name"))

    print(db.stats())
    print(db.explain("MATCH (?p :Person) RETURN ?p.name", analyze=True))

# Or bulk-import from a .qm file (streamed in 4 MB chunks) or stdin
summary = hupaludb.import_file("graph.qm", "my_imported_graph")
```

## Features

- **Database lifecycle:** `open`, `create`, `open_or_create`, `import_file`, `import_stdin`, `flush`, `stats`, `explain`
- **Parameterized queries & streaming:** `query`, lazy `query_stream` (`RowStream`) with `timeout_ms`, `CancelToken`, and `KeyboardInterrupt` support
- **ACID transactions:** auto-committed `execute` and explicit `with db.write_tx() as tx:` context manager
- **Rich value types:** integers, floats, exact `decimal.Decimal`, dates/datetimes, lists/dicts, and `Tensor` (`tensor_f32` / `tensor_f64`) with Python buffer protocol support

## Documentation

- [Main Repository & Overview](https://github.com/MillenniumDB/HupaluDB)
- [MQL Query Execution Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/query_execution.md)
- [Full-Text, BM25 & Hybrid Search Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/search_user_guide.md)

## License

Licensed under the GNU General Public License v2.0 (`GPL-2.0-only`). See [LICENSE](https://github.com/MillenniumDB/HupaluDB/blob/master/LICENSE) for details.
