# HupaluDB

An embedded property graph database engine written in Rust (edition 2024) with ACID transactions, bottom-up B+Tree bulk importing, full-text/BM25 search, vector/tensor hybrid search, and **MQL** — a custom Cypher-inspired graph query language with SPARQL influences (from [MillenniumDB](https://github.com/MillenniumDB/MillenniumDB)).

## Features

- **Paged storage & ACID transactions** — 4 KB pages in `graph.db` managed by a thread-safe `BufferManager` with Clock page replacement, RAII `PageGuard` pinning, OS file locking, format version enforcement, unified free-page reclamation (`OFFSET_GC_PAGE`), and a page-level rollback journal (`graph.db-journal`) with automatic crash recovery and `check_integrity()` verification.
- **Compressed B+Trees & extensible catalog** — Fixed-width `Record<N>` B+Trees with byte-level prefix compression, order-preserving numeric key encoding, linked leaf range iterators across 14 property-graph indexes, and a persistent secondary-index registry + `SecondaryIndex` mutation hooks.
- **Fast bottom-up bulk importer** — Ingests Quad Model (`.qm`) graph files into a compact `.db` file without random page splits.
- **MQL query & update engine** — Lexer & Pratt expression parser, logical rewriter (`TopK` fusion, numeric range pushdown, `SemiJoin`/`AntiJoin`, `HashJoin`), worst-case optimal Leapfrog Triejoin (`BptIter::seek()`) with greedy join-order fallback, and pull-based physical iterators supporting `MATCH`, `OPTIONAL { ... }`, `EXISTS` / `NOT EXISTS`, `UNION [ALL]`, `GROUP BY` / `HAVING` / aggregates, MillenniumDB MQL regular path queries (`=[...]=>(?b)` with Bidirectional BFS & `ALL SHORTEST`), `WHERE`, `ORDER BY`, `RETURN`, `DISTINCT`, `LIMIT`, `OFFSET`, `$param` query parameters, `EXPLAIN [ANALYZE]`, and transactional `INSERT`, `SET`, `REMOVE`, `DELETE`, and `DETACH DELETE`.
- **Tensors & exact vector search** — Compact `FLOAT32` / `FLOAT64` tensor properties stored in transaction-safe `.vec` / `.meta` sidecar files with zero-materialization distance functions (`COSINE_DISTANCE`, `EUCLIDEAN_DISTANCE`, `MANHATTAN_DISTANCE`, `DOT_PRODUCT`) and multi-threaded `TensorTopKScan` with adaptive label filtering.
- **Full-text, BM25 & hybrid search** — ACID-journaled paged Trie text search (`CREATE TEXT INDEX` / `CALL TEXT_SEARCH`), Okapi BM25 inverted index (`CREATE BM25 INDEX` / `CALL BM25_SEARCH`), and concurrent sparse + dense `CALL HYBRID_SEARCH` with `rrf`, `linear`, and `dbsf` fusion.
- **Embedded Rust API, Python & Node.js bindings, and unified CLI** — `Database` / `WriteTransaction` / `RowStream` Rust facade with thread-safe cancellation, native Python (`PyO3` / `maturin`) and Node.js/TypeScript (`napi-rs`) bindings, plus the `hupaludb` CLI (`import`, `query`, `inspect`, `serve`, `ui`, `mcp`).
- **Optional client/server layer** — A lean `hupaludb-server` HTTP/JSON + NDJSON streaming server (multi-graph management, scoped API tokens, online snapshots, query timeouts, disconnect cancellation), zero-dependency remote clients for Python (`hupaludb.connect`) and TypeScript/browsers (`@hupaludb/client`), a Python-embedded server (`hupaludb.Server` / `hupaludb serve`), a self-contained browser Admin UI (`/ui`, `hupaludb ui`), and a built-in MCP server for AI agents (`hupaludb mcp`, `/mcp`). The core crate stays dependency-light and WASM-safe; all HTTP/async dependencies live in `server/`.

## Prerequisites

- Rust toolchain **>= 1.89** (edition 2024) (`rustc` / `cargo`)

Optional, only for the bindings and client/server layer:

- **Python >= 3.11** with `maturin` + `pytest` (Python bindings, remote client, embedded server)
- **Node.js >= 18** (Node bindings, `@hupaludb/client` remote client; **>= 20** for WASM) with `npm`
- **Playwright** browsers (`npx playwright install chromium`) for the browser/UI E2E tests

## Quick Start

Build the project:

```bash
cargo build --release
```

### 1. Bulk import a graph (`.qm` -> graph folder)

A sample dataset is included at `integration_tests/family/db.qm`:

```text
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Married date:"2020-01-01" valid:true
N2->N1 :Father
N3->N1 :Mother
```

Import it into a graph folder:

```bash
cargo run --release -- import integration_tests/family/db.qm family
```

You can also stream directly from `stdin` (e.g. compressed `.qm.bz2` / `.qm.gz` files) using `-` or by piping with a single output folder argument. Input is processed in 4 MB line-aligned chunks so decompression overlaps with parsing:

```bash
bzcat data/graph.qm.bz2 | cargo run --release -- import - my_graph
bzcat data/graph.qm.bz2 | cargo run --release -- import my_graph
```

For large graphs that exceed RAM during sorting, enable disk spilling with `--temp-dir` and `--mem-limit`:

```bash
cargo run --release -- import --temp-dir /tmp/hupalu-sort --mem-limit 1000000 data/large.qm my_graph
```

### 2. Inspect & verify the database

View format version, catalog statistics, label/property dictionaries, and index contents (opens read-only with a shared OS lock):

```bash
cargo run --release -- inspect family
```

Run a full structural integrity check across all B+Trees, paired indexes, statistics, page ownership, free list, search indexes, and tensor sidecars:

```bash
cargo run --release -- inspect --check family
```

### 3. Run MQL queries

Run a single query from the command line:

```bash
cargo run --release -- query family "MATCH (?p :Person) WHERE ?p.age >= 50 ORDER BY ?p.age DESC RETURN ?p, ?p.name AS ?name, ?p.age AS ?age"
```

Run a read-only query from a file with CSV output (acquires a shared OS lock so multiple readers and `inspect` can run concurrently):

```bash
cargo run --release -- query --read-only --csv --file integration_tests/family/queries/ordering/persons_by_age_desc.ordered.mql family
```

The page cache defaults to 1.5× the database file, between 4 MB and 64 MB. Override it with `--buffer-pool-mb <MB>` for large bulk updates.

Or launch the interactive MQL shell by omitting the query argument:

```bash
cargo run --release -- query family
```

Press `Ctrl+C` to cancel a long-running query, or type `exit` / `quit` to leave the shell.

### 4. Run the HTTP/JSON Server & Remote CLI

Build the optional server binary (`hupaludb-server`) alongside `hupaludb`:

```bash
cargo build --release -p hupaludb -p hupaludb-server --bins
```

Serve a single graph folder (or launch via `hupaludb serve`, which delegates to `hupaludb-server`):

```bash
./target/release/hupaludb serve family --port 7687
```

Or run in multi-graph mode with scoped API token authentication:

```bash
HUPALUDB_ADMIN_TOKEN=dev-secret ./target/release/hupaludb serve --data-dir ./graphs --port 7687
```

Query a running server from the CLI (single query, `--csv`, `--file`, or interactive REPL):

```bash
./target/release/hupaludb query --url http://127.0.0.1:7687 "MATCH (?p :Person) RETURN ?p.name, ?p.age"
./target/release/hupaludb query --url http://127.0.0.1:7687 --db family --token dev-secret
```

The server exposes a `/v1` JSON API (materialized `query`, NDJSON `query/stream`, `execute`, atomic batch `tx`, `explain`, `stats`, `schema`, `flush`, `check-integrity`) plus admin endpoints for graphs, scoped tokens, `.qm` import, and consistent `.tar` snapshots. It binds to `127.0.0.1` by default, enforces query timeouts and payload limits, and cancels queries when a client disconnects. See [docs/server_and_client_plan.md](docs/server_and_client_plan.md) for the full wire protocol.

### 5. Remote clients (Python & TypeScript)

Thin, zero-dependency clients mirror the embedded API, so switching from embedded to remote is close to changing `open(path)` to `connect(url)`.

```python
import hupaludb

with hupaludb.connect("http://127.0.0.1:7687", auth_token="dev-secret") as db:
    for row in db.query("MATCH (?p :Person) RETURN ?p.name AS ?name, ?p.emb AS ?emb"):
        print(row["name"], row["emb"])  # row["emb"] is hupaludb.Tensor

    for row in db.stream("MATCH (?a)-[:KNOWS]->(?b) RETURN ?a, ?b"):
        ...

    with db.batch_tx() as tx:  # atomic multi-statement transaction
        tx.execute('INSERT (N9 :Person {name: "Grace"})')
```

```ts
import { connect } from "@hupaludb/client"; // Node >= 18 and browsers, fetch-based

const db = connect("http://127.0.0.1:7687", { authToken: "dev-secret" });
const res = await db.query("MATCH (?p :Person) RETURN ?p.name, ?p.emb");
for await (const row of db.stream("MATCH (?p) RETURN ?p", undefined, { signal })) {
  // AbortSignal cancellation closes the connection and aborts the server-side query
}
```

### 6. Embed the server in Python

`pip install hupaludb` ships a `hupaludb serve` console script and an in-process server that releases the GIL while serving:

```python
import hupaludb

# Background server on an ephemeral port, then connect a client
with hupaludb.Server("my_graph", port=0) as srv:
    client = hupaludb.connect(srv.url)
    print(client.stats())

# Or serve an already-open embedded handle (shares one BufferManager & lock)
with hupaludb.open("my_graph") as db:
    with hupaludb.Server(db, port=7687) as srv:
        ...
```

### 7. Browser Admin UI (`hupaludb ui`)

A self-contained web studio (MQL editor with table/JSON/graph/plan views and schema autocomplete, graph & schema manager, scoped-token management) is embedded behind the `ui` Cargo feature. Build the UI assets, then the server with the feature:

```bash
(cd ui && npm install && npm run build)
cargo build --release -p hupaludb-server --features ui --bin hupaludb-server
./target/release/hupaludb-server --ui family --port 7687   # open http://127.0.0.1:7687/ui
```

Or open a read-only graph directly in your browser (binds an ephemeral loopback port):

```bash
./target/release/hupaludb ui family
```

### 8. MCP server for AI agents (`hupaludb mcp`)

A built-in Model Context Protocol server exposes `list_databases`, `get_schema`, `query`, `explain`, `bm25_search`, and `hybrid_search` tools (read-only by default; `--allow-writes` adds `execute`). It speaks stdio for local agents and Streamable HTTP at `/mcp` for remote ones:

```bash
cargo build --release -p hupaludb-server --features mcp --bin hupaludb-server
./target/release/hupaludb mcp family                       # stdio JSON-RPC for MCP clients
./target/release/hupaludb-server family --port 7687        # Streamable HTTP at POST /mcp
./target/release/hupaludb-server family --allow-writes     # also expose the execute (write) tool
```

## MQL Syntax Overview

**MQL** (*Millennium Query Language*) is a custom property-graph query language inspired by **Cypher** (ASCII-art node/edge patterns, `MATCH`/`WHERE`/`RETURN`, `INSERT`/`SET`/`DELETE`) with **SPARQL** influences (`?var` variables, `OPTIONAL { ... }`, regular path expressions, and `UNION`).

| Feature | Example |
| :--- | :--- |
| Variables | `(?p :Person)` (variables start with `?`) |
| Fixed nodes / edges | `(N2)`, `("MY NAME")`, `(_n1)`, `(0xFACADE)`, `(f47ac10b-58cc-4372-a567-0e02b2c3d479)`, `-[_e0 :Married]->` |
| Directed edges | `(?a)-[:Father]->(?b)`, `(?b)<-[?e :Married]-(?a)` |
| Optional patterns | `MATCH (?p :Person) OPTIONAL { (?p)-[:WorksAt]->(?c) }` |
| Subquery predicates | `WHERE EXISTS { (?p)-[:Knows]->(?f) }`, `WHERE NOT EXISTS { ... }` |
| Union | `MATCH ... RETURN ?x UNION [ALL] MATCH ... RETURN ?y` |
| Grouping & aggregates | `GROUP BY ?p.city HAVING COUNT(*) > 1 RETURN ?p.city, AVG(?p.age) AS ?avg` |
| Regular path queries | `(?a)=[ANY SHORTEST ?p :Knows+ / :Follows]=>(?b)`, `(?b)<=[(:A \| ^:B){1,3}]=(?a)` |
| Inline properties | `(?p :Person {age: 60, name: "John Senior"})` |
| Filters & expressions | `WHERE ?p.age >= 20 + 30 AND ?p.name IS NOT NULL` |
| Ordering & pagination | `ORDER BY ?p.age DESC LIMIT 10 OFFSET 5` |
| Projections & aliases | `RETURN ?p, ?p.age AS ?age` or `RETURN *` |
| Tensors & vector top-K | `ORDER BY COSINE_DISTANCE(?a.emb, $q) ASC LIMIT 10` |
| Text, BM25 & hybrid search | `CALL BM25_SEARCH("docs_bm25", "graph", 5) YIELD ?object, ?score` |
| Transactional updates | `INSERT (N4 :Person {name: "Ada"})`, `MATCH (?p :Person) SET ?p.age = 31`, `DETACH DELETE ?p` |

See [docs/query_execution.md](docs/query_execution.md) and [docs/search_user_guide.md](docs/search_user_guide.md) for the full query and search manuals.

## Embedded Bindings (Python, Node.js & WebAssembly)

Embedded bindings live under `bindings/` with full read/write parity: database creation (`create` / `open_or_create`), bulk import (`import_file` / `import_stdin` on native; `importQm` / `importQmAndOpen` in WASM), parameterized MQL queries & `Tensor` bindings, lazy `RowStream` iteration with timeouts & cancellation (`timeout_ms`/`CancelToken`/`KeyboardInterrupt` in Python; `timeoutMs`/`AbortSignal`/`CancelToken` in Node & WASM), auto-committed mutations (`execute` for `INSERT`/`SET`/`REMOVE`/`DELETE` and `CREATE`/`DROP` text & BM25 indexes), explicit ACID write transactions (`write_tx()` / `transaction()` / `beginWrite()`), `flush()`, `stats()`, `check_integrity()` / `checkIntegrity()`, and `explain()`.

The Python package additionally ships a stdlib-only remote client (`hupaludb.connect`) and an embedded server (`hupaludb.Server` / `hupaludb.serve`, plus the `hupaludb serve` console script). A separate zero-dependency TypeScript remote client (`@hupaludb/client`, `bindings/client-ts/`) works in Node.js and browsers.

```bash
# Python (PyO3 + maturin, Python >= 3.11) — pip install -e . also installs the `hupaludb` script
maturin develop --manifest-path bindings/python/Cargo.toml
pytest bindings/python/tests

# Node.js / TypeScript (napi-rs, Node >= 18)
cd bindings/node
npm install && npm run build && npm run typecheck && npm test

# TypeScript remote client (@hupaludb/client, fetch-based, Node >= 18 & browsers)
cd bindings/client-ts
npm install && npm run typecheck && npm test
npm run test:browser  # Playwright E2E against a live hupaludb-server

# Browser / WebAssembly (@hupaludb/wasm, Dedicated Web Worker + OPFS, Node >= 20)
cd bindings/wasm
npm install && npm run build:release && npm run typecheck && npm test
npm run test:browser  # Playwright E2E (OPFS persistence, Web Locks, COOP/COEP)

# Admin UI (vanilla TS SPA bundled into the server's `ui` feature)
cd ui
npm install && npm run typecheck && npm run build && npm test  # Playwright E2E
```

### Python examples ([`import_example.py`](bindings/python/examples/import_example.py), [`crud_and_tx_example.py`](bindings/python/examples/crud_and_tx_example.py), [`streaming_and_cancel_example.py`](bindings/python/examples/streaming_and_cancel_example.py))

```python
import hupaludb

# Create a fresh DB, mutate atomically, and query with $params + tensors
with hupaludb.create("my_graph") as db:
    db.execute(
        'INSERT (N1 :Person {name: $name, emb: $emb})',
        {"name": "Ada", "emb": hupaludb.Tensor([1.0, 0.0, 0.0, 0.0])},
    )

    with db.write_tx() as tx:
        tx.execute('INSERT (N2 :Person {name: "Alan"}), (N1)-[:KNOWS]->(N2)')
        print(tx.query("MATCH (?a)-[:KNOWS]->(?b) RETURN ?a.name, ?b.name"))

    print(db.stats())
    print(db.explain("MATCH (?p :Person) RETURN ?p.name", analyze=True))

# Or bulk-import from a .qm file (streamed in 4 MB chunks) or stdin
summary = hupaludb.import_file("integration_tests/family/db.qm", "family")
# summary = hupaludb.import_stdin("my_graph")
```

### Node.js / TypeScript examples ([`import_example.mjs`](bindings/node/examples/import_example.mjs), [`crud_and_tx_example.mjs`](bindings/node/examples/crud_and_tx_example.mjs), [`streaming_and_cancel_example.mjs`](bindings/node/examples/streaming_and_cancel_example.mjs))

```js
import { create, importFileAsync, openOrCreate, Tensor } from "hupaludb";

// Create a fresh DB, run ACID transactions, and inspect stats / EXPLAIN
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
  console.log(db.explain("MATCH (?p :Person) RETURN ?p.name", undefined, { analyze: true }).text);
} finally {
  db.close();
}

// Or bulk-import asynchronously from a .qm file (streamed in 4 MB chunks) or stdin
const summary = await importFileAsync("integration_tests/family/db.qm", "family");
const reopened = openOrCreate("family");
reopened.close();
```

### Browser / WebAssembly example ([`bindings/wasm/README.md`](bindings/wasm/README.md))

```ts
import { openOrCreate, Tensor } from "@hupaludb/wasm";

// Executes off the browser main thread in a Dedicated Web Worker with OPFS persistence
await using db = await openOrCreate("/graphs/my_graph");

await db.execute("INSERT (N1 :Person {name: $name, emb: $emb})", {
  name: "Ada",
  emb: new Tensor([1, 0, 0, 0]),
});

const res = await db.query("MATCH (?p :Person) RETURN ?p.name, ?p.emb");
console.log(res.toObjects());
```

**Decimals** (exact fixed-point, 4 fractional digits): Python returns `decimal.Decimal` and accepts it as a parameter (extra digits rounded half-to-even); Node.js and WASM return the exact decimal string (e.g. `"19.99"`), since JavaScript has no decimal type.

## Storage Layout, Backups & Beta Status

### On-disk folder layout & safe backups

A HupaluDB database is stored as a self-contained folder containing:

- `graph.db` — primary paged storage file (catalog header, 14 graph B+Trees, external string store, free list, text & BM25 indexes).
- `graph.db-journal` — transient rollback journal present only during active write transactions or before crash recovery.
- `tensor_k<id>_<type>_{node,edge}.{vec,meta}` (such as `tensor_k5_f32x3_node.vec`) — sidecar files created automatically when tensor properties are stored.

To back up or move a database safely, close any open write handles (ensuring no `graph.db-journal` remains) and copy the **entire graph folder** together so `graph.db` and any tensor sidecars stay consistent. You can verify a copy at any time with `hupaludb inspect --check <folder>`.

### Beta status & known limitations (`0.1.0`)

- **Concurrency model:** Single-writer / multi-reader coordinated via OS file locks (exclusive lock for read-write, shared lock for read-only). Cross-process MVCC snapshot isolation is not implemented.
- **Vector search:** `0.1.0` uses exact multi-threaded vector scans (`TensorTopKScan`); on-disk ANN indexes (HNSW / IVF) are planned post-beta.
- **On-disk format:** Page 0 stores format version `1.0.0` and refuses to open incompatible versions silently. Format changes may still occur before `1.0`, in which case databases will need to be re-imported.

## Testing

### Rust unit & crate tests

```bash
# Run all Rust tests
cargo test

# Run a targeted test suite
cargo test --test parser_test
cargo test --test optimizer_test
cargo test --test query_test

# Run the repeatable engine benchmark suite (B+Tree seek, Leapfrog, ranges, BM25, dense & hybrid)
cargo bench --bench engine_bench
cargo bench --bench engine_bench -- --scale 20000 --iters 20 --filter hybrid

# Exact vector top-k scans (100,000 x 768 by default)
cargo bench --bench tensor_scan_bench
```

### Server, remote clients, Admin UI & MCP

```bash
# HTTP server crate (core API, CLI serve, wire-codec conformance)
cargo build --bin hupaludb && cargo test -p hupaludb-server

# Optional features: Admin UI (`ui`) and MCP (`mcp`)
cargo test -p hupaludb-server --features mcp --test mcp_test
(cd ui && npm install && npm run build && npm test)          # needs the ui-feature server binary

# Remote clients (each spawns a live hupaludb-server)
pytest bindings/python/tests                                  # includes test_client.py
(cd bindings/client-ts && npm install && npm test)            # Node + golden-fixture conformance
```

The `ui` and `mcp` features are opt-in at compile time; default `cargo test -p hupaludb-server` builds neither and stays green. See each package's README and [docs/server_and_client_plan.md](docs/server_and_client_plan.md) for details.

### End-to-end MQL integration tests

The integration test suite imports each dataset under `integration_tests/<dataset>/db.qm` (requiring at least 20 nodes and 20 edges per dataset), executes positive queries against `results/*.csv`, and verifies negative queries in `errors/` fail cleanly without panicking.

```bash
# Linux / macOS / Git Bash
./scripts/run-tests.sh

# Windows (cmd / PowerShell)
scripts\run-tests.cmd
```

Useful runner flags:

- `--release` — build and test with release binaries
- `--no-build` — skip `cargo build` when binaries are already up to date
- `--failures-only` / `-q` — suppress `PASS` lines and show only failures plus summary
- `--no-color` — disable ANSI colors
- `--keep-dbs` — keep generated `.db` files under `target/integration_dbs/`
- `-j, --jobs <N>` — maximum number of datasets to run in parallel (defaults to CPU cores)
- `[FILTER]` — run only datasets or query paths matching a substring (e.g., `scripts\run-tests.cmd family`)

## Repository Structure

```text
hupaludb/
├── .github/workflows/    # GitHub Actions CI and Release workflows (CLI, crates.io, PyPI, npm)
├── src/
│   ├── storage/          # File I/O, BufferManager, PageGuard, B+Trees, Trie, BM25, Tensor store
│   ├── catalog/          # GraphCatalog, IDs, values, strings, stats, bulk importer
│   ├── query/            # MQL lexer/parser, logical AST, join optimizer, physical iterators
│   ├── cli/              # Unified `hupaludb` CLI subcommands (import, query, inspect, serve, ui, mcp)
│   └── main.rs           # `hupaludb` CLI entrypoint
├── server/               # Optional HTTP/JSON + NDJSON server crate & `hupaludb-server` binary (ui/mcp features)
├── ui/                   # Embedded Admin UI SPA (vanilla TS, bundled into the server `ui` feature)
├── bindings/
│   ├── python/           # Python embedded bindings + remote client + embedded server (PyO3 / maturin)
│   ├── node/             # Node.js / TypeScript embedded bindings (napi-rs)
│   ├── client-ts/        # @hupaludb/client remote client (fetch-based, Node & browsers)
│   └── wasm/             # Browser / WebAssembly bindings (wasm-bindgen, Dedicated Worker + OPFS)
├── examples/             # Standalone examples (e.g., test_bpt)
├── tests/                # Rust unit and subsystem integration tests
├── integration_tests/    # End-to-end Quad Model datasets, MQL queries, and expected CSVs
├── scripts/              # Parallel Rust integration test runner + shell wrappers (run-tests.sh, run-tests.cmd)
└── docs/                 # Architecture, search, and query execution documentation
```

## Documentation

| Document | Description |
| :--- | :--- |
| [docs/architecture.md](docs/architecture.md) | Buffer manager, clock eviction, rollback journal hooks, free-page reuse, and B+Tree internals |
| [docs/storage.md](docs/storage.md) | Single-file 4 KB page types, IDs, order-preserving value encodings, and B+Tree index catalog |
| [docs/catalog_architecture.md](docs/catalog_architecture.md) | Catalog header layout, string storage, dictionaries, secondary index registry, and statistics |
| [docs/transactions_and_updates.md](docs/transactions_and_updates.md) | Page-level rollback journal, crash recovery, MQL updates, secondary index hooks, and embedded `Database` API |
| [docs/import_architecture.md](docs/import_architecture.md) | Quad Model ingestion and bottom-up B+Tree bulk loader |
| [docs/query_execution.md](docs/query_execution.md) | MQL query pipeline, CLI guide, and supported syntax |
| [docs/expressions.md](docs/expressions.md) | MQL expression grammar, operators, type semantics, and built-in functions |
| [docs/leapfrog_triejoin.md](docs/leapfrog_triejoin.md) | Leapfrog Triejoin (WCOJ) architecture, MillenniumDB comparison, and correctness proof |
| [docs/search_architecture.md](docs/search_architecture.md) | Paged Trie text index, BM25 sparse index, Tensor sidecar store, and Hybrid Search internals |
| [docs/search_user_guide.md](docs/search_user_guide.md) | End-to-end guide for `CREATE TEXT/BM25 INDEX`, `CALL TEXT_SEARCH` / `BM25_SEARCH` / `HYBRID_SEARCH`, and vector top-K |
| [docs/roadmap_pending.md](docs/roadmap_pending.md) | Completed milestones, pending roadmap, and deferred optimizer/engine refinements |
| [docs/server_and_client_plan.md](docs/server_and_client_plan.md) | HTTP server, scoped tokens, multi-graph management, snapshots, clients, Admin UI, and MCP roadmap |

## License

This project is licensed under the GNU General Public License v2.0 (`GPL-2.0-only`). See [LICENSE](LICENSE) for details.
