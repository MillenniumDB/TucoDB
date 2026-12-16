# HupaluDB for Python

Native embedded Python bindings (`PyO3` / `maturin`, Python >= 3.11) for [HupaluDB](https://github.com/MillenniumDB/HupaluDB) — a local property graph database engine written in Rust with **MQL** (a custom Cypher-inspired graph query language with SPARQL influences), ACID transactions, full-text/BM25 search, and dense vector/tensor hybrid search.

## Quick Start

```python
import hupaludb

# Create a fresh DB, mutate atomically, and query with $params + tensors
with hupaludb.create("my_graph") as db:
    db.execute(
        "INSERT (N1 :Person {name: $name, emb: $emb})",
        {"name": "Ada", "emb": hupaludb.Tensor([1.0, 0.0, 0.0, 0.0])},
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
- **Rich value types:** integers, floats, exact `decimal.Decimal`, dates/datetimes, lists/dicts, and `Tensor`

## Tensors

```python
from hupaludb import Tensor

Tensor([1.0, 0.0])             # FLOAT32, like tensor([1.0, 0.0]) in MQL
Tensor([1.0, 0.0], "FLOAT64")  # the names of MQL: FLOAT32, F32, FLOAT64, F64, DOUBLE
Tensor(numpy_array)            # 1D float32 or float64; keeps its datatype

t.dtype, t.dim                 # ("FLOAT32", 2)
t.to_list(), t.to_numpy()      # to_numpy() is read-only and does not copy
```

1D float32/float64 arrays from NumPy, PyTorch or `array.array` can also be query parameters as they are. A plain list is a list value, not a tensor, so distances to it are `NULL`: wrap it in `Tensor(...)`.

## Documentation

- [Main Repository & Overview](https://github.com/MillenniumDB/HupaluDB)
- [MQL Query Execution Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/query_execution.md)
- [Full-Text, BM25 & Hybrid Search Guide](https://github.com/MillenniumDB/HupaluDB/blob/master/docs/search_user_guide.md)

## License

Licensed under the GNU General Public License v2.0 (`GPL-2.0-only`). See [LICENSE](https://github.com/MillenniumDB/HupaluDB/blob/master/LICENSE) for details.
