# TucoDB for Python

[TucoDB](https://github.com/MillenniumDB/TucoDB) is an embedded property graph database with
the **MQL** query language, ACID transactions, and full-text, BM25 and vector search. This
package gives Python three ways to use it:

- [**Embedded**](#embedded-database): the database runs inside your Python process.
- [**Remote client**](#remote-client): `tucodb.connect(url)` talks to a TucoDB server. It is
  pure Python with no dependencies.
- [**Server**](#running-a-server): run a TucoDB server from Python.

## Install

Requires Python **3.11 or newer**.

```bash
pip install tucodb
```

## Embedded database

```python
import tucodb

with tucodb.open_or_create("my_graph.db") as db:
    # Each execute() is its own transaction. Pass values as $parameters.
    db.execute(
        "INSERT (Ada :Person {name: $name, born: $born})",
        {"name": "Ada Lovelace", "born": 1815},
    )

    # Several statements in one transaction: commits at the end of the block,
    # rolls back if an exception is raised.
    with db.write_tx() as tx:
        tx.execute('INSERT (Alan :Person {name: "Alan Turing", born: 1912}), (Ada)-[:Inspired]->(Alan)')
        print(tx.query("MATCH (?a)-[:Inspired]->(?b) RETURN ?a.name, ?b.name"))  # sees its own writes

    for row in db.query("MATCH (?p :Person) RETURN ?p, ?p.name AS ?name ORDER BY ?p.born"):
        print(row["name"])

    print(db.explain("MATCH (?p :Person) RETURN ?p.name", analyze=True))
```

`tucodb.open(path)` opens an existing database, `tucodb.create(path)` makes a new one, and
`open_or_create` does whichever is needed. All of them accept `buffer_pool_mb=` (page cache,
default 64), and `open` also accepts `read_only=True`. A database is a single file (any filename
works; TucoDB checks the magic number); see
[the database file and backups](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/cli.md#the-database-file-and-backups).

### Large results, timeouts and cancelling

`query()` reads the whole result. `query_stream()` reads rows as you iterate:

```python
for row in db.query_stream("MATCH (?a)-[:Knows]->(?b) RETURN ?a, ?b", timeout_ms=5_000):
    ...
```

Both accept `timeout_ms=` and `cancel_token=tucodb.CancelToken()`; call `token.cancel()` from
another thread to stop the query. Pressing Ctrl+C also stops it. The engine runs without holding
the GIL, so other Python threads keep running.

### Bulk import

```python
summary = tucodb.import_file("data.qm", "my_graph.db")   # or import_stdin("my_graph.db")
print(summary)
```

See [Importing data](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/importing-data.md)
for the `.qm` format.

### Other methods

`db.stats()`, `db.flush()`, `db.check_integrity()` (a list of problems; empty means OK),
`db.close()`. Examples: [`import_example.py`](examples/import_example.py),
[`crud_and_tx_example.py`](examples/crud_and_tx_example.py),
[`streaming_and_cancel_example.py`](examples/streaming_and_cancel_example.py).

## Values

| MQL | Python |
| :--- | :--- |
| integer, float, string, boolean, `null` | `int`, `float`, `str`, `bool`, `None` |
| decimal | `decimal.Decimal` (4 decimal places; more digits are rounded half to even) |
| date, time, datetime | `datetime.date`, `datetime.time`, `datetime.datetime` |
| list, map | `list`, `dict` |
| vector | `tucodb.Tensor` |
| node | Its name: `str` (`"Ada"`, `"_n42"`), `bytes` for hex names, `uuid.UUID` for UUID names |
| edge, path | `str`, such as `"_e0"` or `"(Ada)-[:Inspired]->(Alan)"` |

### Tensors

```python
from tucodb import Tensor

Tensor([1.0, 0.0])             # FLOAT32, like tensor([1.0, 0.0]) in MQL
Tensor([1.0, 0.0], "FLOAT64")  # the names of MQL: FLOAT32, F32, FLOAT64, F64, DOUBLE
Tensor(numpy_array)            # 1D float32 or float64; keeps its datatype

t.dtype, t.dim                 # ("FLOAT32", 2)
t.to_list(), t.to_numpy()      # to_numpy() is read-only and does not copy
```

1D float32/float64 arrays from NumPy, PyTorch or `array.array` can also be query parameters as
they are. A plain list is a list value, not a tensor, so distances to it are `NULL`: wrap it in
`Tensor(...)`.

### Errors

All errors are subclasses of `tucodb.DatabaseError`: `ParseError`, `ParameterError`,
`QueryError`, `QueryCancelledError`, `DatabaseLockedError` (another process is writing),
`IncompatibleFormatError`, `NeedsRecoveryError` and `CorruptedDatabaseError`.

## Remote client

`tucodb.connect()` talks to a [TucoDB server](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/server.md)
over HTTP. Its methods match the embedded `Database`:

```python
import tucodb

with tucodb.connect("http://127.0.0.1:7687", database="people", auth_token="...") as db:
    for row in db.query("MATCH (?p :Person) RETURN ?p.name AS ?name, ?p.emb AS ?emb"):
        print(row["name"], row["emb"])          # row["emb"] is a tucodb.Tensor

    for row in db.stream("MATCH (?a)-[:Knows]->(?b) RETURN ?a, ?b"):
        ...

    with db.batch_tx() as tx:                   # sent as one atomic request at the end
        tx.execute('INSERT (Grace :Person {name: "Grace Hopper"})')
```

- `database` is the graph name or nested path (e.g. `"org/team/people"`, or pass
  `namespace="org/team", database="people"`) on a server started with `--data-dir`. Leave it out
  for a single-database server.
- `auth_token` falls back to the `TUCODB_TOKEN` environment variable.
- A remote transaction is sent as **one request** when the `with` block ends. Unlike the embedded
  `write_tx()`, it can't read its own writes before committing.
- Writes are never retried automatically, because a network error may happen after the server
  committed.
- Admin & namespace methods: `list_namespaces`, `create_namespace`, `delete_namespace`,
  `list_databases`, `create_database`, `delete_database`, `import_qm`, `import_qm_file`
  (supports `.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, `.qm.xz`), `download_snapshot`, `upload_snapshot`, `list_tokens`,
  `mint_token`, `revoke_token`.

## Columnar Binary IPC (`TIPC`) & Zero-Copy Analytics

Both embedded `Database` and remote `connect(...)` support TucoDB's zero-copy columnar binary
protocol (`application/vnd.tucodb.ipc`):

```python
import tucodb

# Embedded: zero-copy columnar result & streaming batches
with tucodb.open("my_graph.db") as db:
    res = db.query_columnar("MATCH (?n :Item) RETURN ?n.rank, ?n.vec")
    batch = res.batches[0]
    ranks_mv = batch["?n.rank"].as_int64()     # zero-copy memoryview
    emb_np = batch["?n.vec"].to_numpy()        # zero-copy (N, D) float32 ndarray (if numpy installed)
    pa_table = res.to_pyarrow()                # zero-copy pyarrow.Table (if pyarrow installed)
    cols_dict = res.to_columns()               # {"n.rank": [...], "n.vec": [...]}

    for b in db.query_ipc_stream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", batch_size=1024):
        print(b.num_rows)

# Remote HTTP: opt-in TIPC transport for all query()/query_stream() calls, or explicit columnar APIs
with tucodb.connect("http://127.0.0.1:7687", protocol="ipc") as remote:
    rows = remote.query("MATCH (?n :Item) RETURN ?n.rank, ?n.vec")  # transported over TIPC
    for b in remote.query_ipc_stream("MATCH (?n :Item) RETURN ?n.rank, ?n.vec", batch_size=1024):
        print(b["?n.vec"].as_float32())
```

## Running a server & Admin UI

`tucodb.Server` runs the HTTP server in a background thread (with the embedded Admin UI built in).
It doesn't hold the GIL.

```python
import tucodb

# Launch a multi-graph server with the Admin UI and open it in the browser:
tucodb.ui(data_dir="./graphs", port=7687)

# Or run in the background (notebooks / scripts) with Admin UI enabled:
with tucodb.Server(data_dir="./graphs", port=0, ui=True) as srv:
    print("Admin UI:", srv.ui_url)
    admin = tucodb.connect(srv.url)
    admin.import_qm_file("people", "people.qm.bz2", namespace="org/team")

# Or serve a database you already opened (they share the same cache and lock):
with tucodb.open("my_graph") as db:
    with tucodb.Server(db, port=7687, ui=True, admin_token="change-me") as srv:
        ...
```

`Server` takes the same options as `tucodb-server` (`host`, `port`, `read_only`, `data_dir`,
`ui`, `max_upload_mb`, `admin_token`, `timeout_ms`, `cors_origins`, …). `tucodb.serve(...)`
blocks until stopped, and `tucodb.ui(...)` starts the server with `ui=True` and opens `/ui/`
in your browser.

The package also installs a `tucodb` command with `serve` and `ui`:

```bash
tucodb serve --data-dir ./graphs --ui --port 7687
tucodb ui --data-dir ./graphs
tucodb ui my_graph
```

It is not the full [`tucodb` command-line tool](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/cli.md).
If both are installed, the first one on your `PATH` runs.

## Documentation

- [MQL reference](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/mql.md)
- [Search: text, BM25, vector and hybrid](https://github.com/MillenniumDB/TucoDB/blob/master/docs/reference/search.md)
- [Server guide](https://github.com/MillenniumDB/TucoDB/blob/master/docs/guides/server.md)
- [All documentation](https://github.com/MillenniumDB/TucoDB/blob/master/docs/README.md)

## Development

```bash
pip install maturin pytest
maturin develop --manifest-path bindings/python/Cargo.toml
cargo build --bin tucodb          # some tests use the CLI to build fixtures
pytest bindings/python/tests
```

## License

MIT. See [LICENSE](https://github.com/MillenniumDB/TucoDB/blob/master/LICENSE).
