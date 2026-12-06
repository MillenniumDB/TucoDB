# rust-db

A single-file property graph database engine written in Rust (edition 2024) with bottom-up B+Tree bulk importing and an MQL query engine.

## Features

- **Single-file paged storage & ACID transactions** — 4 KB pages managed by a thread-safe `BufferManager` with Clock page replacement, RAII `PageGuard` pinning, OS file locking, unified free-page reclamation (`OFFSET_GC_PAGE`), and a page-level rollback journal (`<db>-journal`) with automatic crash recovery.
- **Compressed B+Trees & extensible catalog** — Fixed-width `Record<N>` B+Trees with byte-level prefix compression, order-preserving numeric key encoding, linked leaf range iterators across 14 property-graph indexes, and a persistent secondary-index registry + `SecondaryIndex` mutation hooks.
- **Fast bottom-up bulk importer** — Ingests Quad Model (`.qm`) graph files into a compact `.db` file without random page splits.
- **MQL query & update engine** — Lexer & Pratt expression parser, logical rewriter (`TopK` fusion, numeric range pushdown, `SemiJoin`/`AntiJoin`, `HashJoin`), worst-case optimal Leapfrog Triejoin (`BptIter::seek()`) with greedy join-order fallback, and pull-based physical iterators supporting `MATCH`, `OPTIONAL { ... }`, `EXISTS` / `NOT EXISTS`, `UNION [ALL]`, `GROUP BY` / `HAVING` / aggregates, MillenniumDB MQL regular path queries (`=[...]=>(?b)` with Bidirectional BFS & `ALL SHORTEST`), `WHERE`, `ORDER BY`, `RETURN`, `DISTINCT`, `LIMIT`, `OFFSET`, `$param` query parameters, `EXPLAIN [ANALYZE]`, and transactional `INSERT`, `SET`, `REMOVE`, `DELETE`, and `DETACH DELETE`.
- **Embedded Rust API & unified CLI** — `Database` / `WriteTransaction` / `RowStream` embedded facade with thread-safe cancellation, plus the `rust-db` CLI (`import`, `query`, `inspect`).

## Prerequisites

- Rust toolchain supporting **edition 2024** (`rustc` / `cargo`)
- On Windows, **Git Bash** (included with Git for Windows) to run the integration test script `scripts/run-tests.cmd`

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

### 2. Inspect the database

View catalog statistics, label/property dictionaries, and index contents:

```bash
cargo run --release -- inspect family
```

### 3. Run MQL queries

Run a single query from the command line:

```bash
cargo run --release -- query family "MATCH (?p :Person) WHERE ?p.age >= 50 ORDER BY ?p.age DESC RETURN ?p, ?p.name AS ?name, ?p.age AS ?age"
```

Run a query from a file with CSV output:

```bash
cargo run --release -- query --csv --file integration_tests/family/queries/ordering/persons_by_age_desc.ordered.mql family
```

Or launch the interactive MQL shell by omitting the query argument:

```bash
cargo run --release -- query family
```

Type `exit` or `quit` to leave the shell.

## MQL Syntax Overview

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

See [docs/query_execution.md](docs/query_execution.md) for the full query manual and pipeline details.

## Testing

### Rust unit & crate tests

```bash
# Run all Rust tests
cargo test

# Run a targeted test suite
cargo test --test parser_test
cargo test --test optimizer_test
cargo test --test query_test
```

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
- `[FILTER]` — run only datasets or query paths matching a substring (e.g., `scripts\run-tests.cmd family`)

## Repository Structure

```text
rust-db/
├── src/
│   ├── storage/          # File I/O, BufferManager, PageGuard, compressed B+Trees
│   ├── catalog/          # GraphCatalog, IDs, values, strings, stats, bulk importer
│   ├── query/            # MQL lexer/parser, logical AST, join optimizer, physical iterators
│   ├── cli/              # Unified `rust-db` CLI subcommands (import, query, inspect)
│   └── main.rs           # `rust-db` CLI entrypoint
├── examples/             # Standalone examples (e.g., test_bpt)
├── tests/                # Rust unit and subsystem integration tests
├── integration_tests/    # End-to-end Quad Model datasets, MQL queries, and expected CSVs
├── scripts/              # Integration test runners (run-tests.sh, run-tests.cmd)
└── docs/                 # Architecture and design documentation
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
| [docs/leapfrog_triejoin.md](docs/leapfrog_triejoin.md) | Leapfrog Triejoin (WCOJ) architecture, MillenniumDB comparison, and correctness proof |
| [docs/roadmap_pending.md](docs/roadmap_pending.md) | Pending Phases 3–4 roadmap, deferred polish items, and resume guide |
