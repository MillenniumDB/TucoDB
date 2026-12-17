# Query Execution Guide & Terminal Manual

This document provides instructions on how to import graph data, inspect it, and execute MQL queries in the terminal using the `hupaludb` query engine and interactive shell.

---

## 1. Query Engine Architecture

The query engine translates declarative MQL query strings into physical B+Tree index scan and graph traversal iterators through a five-stage pipeline:

```text
[ Query String (MQL) ]
               │
               ▼
   [ Lexer & Pratt Parser ]
     - Tokenizer with directed edge arrows (->, <-, -[, ]->, <-[, ]-)
       and RPQ path arrows (=[, ]=>, <=[, ]=)
     - Variables prefixed with `?` (e.g. `?p`); bare identifiers resolve to fixed nodes/edges
     - Pratt precedence expression parser (logic, arithmetic, comparisons, aggregates, EXISTS)
     - Recursive descent clause parser (MATCH, OPTIONAL { ... }, WHERE, GROUP BY, HAVING,
       ORDER BY, RETURN, UNION [ALL], LIMIT/OFFSET, and updates)
               │
               ▼
      [ Logical Plan: Op ]
     - BasicGraphPattern (NodeLabels, Edges, Properties, PropertyRanges, Paths, DisjointVars)
     - Op::Where, Op::Optional, Op::SemiJoin, Op::AntiJoin, Op::HashJoin, Op::Union,
       Op::GroupBy, Op::Having, Op::OrderBy, Op::TopK, Op::Return
               │
               ▼
      [ Logical Rewriter ]
     - OrderBy + Limit/Offset (incl. projected DISTINCT) -> bounded Op::TopK
     - Numeric, DateTime, & String WHERE range bounds (>=, >, <=, <) -> indexed PropertyRange
       scans, keeping the filter. Besides the bound's own family, values of other types compare
       by type rank, so a lower-only bound also scans every higher-ranked type and an upper-only
       bound every lower-ranked one, as whole-type ranges (EXPLAIN shows them as e.g.
       `[Bool..Dict]`). For an already-bound node/edge, one scan covers all ranges (one seek
       per row, since an entity has one value per key).
     - WHERE `?x.k == constant` (literal or $param; number, string, bool, DateTime) -> property
       equality patterns, like inline `{k: v}`, keeping the filter. A number matches every equal
       stored encoding (Int/Double/Decimal); encodings the key never holds are pruned at plan
       time, so single-type keys keep one B+Tree seek, and mixed-type keys merge 2-3 sorted
       lookups (UnionTrieIter in Leapfrog, PropertyEqualityScan in the greedy plan)
     - Top-level EXISTS / NOT EXISTS -> Op::SemiJoin / Op::AntiJoin
     - Disconnected 2-component BGP + WHERE equi-join -> Op::HashJoin. Each side is planned
       independently of the other, but both are correlated with variables bound outside the
       join (by an enclosing OPTIONAL / EXISTS / NOT EXISTS): the build side runs on the outer
       row and uses them as inputs (rebuilt per outer row) instead of re-enumerating them.
       Rows match when every key pair is `==` (null == null; NaN matches nothing). The table
       is keyed by a coarse hash key (every number as its nearest f64, so all `==`-equal
       numbers share a bucket even where `==` is not transitive), and each candidate in the
       bucket is confirmed with `==`
               │
               ▼
   [ Physical Optimizer (WCOJ + Greedy Fallback) ]
     - LeapfrogOptimizer: prefers worst-case optimal Leapfrog Triejoin across all 14 B+Trees
       using BptIter::seek() whenever valid permutations cover the BGP
     - GreedyOptimizer: cost-based left-deep IndexNestedLoopJoin fallback (for range scans,
       RPQs, single-relation scans, or uncovered patterns)
     - OrderedPropertyScan: elides OrderBy/TopK via forward/reverse key_value_node B+Tree scans
     - Lazy property binding (PropertyRequest & AssignProperties)
               │
               ▼
     [ Physical Plan: BindingIter / BindingIdIter ]
     - BGPIter (LeapfrogJoin / IndexNestedLoopJoinId / IndexScan / UnionBindingIdIter / PathBfsEnum / PathBfsCheck / PathAllShortestEnum / PathAllShortestCheck / PathShortestKWalks / PathShortestKGroupsWalks / Path{Trails,Simple,Acyclic}{Enum,Check} / UnfixedComposite)
     - IndexLeftOuterJoin, SemiAntiJoin, HashJoin, UnionIter, HashGroupBy,
       Filter, OrderBy, TopK, OrderedPropertyScan, Slice, DistinctHash, ExprEvaluator
               │
               ▼
   [ Terminal Runner / Embedded RowStream + Total Execution Time (ms) ]
```

---

## 2. Step-by-Step Terminal Instructions

### Step 1: Import Graph Data into a Graph Folder

The engine operates on graph folders (containing `graph.db` and any sibling sidecar files) created by the bottom-up bulk importer.

To import the sample dataset `db.graph` into `test_graph`:

```bash
cargo run -- import db.graph test_graph
```

**Expected Output:**
```text
Starting bulk import...
  Input:  db.graph
  Output: test_graph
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
cargo run -- inspect test_graph
```

To check the file's structure instead (every B+tree, paired trees, statistics, page ownership and the free list, text and BM25 document frequencies), pass `--check`. It prints `OK` or one `PROBLEM:` line per finding, and exits with status 1 if there is any:

```bash
cargo run -- inspect --check test_graph
```

The same check is available from Rust as `Database::check_integrity()`, which returns the list of problems.

---

### Step 3: Run Queries from the Terminal

The `hupaludb query` subcommand ([`src/cli/query.rs`](../src/cli/query.rs)) measures the **complete end-to-end execution time** in milliseconds (from parsing through finishing printing and flushing the output table), with 3 decimal places (e.g. `0.241 ms`).

#### Option A: Single Query Execution

Pass the database path followed by the MQL query string enclosed in quotes.

##### 1. Simple Node Scan with Properties
Scan all nodes with label `:Person` and retrieve their `name` and `age`:

```bash
cargo run -- query test_graph "MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age"
```

**Output:**
```text
+----+---------------+--------+
| ?p | ?p.name       | ?p.age |
+====+===============+========+
| N1 | "John Doe"    | 10     |
| N2 | "John Senior" | 60     |
| N3 | "Jane Doe"    | 50     |
+----+---------------+--------+
(3 rows in 0.312 ms)
```

##### 2. Edge Traversal (Join)
Find all people connected by the directed relationship `-[?e :Married]->`:

```bash
cargo run -- query test_graph "MATCH (?husband :Person)-[?e :Married]->(?wife :Person) RETURN ?husband, ?wife, ?e"
```

**Output:**
```text
+----------+-------+-----+
| ?husband | ?wife | ?e  |
+==========+=======+=====+
| N2       | N3    | _e0 |
+----------+-------+-----+
(1 row in 0.285 ms)
```

##### 3. Fixed Node & Edge Identifiers (Identifiers without `?`)
In MQL, an identifier without `?` is treated as a fixed node name (e.g., `N2`) or fixed edge identifier (e.g., `_e0`):

```bash
cargo run -- query test_graph "MATCH (N2)-[?e :Married]->(?w :Person) RETURN ?w, ?w.name, ?e"
```

**Output:**
```text
+----+------------+-----+
| ?w | ?w.name    | ?e  |
+====+============+=====+
| N3 | "Jane Doe" | _e0 |
+----+------------+-----+
(1 row in 0.194 ms)
```

##### 4. Filtering with `WHERE` & Arithmetic
Filter nodes using arithmetic expressions, comparisons, and boolean logic:

```bash
cargo run -- query test_graph "MATCH (?p :Person) WHERE ?p.age >= 20 + 30 RETURN ?p, ?p.name, ?p.age"
```

**Output:**
```text
+----+---------------+--------+
| ?p | ?p.name       | ?p.age |
+====+===============+========+
| N2 | "John Senior" | 60     |
| N3 | "Jane Doe"    | 50     |
+----+---------------+--------+
(2 rows in 0.365 ms)
```

##### 5. Sorting & Pagination (`ORDER BY`, `LIMIT`, `OFFSET`)
Sort results descending by age and limit output rows with variable aliases (`AS ?alias`):

```bash
cargo run -- query test_graph "MATCH (?p :Person) ORDER BY ?p.age DESC RETURN ?p, ?p.name AS ?name, ?p.age AS ?age LIMIT 2"
```

**Output:**
```text
+----+---------------+------+
| ?p | ?name         | ?age |
+====+===============+======+
| N2 | "John Senior" | 60   |
| N3 | "Jane Doe"    | 50   |
+----+---------------+------+
(2 rows in 0.390 ms)
```

##### 6. Multi-Pattern Triangle Join
Join multiple linear patterns separated by commas (Marriage + Father + Mother):

```bash
cargo run -- query test_graph "MATCH (?h :Person)-[:Married]->(?w :Person), (?h)-[:Father]->(?c :Person), (?w)-[:Mother]->(?c) RETURN ?h, ?w, ?c"
```

**Output:**
```text
+----+----+----+
| ?h | ?w | ?c |
+====+====+====+
| N2 | N3 | N1 |
+----+----+----+
(1 row in 0.431 ms)
```

##### 7. Incoming Edge Pattern
Directed edges can also point inwards using incoming arrow syntax `<-[...]-`:

```bash
cargo run -- query test_graph "MATCH (?c :Person)<-[:Father]-(?h :Person) RETURN ?c, ?h"
```

##### 8. Node Properties in Pattern
Filter nodes directly inside the pattern definition:

```bash
cargo run -- query test_graph "MATCH (?n :Person {name: \"John Senior\"}) RETURN ?n, ?n.age"
```

##### 9. Query Plans & Profiling (`EXPLAIN` / `EXPLAIN ANALYZE`)
Prefix any query with `EXPLAIN` to inspect the logical and physical plans without executing them, or `EXPLAIN ANALYZE` to execute the query and print phase timings (parser, optimizer, execution), per-operator execution counters (`results`, `begin`, `next`, `self`/`total` time, selectivity, cardinality estimates), and buffer pool I/O statistics:

```bash
cargo run -- query test_graph "EXPLAIN MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age"
cargo run -- query test_graph "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age"
```

---

#### Option B: Interactive Query Shell (REPL)

To launch an interactive query shell session, run `hupaludb query` with only the graph folder path:

```bash
cargo run -- query test_graph
```

You can now type queries interactively at the `hupaludb>` prompt (for release-level timings, run with `cargo run --release -- query test_graph`):

```text
========================================================
 hupaludb MQL Shell
 Connected to database: test_graph/graph.db
 Type your query and press Enter.
 Type 'exit' or 'quit' to leave.
========================================================

hupaludb> MATCH (?p :Person) WHERE ?p.age < 50 RETURN ?p, ?p.name, ?p.age
+----+------------+--------+
| ?p | ?p.name    | ?p.age |
+====+============+========+
| N1 | "John Doe" | 10     |
+----+------------+--------+
(1 row in 0.210 ms)

hupaludb> exit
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
| **Pattern Properties** | `(?p :Person {age: 30, name: "Alice"})` | Inline literal or `$param` property match |
| **Optional Patterns** | `MATCH (?p :Person) OPTIONAL { (?p)-[:WorksAt]->(?c) WHERE ?c.active == true }` | MillenniumDB MQL `OPTIONAL { ... }` (supports nested & sibling blocks; unmatched variables bind to `NULL`) |
| **Subquery Predicates** | `WHERE EXISTS { (?p)-[:Knows]->(?f) }` / `WHERE NOT EXISTS { ... }` | Top-level predicates rewrite to `SemiJoin` / `AntiJoin`; nested occurrences evaluate via `ExistsExpr` |
| **Union** | `MATCH ... RETURN ?x UNION [ALL] MATCH ... RETURN ?y` | `UNION` deduplicates rows; `UNION ALL` preserves duplicates (branches must match column counts) |
| **Grouping & Aggregates** | `GROUP BY ?p.city HAVING ?cnt > 2 RETURN ?p.city, COUNT(*) AS ?cnt, SUM(?p.age) AS ?s, COLLECT(DISTINCT ?p.tag)` | Supports `COUNT(*)`, `COUNT(DISTINCT *)`, `COUNT([DISTINCT] expr)`, `SUM`, `AVG`, `MIN`, `MAX`, `COLLECT([DISTINCT] expr)`, implicit global aggregation (including empty-input 1-row semantics), `Op::Having` with `RETURN` aliases, grouped-entity property access, and strict post-group variable validation |
| **Regular Path Queries (RPQs)** | `(?a)=[:Knows*]=>(?b)`, `(?b)<=[ :Knows+ / :Follows ]=(?a)`, `(?a)=[ALL SHORTEST ?p (:A \| ^:B){1,3}]=>(?b)` | MillenniumDB MQL path syntax supporting `ANY`, `ANY SHORTEST` (Bidirectional BFS when both endpoints are bound), `ALL SHORTEST`, optional path variable `?p` (`Value::List` of nodes), alternation `\|`, sequence `/`, inverse `^:Label`, and quantifiers `*`, `+`, `?`, `{m}`, `{m,}`, `{m,n}` |
| **Expressions** | `?p.age >= 20 + 30`, `NOT (?p.flag == true)` | Full Pratt operator precedence climbing (see [`docs/expressions.md`](expressions.md)) |
| **Null Checks** | `?p.email IS NULL`, `?p.email IS NOT NULL` | Null testing |
| **Order By & TopK** | `ORDER BY ?p.age DESC, ?p.name ASC` | Placed before `RETURN` (also accepted after `RETURN`); full sorts use a flat `Value` arena with LSB radix sort (homogeneous `Int`/`Double`/`DateTime`) and 8-byte string prefix sort; fused with `LIMIT`/`OFFSET` (and projected `DISTINCT`) into adaptive `TopK` (linear scan for `K=1`, 4-ary max-heap for `K <= 1024`, chunked Quickselect for large `K`); single-node property orders elide sorting via `OrderedPropertyScan` (`BptIter` / `BptRevIter`). Whether its index order can be used is decided at `begin()` (one order-preserving value type, no NaN, `ASC` only when every node has the key); otherwise it runs its `TopK`/`OrderBy` fallback. `EXPLAIN` always shows that fallback as the scan's child, and `EXPLAIN ANALYZE` says which path ran (`used: index order` or `used: fallback (<reason>)`) and gives the fallback its own statistics |
| **Pagination** | `LIMIT 10 OFFSET 5` | Slicing without full materialization |
| **Return Aliasing**| `RETURN ?p.age AS ?age, ?p.name AS ?name` | Column renaming with `?` alias |
| **Wildcard Return**| `RETURN *` | Projects all named query variables, referenced properties (`?var.key`), `LABELS(?var)` (`?.LABELS(?var)`), and `PROPERTIES(?var)` (`?.PROPERTIES(?var)`), excluding anonymous variables |
| **Explain Plan** | `EXPLAIN MATCH ...` | Prints logical & physical plans with optimizer estimates without executing the query |
| **Explain Analyze** | `EXPLAIN ANALYZE MATCH ...` | Executes the query and prints logical & physical plans with phase timings, per-operator stats, and buffer pool I/O |
| **Describe** | `DESCRIBE N1`, `DESCRIBE LABELS PROPERTIES LIMIT 5 OUTGOING LIMIT 10 _n42`, `MATCH (?p :Person) ORDER BY ?p.age DESC DESCRIBE LABELS PROPERTIES ?p LIMIT 5` | Inspects a fixed node (`N1`, `"..."`, `_n<id>`, `0x...`, UUID), fixed edge (`_e<id>`), or a bound variable `?var` at the end of a `MATCH`/`OPTIONAL`/`CALL`/`LET`/`WHERE`/`ORDER BY` pipeline. Optional section flags (`LABELS`, `PROPERTIES`, `OUTGOING`, `INCOMING`, each with optional `LIMIT <n>` / `LIMIT $param`) select which structured columns (`?labels`, `?properties`, `?outgoing`, `?incoming`) to return; omitting all flags returns all four sections unlimited. Standalone `DESCRIBE` returns 0 rows if the target does not exist; pipeline `DESCRIBE ?var [LIMIT n] [OFFSET m]` prepends the `?var` column, deduplicates entities, skips `NULL`/non-entity values, and prohibits `GROUP BY`, `HAVING`, `RETURN`, and `UNION` |
| **Show Index** | `SHOW INDEX`, `SHOW TEXT INDEX`, `SHOW BM25 INDEX` | Lists created secondary indexes. `SHOW INDEX` returns all registered secondary indexes in creation order with columns `?name`, `?type`, `?target`, `?property`, `?options`, and `?stats` |
| **Call** | `CALL NODE_LABELS()`, `CALL EDGE_LABELS() YIELD ?name AS ?label, ?count RETURN ?label ORDER BY ?count DESC` | Runs a built-in procedure. Arguments go by position, then by name (`limit=5`). `YIELD` picks and renames its columns, and other clauses can follow. `NODE_LABELS()`, `EDGE_LABELS()` and `PROPERTY_KEYS()` return `?name` and `?count` (how many nodes and/or edges have it) in no particular order, without scanning the graph. The search procedures are in [`docs/search_user_guide.md`](search_user_guide.md). All procedures are defined in `src/query/procedures/mod.rs` |
| **Query Parameters** | `WHERE ?p.age >= $min_age LIMIT $lim` | Bound via `Params` in the embedded `Database` API (`$param` works in expressions, inline properties, `LIMIT`/`OFFSET`, `INSERT`, and `SET`) |
| **Insert** | `INSERT (N1 :Person {name: "Alice"}), (N1)-[:Knows]->(:Person)` | Get-or-create for named nodes; auto-generated `_n<id>` for anonymous nodes. Also works after `MATCH` |
| **Set / Remove** | `MATCH (?p :Person) SET ?p.age = ?p.age + 1, ?p :Verified REMOVE ?p.tmp` | Single-valued overwrite (`SET ?p.k = NULL` removes property); Halloween-safe eager execution |
| **Delete / Detach Delete** | `MATCH (?p :Person) DETACH DELETE ?p` | `DELETE` fails if incident edges exist; `DETACH DELETE` cascades to all incident edges (including self-loops) |

See [docs/transactions_and_updates.md](transactions_and_updates.md) for full MQL update semantics, ACID write transactions (`WriteTransaction`), rollback journal recovery, and the embedded `Database` API.

---

## 4. Running the Automated Test Suite

To verify the parser, optimizer, and physical execution engine across all unit and integration tests:

```bash
# Run Phase 2 query engine suites (TopK/range pushdown, OPTIONAL/EXISTS/UNION,
# Leapfrog/HashJoin, GROUP BY/aggregates, RPQ paths, and EXPLAIN [ANALYZE])
cargo test -q --test phase2_optimizer_test --test optional_union_test --test join_test --test aggregation_test --test path_query_test --test explain_test

# Run end-to-end MQL integration tests (Windows / Unix)
scripts\run-tests.cmd --no-color --failures-only
./scripts/run-tests.sh --no-color --failures-only

# Run ORDER BY / TopK benchmark suite (supports --save / --compare / --filter)
cargo bench --bench order_by_bench
```
