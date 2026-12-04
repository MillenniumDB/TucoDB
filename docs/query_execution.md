# Query Execution Guide & Terminal Manual

This document provides instructions on how to import graph data, inspect it, and execute MQL queries in the terminal using the `rust-db` query engine and interactive shell.

---

## 1. Query Engine Architecture

The query engine translates declarative MQL query strings into physical B+Tree index scan iterators through a four-stage pipeline:

```text
[ Query String (MQL) ]
               │
               ▼
   [ Lexer & Pratt Parser ]
     - Tokenizer with compound edge arrows (->, <-, -[, ]->, <-[, ]-)
     - Variables prefixed with `?` (e.g. `?p`); bare identifiers resolve to fixed nodes/edges
     - Pratt precedence expression parser (logic, arithmetic, comparisons)
     - Recursive descent clause parser (MATCH, WHERE, ORDER BY, RETURN)
               │
               ▼
      [ Logical Plan: Op ]
     - BasicGraphPattern (NodeLabels, Edges, Properties, DisjointVars)
     - Op::Where, Op::OrderBy, Op::Return
               │
               ▼
   [ Greedy Cost-Based Optimizer ]
     - Heuristic cardinality and cost estimations
     - Dynamic join ordering (NodeLabelPlan, EdgePlan, IndexScan, etc.)
     - Lazy property binding (PropertyRequest & AssignProperties)
               │
               ▼
     [ Physical Plan: BindingIter ]
     - BGPIter, Filter, OrderBy, Slice, DistinctHash, ExprEvaluator
               │
               ▼
   [ Terminal Runner / ASCII Table Output + Total Execution Time (ms) ]
```

---

## 2. Step-by-Step Terminal Instructions

### Step 1: Import Graph Data into a Database File

The engine operates on database files (`.db`) created by the bottom-up bulk importer.

To import the sample dataset `db.graph` into `test.db`:

```bash
cargo run --bin bulk_import -- db.graph test.db
```

**Expected Output:**
```text
Starting bulk import...
  Input:  db.graph
  Output: test.db
File read in 0.00s (184 bytes)
Import completed successfully in 0.00s!
Summary:
  Nodes imported:        3
  Edges imported:        3
  Node label tuples:     3
  Node property tuples:  6
  Edge property tuples:  2
  Total pages written:   30 (120 KB)
```

---

### Step 2: Inspect Database Contents & Statistics (Optional)

You can verify the imported database file, its dictionary tables, and raw B+Tree contents:

```bash
cargo run --bin inspect_db -- test.db
```

---

### Step 3: Run Queries from the Terminal

The `query` CLI tool ([`src/bin/query.rs`](../src/bin/query.rs)) measures the **complete end-to-end execution time** in milliseconds (from parsing through finishing printing and flushing the output table), with 3 decimal places (e.g. `0.241 ms`).

#### Option A: Single Query Execution

Pass the database path followed by the MQL query string enclosed in quotes.

##### 1. Simple Node Scan with Properties
Scan all nodes with label `:Person` and retrieve their `name` and `age`:

```bash
cargo run --bin query -- test.db "MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age"
```

**Output:**
```text
+--------+---------------+--------+
| ?p     | ?p.name       | ?p.age |
+========+===============+========+
| N1 (0) | "John Doe"    | 10     |
| N2 (1) | "John Senior" | 60     |
| N3 (2) | "Jane Doe"    | 50     |
+--------+---------------+--------+
(3 rows in 0.312 ms)
```

##### 2. Edge Traversal (Join)
Find all people connected by the directed relationship `-[?e :Married]->`:

```bash
cargo run --bin query -- test.db "MATCH (?husband :Person)-[?e :Married]->(?wife :Person) RETURN ?husband, ?wife, ?e"
```

**Output:**
```text
+----------+--------+---------+
| ?husband | ?wife  | ?e      |
+==========+========+=========+
| N2 (1)   | N3 (2) | Edge(0) |
+----------+--------+---------+
(1 row in 0.285 ms)
```

##### 3. Fixed Node & Edge Identifiers (Identifiers without `?`)
In MQL, an identifier without `?` is treated as a fixed node name (e.g., `N2`) or fixed edge identifier (e.g., `_e0`):

```bash
cargo run --bin query -- test.db "MATCH (N2)-[?e :Married]->(?w :Person) RETURN ?w, ?w.name, ?e"
```

**Output:**
```text
+--------+------------+---------+
| ?w     | ?w.name    | ?e      |
+========+============+=========+
| N3 (2) | "Jane Doe" | Edge(0) |
+--------+------------+---------+
(1 row in 0.194 ms)
```

##### 4. Filtering with `WHERE` & Arithmetic
Filter nodes using arithmetic expressions, comparisons, and boolean logic:

```bash
cargo run --bin query -- test.db "MATCH (?p :Person) WHERE ?p.age >= 20 + 30 RETURN ?p, ?p.name, ?p.age"
```

**Output:**
```text
+--------+---------------+--------+
| ?p     | ?p.name       | ?p.age |
+========+===============+========+
| N2 (1) | "John Senior" | 60     |
| N3 (2) | "Jane Doe"    | 50     |
+--------+---------------+--------+
(2 rows in 0.365 ms)
```

##### 5. Sorting & Pagination (`ORDER BY`, `LIMIT`, `OFFSET`)
Sort results descending by age and limit output rows with variable aliases (`AS ?alias`):

```bash
cargo run --bin query -- test.db "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN ?p, ?p.name AS ?name, ?p.age AS ?age LIMIT 2"
```

**Output:**
```text
+--------+---------------+------+
| ?p     | ?name         | ?age |
+========+===============+======+
| N2 (1) | "John Senior" | 60   |
| N3 (2) | "Jane Doe"    | 50   |
+--------+---------------+------+
(2 rows in 0.390 ms)
```

##### 6. Multi-Pattern Triangle Join
Join multiple linear patterns separated by commas (Marriage + Father + Mother):

```bash
cargo run --bin query -- test.db "MATCH (?h :Person)-[:Married]->(?w :Person), (?h)-[:Father]->(?c :Person), (?w)-[:Mother]->(?c) RETURN ?h, ?w, ?c"
```

**Output:**
```text
+--------+--------+--------+
| ?h     | ?w     | ?c     |
+========+========+========+
| N2 (1) | N3 (2) | N1 (0) |
+--------+--------+--------+
(1 row in 0.431 ms)
```

##### 7. Incoming Edge Pattern
Directed edges can also point inwards using incoming arrow syntax `<-[...]-`:

```bash
cargo run --bin query -- test.db "MATCH (?c :Person)<-[:Father]-(?h :Person) RETURN ?c, ?h"
```

##### 8. Node Properties in Pattern
Filter nodes directly inside the pattern definition:

```bash
cargo run --bin query -- test.db "MATCH (?n :Person {name: \"John Senior\"}) RETURN ?n, ?n.age"
```

##### 9. Query Plans & Profiling (`EXPLAIN` / `EXPLAIN ANALYZE`)
Prefix any query with `EXPLAIN` to inspect the logical and physical plans without executing them, or `EXPLAIN ANALYZE` to execute the query and print phase timings (parser, optimizer, execution), per-operator execution counters (`results`, `begin`, `next`, `self`/`total` time, selectivity, cardinality estimates), and buffer pool I/O statistics:

```bash
cargo run --bin query -- test.db "EXPLAIN MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age"
cargo run --bin query -- test.db "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age"
```

---

#### Option B: Interactive Query Shell (REPL)

To launch an interactive query shell session, run the `query` binary with only the database path:

```bash
cargo run --bin query -- test.db
```

You can now type queries interactively at the `rust-db>` prompt (for release-level timings, run with `cargo run --release --bin query -- test.db`):

```text
========================================================
 rust-db MQL Shell
 Connected to database: test.db
 Type your query and press Enter.
 Type 'exit' or 'quit' to leave.
========================================================

rust-db> MATCH (?p :Person) WHERE ?p.age < 50 RETURN ?p, ?p.name, ?p.age
+--------+------------+--------+
| ?p     | ?p.name    | ?p.age |
+========+============+========+
| N1 (0) | "John Doe" | 10     |
+--------+------------+--------+
(1 row in 0.210 ms)

rust-db> exit
Goodbye!
```

---

## 3. Supported MQL Query Syntax

| Feature | Syntax Example | Notes |
| :--- | :--- | :--- |
| **Variables** | `(?p :Person)` | Variables **must** start with `?` |
| **Fixed Nodes** | `(N2)`, `("N2")`, `(_n1)`, `(0xFACADE)`, `(f47ac10b-58cc-4372-a567-0e02b2c3d479)` | Fixed `NodeName`s (String, `uint64`, HEX, or UUID) resolve via the catalog `name_node` index |
| **Fixed Edges** | `-[_e0 :Married]->` | `_e<id>` resolves to a fixed edge ID |
| **Node Labels** | `(:Person)` or `(?p :Person :Employee)` | Single or multiple label assertions |
| **Outgoing Edges** | `(?a)-[:Rel]->(?b)`, `(?a)->(?b)`, `(?a)-[?e :Rel]->(?b)` | Anonymous or named edge variables and labels |
| **Incoming Edges** | `(?b)<-[:Rel]-(?a)`, `(?b)<-(?a)`, `(?b)<-[?e :Rel]-(?a)` | Re-orients directed graph lookups |
| **Pattern Properties** | `(?p :Person {age: 30, name: "Alice"})` | Inline literal property match |
| **Expressions** | `?p.age >= 20 + 30`, `NOT (?p.flag == true)` | Full Pratt operator precedence climbing (see [`docs/expressions.md`](expressions.md)) |
| **Null Checks** | `?p.email IS NULL`, `?p.email IS NOT NULL` | Null testing |
| **Order By** | `ORDER BY ?p.age DESC, ?p.name ASC` | Placed before `RETURN` |
| **Pagination** | `LIMIT 10 OFFSET 5` | Slicing without full materialization |
| **Return Aliasing**| `RETURN ?p.age AS ?age, ?p.name AS ?name` | Column renaming with `?` alias |
| **Wildcard Return**| `RETURN *` | Projects all named query variables, referenced properties (`?var.key`), `LABELS(?var)` (`?.LABELS(?var)`), and `PROPERTIES(?var)` (`?.PROPERTIES(?var)`), excluding anonymous variables |
| **Explain Plan** | `EXPLAIN MATCH ...` | Prints logical & physical plans with optimizer estimates without executing the query |
| **Explain Analyze** | `EXPLAIN ANALYZE MATCH ...` | Executes the query and prints logical & physical plans with phase timings, per-operator stats, and buffer pool I/O |
| **Query Parameters** | `WHERE ?p.age >= $min_age LIMIT $lim` | Bound via `Params` in the embedded `Database` API (`$param` works in expressions, inline properties, `LIMIT`/`OFFSET`, `INSERT`, and `SET`) |
| **Insert** | `INSERT (N1 :Person {name: "Alice"}), (N1)-[:Knows]->(:Person)` | Get-or-create for named nodes; auto-generated `_n<id>` for anonymous nodes. Also works after `MATCH` |
| **Set / Remove** | `MATCH (?p :Person) SET ?p.age = ?p.age + 1, ?p :Verified REMOVE ?p.tmp` | Single-valued overwrite (`SET ?p.k = NULL` removes property); Halloween-safe eager execution |
| **Delete / Detach Delete** | `MATCH (?p :Person) DETACH DELETE ?p` | `DELETE` fails if incident edges exist; `DETACH DELETE` cascades to all incident edges (including self-loops) |

See [docs/transactions_and_updates.md](transactions_and_updates.md) for full MQL update semantics, ACID write transactions (`WriteTransaction`), rollback journal recovery, and the embedded `Database` API.

---

## 4. Running the Automated Test Suite

To verify the parser, optimizer, and physical execution engine across all unit and integration tests:

```bash
# Run parser integration tests
cargo test --test parser_test

# Run optimizer tests
cargo test --test optimizer_test

# Run all workspace tests
cargo test
```
