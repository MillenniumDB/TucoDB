# Rust Guide

Use TucoDB as a library: the database runs inside your program and stores its data in a
single file.

## Install

You need Rust **1.89 or newer**.

```bash
cargo add tucodb
```

Or add it to `Cargo.toml`:

```toml
[dependencies]
tucodb = "0.1"
```

### Cargo features

| Feature | Default | What it adds |
| :--- | :--- | :--- |
| `embedded` | yes | Lean embedded engine: `os-fs`, `bulk-import`, and `compressed-import` (no HTTP/async deps). |
| `os-fs` | yes | Files on disk, file locking, and `Database::import_from_file`. |
| `bulk-import` | yes | Sorting through temporary files, for imports larger than memory. Turns on `os-fs`. |
| `compressed-import` | yes | Streaming decompression for `.qm.bz2`, `.qm.gz`, `.qm.zst`, and `.qm.xz`. |
| `server` | yes | Embedded HTTP/JSON server (`tucodb::server`, `tucodb serve`). |
| `ui` | yes | Embedded browser Admin UI at `/ui` (`tucodb ui`, `--ui`). |
| `mcp` | yes | Built-in Model Context Protocol server (`tucodb mcp`, `POST /mcp`). |
| `crash-sim` | no | A simulated file system for crash testing. |

For a minimal native embedded dependency tree without HTTP/async crates (`tokio`, `axum`, `serde`),
disable default features and enable `embedded`:

```toml
[dependencies]
tucodb = { version = "0.1", default-features = false, features = ["embedded"] }
```

With `default-features = false` the crate builds for `wasm32-unknown-unknown`, and databases
live in memory or behind your own storage backend (`Vfs`). The [browser package](../../bindings/wasm/README.md)
is built this way.

## Example

```rust
use tucodb::{Database, Params, Value};

fn main() -> tucodb::Result<()> {
    // Open a single-file database (any filename works; magic number is verified), creating it if needed.
    let db = Database::open_or_create("my_graph.db")?;

    // Each `execute` is its own transaction. Pass values as $parameters.
    db.execute_with_params(
        "INSERT (Ada :Person {name: $name, born: $born})",
        &Params::new().set("name", "Ada Lovelace").set("born", 1815i64),
    )?;

    // Several statements in one transaction.
    {
        let mut tx = db.begin_write()?;
        tx.execute(r#"INSERT (Alan :Person {name: "Alan Turing", born: 1912}), (Ada)-[:Inspired]->(Alan)"#)?;
        let n = tx.query("MATCH (?p :Person) RETURN ?p")?.len(); // sees its own writes
        assert_eq!(n, 2);
        tx.commit()?; // if `tx` is dropped without commit(), it rolls back
    }

    // Read a whole result.
    let result = db.query_with_params(
        "MATCH (?p :Person) WHERE ?p.born > $year RETURN ?p, ?p.name AS ?name",
        &Params::new().set("year", 1900i64),
    )?;
    for row in result.iter() {
        // A node comes back as an id. Ask the database for its name.
        if let Some(Value::Node(id)) = row.get_by_name("?p") {
            println!("{:?} {}", db.node_name(*id)?, row.get_by_name("?name").unwrap());
        }
    }

    // Or read rows one at a time.
    let stream = db.query_stream("MATCH (?p :Person) RETURN ?p.name", &Params::new())?;
    let _cancel = stream.cancel_token(); // Arc<AtomicBool>: set it from any thread to stop the query
    for row in stream {
        println!("{}", row?.get(0).unwrap());
    }

    println!("{}", db.explain("MATCH (?p :Person) RETURN ?p", false)?);
    Ok(())
}
```

## The `Database` API

| Task | Methods |
| :--- | :--- |
| Open | `open`, `create`, `open_or_create`, and `*_with_config(path, DatabaseConfig)` |
| Read | `query`, `query_with_params`, `query_stream` (lazy, cancellable `RowStream`) |
| Write | `execute`, `execute_with_params` (each one auto-commits) |
| Transactions | `begin_write()` returns a `WriteTransaction` with `execute`, `query`, `commit`, `rollback` |
| Plans | `explain(mql, analyze)` returns an `ExplainReport`; print it with `{}` |
| Information | `stats`, `schema_summary`, `node_name`, `buffer_pool_stats` |
| Maintenance | `flush`, `check_integrity` (returns a list of problems; empty means OK) |
| Bulk import | `Database::import_from_file`, `import_from_reader`, `import_from_str` |

`Database` is `Send + Sync`: share it between threads with an `Arc`. Many queries can run at the
same time; a write transaction waits for them and blocks new ones until it ends.

### Configuration

```rust
use tucodb::{Database, DatabaseConfig};

let db = Database::open_with_config(
    "my_graph",
    DatabaseConfig::default()
        .with_buffer_pool_mb(256) // page cache; default 64 MB
        .with_read_only(true),
)?;
```

- **Read-only:** `with_read_only(true)`. Many read-only handles, in any number of
  processes, can open the same database at the same time.
- **Locking:** a read-write handle locks the database file. A second writer gets
  `DatabaseError::DatabaseLocked`. `with_lock_file(false)` turns locking off.

### Results and values

`QueryResult` holds `columns()` and `rows()`. A `Row` gives values by position (`get(i)`) or by
column name (`get_by_name("?name")`). Values are `tucodb::Value`: `Null`, `Bool`, `Int`, `Double`,
`Decimal`, `String`, `DateTime`, `List`, `Dict`, `Tensor`, and graph ids `Node`, `Edge`, `Label`,
`Key` and `Path`. To turn ids into names, use `Database::node_name`, or a `ValueResolver` for
whole values.

### Errors

Everything returns `tucodb::Result<T>`, whose error is `DatabaseError`. Common variants:
`ParseError`, `MissingParameter`, `QueryExecution`, `DatabaseLocked`, `Interrupted` (cancelled)
and `NeedsRecovery`.

## Bulk import

```rust
use tucodb::{Database, DatabaseConfig, ImportConfig};

let (db, summary) = Database::import_from_file(
    "data.qm",
    "my_graph",
    ImportConfig::default(), // temp_dir: None, mem_limit_tuples: 2_000_000
    DatabaseConfig::default(),
)?;
println!("{} nodes, {} edges", summary.node_count, summary.edge_count);
```

The file format is described in [Importing data](importing-data.md).

## More

- [MQL reference](../reference/mql.md) and [search](../reference/search.md)
- [Transactions and updates, inside](../internals/transactions_and_updates.md): the journal,
  crash recovery and how updates run.
- The API docs: `cargo doc --open -p tucodb`.
