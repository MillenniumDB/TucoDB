# Command-Line Guide

The `tucodb` command imports data, exports `.qm`, runs MQL queries, opens an interactive shell and
checks databases. Each database is a **single file** (any filename works — `.db` is conventional,
and TucoDB verifies the file header magic number).

- [Install](#install)
- [A five-minute tour](#a-five-minute-tour)
- [Commands](#commands)
- [The database file and backups](#the-database-file-and-backups)

## Install

### Prebuilt binaries

Download the archive for your platform from
[GitHub Releases](https://github.com/MillenniumDB/TucoDB/releases) (Linux x86-64/ARM64,
macOS Apple Silicon/Intel, Windows x86-64). Each archive contains the single self-contained
`tucodb` binary (with the HTTP server, web UI, and MCP server built in), so `tucodb serve`,
`tucodb ui`, and `tucodb mcp` work out of the box once extracted to a folder on your `PATH`.

> **macOS note:** Beta binaries are unsigned. If Gatekeeper blocks them on first run, clear the
> quarantine flag on the extracted folder: `xattr -dr com.apple.quarantine tucodb-*`.

### With Cargo

You need Rust **1.89 or newer** ([rustup.rs](https://rustup.rs)).

```bash
cargo install tucodb           # puts `tucodb` in ~/.cargo/bin (includes serve, ui, and mcp)
```

To work from a clone instead:

```bash
git clone https://github.com/MillenniumDB/TucoDB.git
cd TucoDB
cargo install --path .         # or `cargo build --release` for target/release/tucodb
```

Default features include the HTTP server, embedded web UI, and MCP server, so `tucodb serve`,
`tucodb ui`, and `tucodb mcp` work out of the box from the single `tucodb` binary. To build a
smaller CLI without server/UI/MCP support, pass `--no-default-features --features embedded`.

### With Docker

The [Docker image](server.md#docker) uses `tucodb` as its entrypoint. Mount the folder with your
data at `/data`:

```bash
docker run --rm -it -v "$PWD":/data --user "$(id -u):$(id -g)" \
  tucodb/tucodb query my_graph.db
```

`--user` makes the files the container creates belong to you. Every command in this guide works
this way: replace `tucodb` with the `docker run … tucodb/tucodb` prefix.

> **Python users:** `pip install tucodb` also installs a command called `tucodb`, which provides
> `serve` and `ui`. If both are installed, the one that comes first on your `PATH` runs. Check with
> `tucodb --version`.

## A five-minute tour

> **Want a larger ready-made graph?** The repository includes
> [examples/demo.qm](../../examples/demo.qm) (people, papers, topics, abstracts and embeddings)
> ready for `tucodb import examples/demo.qm demo.db` and `tucodb ui demo.db`.

### 1. Write some data

TucoDB imports a simple text format called Quad Model (`.qm`): one node or edge per line.
Save this as `people.qm`:

```text
Ada   :Person name:"Ada Lovelace"   born:1815
Alan  :Person name:"Alan Turing"    born:1912
Grace :Person name:"Grace Hopper"   born:1906
Linus :Person name:"Linus Torvalds" born:1969
Ada   -> Alan  :Inspired
Alan  -> Grace :Knows since:1944
Grace -> Linus :Inspired
```

`Ada` is the node's name, `:Person` a label and `born:1815` a property. The full format is in
[Importing data](importing-data.md).

### 2. Import it

```bash
tucodb import people.qm people.db
```

This creates the single database file `people.db` (any filename is accepted; TucoDB checks the
magic number rather than the extension). An import always creates a new database; it never adds
to an existing one. To add data to an existing database, use `INSERT` (see below).

### 3. Run a query

```bash
tucodb query people.db "MATCH (?p :Person) WHERE ?p.born > 1900 RETURN ?p, ?p.name ORDER BY ?p.born"
```

```text
+-------+------------------+
| ?p    | ?p.name          |
+=======+==================+
| Grace | "Grace Hopper"   |
| Alan  | "Alan Turing"    |
| Linus | "Linus Torvalds" |
+-------+------------------+
(3 rows in 0.185 ms)
```

Variables start with `?`. A name without `?`, such as `Ada`, means that exact node:

```bash
tucodb query people.db "MATCH (Ada)=[ANY SHORTEST ?path (:Inspired | :Knows)+]=>(?b) RETURN ?b, ?path"
```

```text
+-------+------------------------------------------------------------------+
| ?b    | ?path                                                            |
+=======+==================================================================+
| Alan  | (Ada)-[:Inspired]->(Alan)                                        |
| Grace | (Ada)-[:Inspired]->(Alan)-[:Knows]->(Grace)                      |
| Linus | (Ada)-[:Inspired]->(Alan)-[:Knows]->(Grace)-[:Inspired]->(Linus) |
+-------+------------------------------------------------------------------+
```

### 4. Change data

The same command runs updates. Each one is a transaction of its own.

```bash
tucodb query people.db 'INSERT (Margaret :Person {name: "Margaret Hamilton", born: 1936}), (Grace)-[:Inspired]->(Margaret)'
tucodb query people.db 'MATCH (?p :Person {name: "Margaret Hamilton"}) SET ?p :Engineer'
```

### 5. Use the interactive shell

Leave out the query to open a shell:

```bash
tucodb query people.db
```

```text
tucodb> MATCH (?p :Engineer) RETURN ?p, LABELS(?p)
```

- Press **Ctrl+J** (Linux, macOS, Windows), **Option+Enter** (macOS) or **Shift+Enter**
  (Linux, Windows) to start a new line without running the query.
- Press **Ctrl+C** to cancel a running query.
- Type `exit` or `quit`, or press **Ctrl+D**, to leave.

Learn the language in the [MQL reference](../reference/mql.md).

## Commands

Run `tucodb <command> --help` for the full list of options.

### `import`: create a database from a `.qm` file

```bash
tucodb import data.qm my_graph.db                   # from a file (any output filename works)
tucodb import data.qm.bz2 my_graph.db               # .bz2, .gz, .zst, and .xz decompress automatically
tucodb import data.qm.zst my_graph.db
cat data.qm.zst | tucodb import - my_graph.db       # from standard input (plain, .bz2, .gz, .zst, .xz)
cat data.qm.zst | tucodb import my_graph.db         # same thing: one argument means stdin
```

| Option | Meaning |
| :--- | :--- |
| `--temp-dir <dir>` | Where to write sort files when the data doesn't fit in memory. |
| `--mem-limit <tuples>` | How many tuples to sort in memory before writing to `--temp-dir` (default 2,000,000). |

The target file must not exist yet or must be empty. `.qm.bz2`, `.qm.gz`, `.qm.zst`, and `.qm.xz` inputs are
detected from their magic bytes and decompressed in a streaming pipeline (both from files and
`stdin`) without loading the file into memory; for multi-GB `.bz2` archives on multi-core
machines you can also pipe a parallel decompressor such as `pbzip2 -dc`. The input is read in
4 MB pieces. A bad line prints a warning with its line number and is skipped; the rest of the
file is still imported. See [Importing data](importing-data.md).

### `export`: stream a database to `.qm`

```bash
tucodb export my_graph.db backup.qm                  # write to a file
tucodb export my_graph.db - | zstd > backup.qm.zst   # stream to stdout (or omit '-')
tucodb export my_graph > backup.qm                   # any filename works (magic number checked)
```

`export` opens the database read-only and streams all nodes and edges (including labels,
properties, dates, decimals, lists, dicts, and tensors) in lossless Quad Model (`.qm`) format.
The exported file can be re-imported directly with `tucodb import` or uploaded to a TucoDB server.

### `compact`: defragment and regenerate a database file

```bash
tucodb compact my_graph.db                               # compact in place (atomic swap)
tucodb compact my_graph.db --verify                      # verify integrity before swapping
tucodb compact my_graph.db -o my_graph_compact.db        # write a compacted copy (read-only on source)
```

| Option | Meaning |
| :--- | :--- |
| `-o, --output <file>` | Write the compacted database to a new file instead of replacing the input in place. |
| `--verify` | Run a full `check_integrity()` pass on the regenerated file before completing/replacing. |
| `--temp-dir <dir>` | Directory for temporary sort spillover files when compacting large databases. |
| `--mem-limit-tuples <N>` | Max tuples kept in memory per sort stream before spilling (default 2,000,000). |
| `--buffer-pool-mb <MB>` | Buffer pool size in MB while rebuilding secondary indexes (default 64). |

After heavy `INSERT`, `SET`, and `DELETE` workloads, B+Tree leaves split and become non-adjacent,
external strings/lists/dicts leave dead blobs, tensor extents accumulate free slots, and freed
pages remain on the free list (`OFFSET_GC_PAGE`). `compact` regenerates the `.db` file directly
at the binary level (no `.qm` text round-trip): every B+Tree is bottom-up bulk-loaded with
100%-packed, strictly adjacent leaves; external blobs are deduplicated and garbage-collected;
tensor extents are repacked with zero free slots or free extents; all `TEXT` and `BM25` secondary
indexes are rebuilt onto contiguous pages with tight bounds; and `NodeId`/`EdgeId` values are
preserved verbatim. In Rust, the same operations are available via `Database::compact_file`
(in-place) and `Database::compact_to` (live copy under a read lock).

### `query`: run MQL

```bash
tucodb query [OPTIONS] <db_file> "<query>"                          # one query
tucodb query [OPTIONS] <db_file> --file q.mql                       # query from a file
tucodb query [OPTIONS] <db_file>                                    # interactive shell
tucodb query --graph social=social.db --graph finance=finance.db "<query>"  # multi-graph
tucodb query --dir ./graphs [--default social] "<query>"            # recursive .db discovery
```

| Option | Meaning |
| :--- | :--- |
| `--csv` or `--format csv` | Print CSV instead of a table. |
| `--path-edges` | Include edge IDs (`_e<id>`, or `_e<id>@<graph>` in multi-graph queries) when formatting path values. |
| `-f, --file <path>` | Read the query from a file. |
| `--graph <name>=<path>` | Attach a local `.db` file under logical graph `<name>` (repeatable; enables multi-graph MQL). |
| `--dir <folder>` | Recursively discover and attach all `*.db` files under `<folder>` (subdirectories become `/`-separated namespaces). |
| `--default <name>` | Set the default graph when using `--graph` or `--dir`. |
| `--read-only` | Open without write access, so other readers can use the database at the same time. |
| `--buffer-pool-mb <MB>` | Page cache size. The default is 1.5 × the database file size, between 4 and 64 MB. Raise it for large updates. |
| `--url <http://…>` | Query a running server instead of a local file (see the [server guide](server.md#from-the-command-line)). |
| `--db <name>`, `--token <token>`, `--timeout-ms <ms>` | Options for `--url`. |

Without `--read-only`, `query` locks the database for writing, and a second process can't open
it until the first one exits. Use `--read-only` whenever you only read:

```bash
tucodb query --read-only --csv people.db "MATCH (?p :Person) RETURN ?p.name, ?p.born" > people.csv
```

To see how a query will run, put `EXPLAIN` before it. `EXPLAIN ANALYZE` also runs it and shows
timings and row counts for each step:

```bash
tucodb query people.db "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.born > 1900 RETURN ?p"
```

### `inspect`: look inside a database

```bash
tucodb inspect people.db           # format version, counts, labels, keys and index contents
tucodb inspect --check people.db   # check every structure; exits with 1 if a problem is found
```

`inspect` opens the database read-only, so it can run while other readers are open.

### `serve`, `ui`, `mcp`

These start the HTTP server, the web UI and the MCP server for AI agents. They are
covered in the [server guide](server.md).

## The database file and backups

A database is a **single file** (any filename works — `.db` is conventional, and TucoDB validates
the magic number in Page 0 rather than requiring a specific filename):

| File | What it is |
| :--- | :--- |
| `<name>.db` (or any filename) | All the data: the graph, its B+tree and search indexes, and vector (tensor) values. |
| `<file>-journal` | Sidecar rollback journal; only exists during a write, or after a crash until the database is opened again (which recovers it). |

**To back up or move a database**, close every program that writes to it (no `-journal` file
should remain), then copy the **single database file**. Then check the copy:

```bash
tucodb inspect --check my_graph_copy.db
```

To take a backup while the database is in use, run it behind the server and download a
[snapshot](server.md#snapshots-exports-and-backups) (or export a portable `.qm` file).
