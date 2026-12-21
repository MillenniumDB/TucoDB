# Command-Line Guide

The `tucodb` command imports data, runs MQL queries, opens an interactive shell and checks
databases. It works on a **graph folder**: a directory that holds one database.

- [Install](#install)
- [A five-minute tour](#a-five-minute-tour)
- [Commands](#commands)
- [The graph folder and backups](#the-graph-folder-and-backups)

## Install

### Prebuilt binaries

Download the archive for your platform from
[GitHub Releases](https://github.com/MillenniumDB/TucoDB/releases) (Linux x86-64/ARM64,
macOS Apple Silicon/Intel, Windows x86-64). Each archive contains both `tucodb` and
`tucodb-server` (built with the Admin UI and MCP server), so `tucodb serve`, `tucodb ui` and
`tucodb mcp` work out of the box once extracted to a folder on your `PATH`.

> **macOS note:** Beta binaries are unsigned. If Gatekeeper blocks them on first run, clear the
> quarantine flag on the extracted folder: `xattr -dr com.apple.quarantine tucodb-*`.

### With Cargo

You need Rust **1.89 or newer** ([rustup.rs](https://rustup.rs)).

```bash
cargo install tucodb           # puts `tucodb` in ~/.cargo/bin
```

To work from a clone instead:

```bash
git clone https://github.com/MillenniumDB/TucoDB.git
cd TucoDB
cargo install --path .         # or `cargo build --release` for target/release/tucodb
```

> **`serve`, `ui` and `mcp` need a second program.** These commands start `tucodb-server`,
> which must be next to `tucodb` or on your `PATH`. Build it as shown in the
> [server guide](server.md#install).

### With Docker

The [Docker image](server.md#docker) contains `tucodb`. Mount the folder with your data at `/data`:

```bash
docker run --rm -it -v "$PWD":/data --user "$(id -u):$(id -g)" --entrypoint tucodb \
  tucodb/tucodb query my_graph
```

`--user` makes the files the container creates belong to you. Every command in this guide works
this way: replace `tucodb` with the whole `docker run … tucodb/tucodb` prefix.

> **Python users:** `pip install tucodb` also installs a command called `tucodb`, but it only
> has `serve`. If both are installed, the one that comes first on your `PATH` runs. Check with
> `tucodb --version`.

## A five-minute tour

> **Want a larger ready-made graph?** The repository includes
> [examples/demo.qm](../../examples/demo.qm) (people, papers, topics, abstracts and embeddings)
> ready for `tucodb import examples/demo.qm demo` and `tucodb ui demo`.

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
tucodb import people.qm people
```

This creates the folder `people/`. An import always creates a new database; it never adds to an
existing one. To add data to an existing database, use `INSERT` (see below).

### 3. Run a query

```bash
tucodb query people "MATCH (?p :Person) WHERE ?p.born > 1900 RETURN ?p, ?p.name ORDER BY ?p.born"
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
tucodb query people "MATCH (Ada)=[ANY SHORTEST ?path (:Inspired | :Knows)+]=>(?b) RETURN ?b, ?path"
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
tucodb query people 'INSERT (Margaret :Person {name: "Margaret Hamilton", born: 1936}), (Grace)-[:Inspired]->(Margaret)'
tucodb query people 'MATCH (?p :Person {name: "Margaret Hamilton"}) SET ?p :Engineer'
```

### 5. Use the interactive shell

Leave out the query to open a shell:

```bash
tucodb query people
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
tucodb import data.qm my_graph                   # from a file
bzcat data.qm.bz2 | tucodb import - my_graph     # from standard input
bzcat data.qm.bz2 | tucodb import my_graph       # same thing: one argument means stdin
```

| Option | Meaning |
| :--- | :--- |
| `--temp-dir <dir>` | Where to write sort files when the data doesn't fit in memory. |
| `--mem-limit <tuples>` | How many tuples to sort in memory before writing to `--temp-dir` (default 2,000,000). |

The target folder must be new or empty. The input is read in 4 MB pieces, so decompression and
parsing run at the same time. A bad line prints a warning with its line number and is skipped;
the rest of the file is still imported. See [Importing data](importing-data.md).

### `query`: run MQL

```bash
tucodb query [OPTIONS] <graph_folder> "<query>"     # one query
tucodb query [OPTIONS] <graph_folder> --file q.mql  # query from a file
tucodb query [OPTIONS] <graph_folder>               # interactive shell
```

| Option | Meaning |
| :--- | :--- |
| `--csv` or `--format csv` | Print CSV instead of a table. |
| `-f, --file <path>` | Read the query from a file. |
| `--read-only` | Open without write access, so other readers can use the database at the same time. |
| `--buffer-pool-mb <MB>` | Page cache size. The default is 1.5 × the database file size, between 4 and 64 MB. Raise it for large updates. |
| `--url <http://…>` | Query a running server instead of a local folder (see the [server guide](server.md#from-the-command-line)). |
| `--db <name>`, `--token <token>`, `--timeout-ms <ms>` | Options for `--url`. |

Without `--read-only`, `query` locks the database for writing, and a second process can't open
it until the first one exits. Use `--read-only` whenever you only read:

```bash
tucodb query --read-only --csv people "MATCH (?p :Person) RETURN ?p.name, ?p.born" > people.csv
```

To see how a query will run, put `EXPLAIN` before it. `EXPLAIN ANALYZE` also runs it and shows
timings and row counts for each step:

```bash
tucodb query people "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.born > 1900 RETURN ?p"
```

### `inspect`: look inside a database

```bash
tucodb inspect people           # format version, counts, labels, keys and index contents
tucodb inspect --check people   # check every structure; exits with 1 if a problem is found
```

`inspect` opens the database read-only, so it can run while other readers are open.

### `serve`, `ui`, `mcp`

These start the HTTP server, the browser admin UI and the MCP server for AI agents. They are
covered in the [server guide](server.md).

## The graph folder and backups

A database is a folder that contains:

| File | What it is |
| :--- | :--- |
| `graph.db` | All the data: the graph, its indexes and vector (tensor) values. |
| `graph.db-journal` | Only exists during a write, or after a crash until the database is opened again (which recovers it). |

**To back up or move a database**, close every program that writes to it (no `graph.db-journal`
should remain), then copy the **whole folder**. Then check the copy:

```bash
tucodb inspect --check my_graph_copy
```

To take a backup while the database is in use, run it behind the server and download a
[snapshot](server.md#snapshots-and-backups).
