# Multi-Graph Queries in MQL — User Guide & Specification

TucoDB keeps a strict **`1 .db = 1 graph`** storage rule. Every `.db` file remains a self-contained property graph in the existing `v1.0` format. Multi-graph MQL lets a single query read from (and optionally write to one of) multiple named `.db` graphs at once—without changing the on-disk format or breaking any existing single-graph query.

**Contents:**
1. [Core Model & Invariants](#1-core-model--invariants)
2. [Sample Graphs Used in This Guide](#2-sample-graphs-used-in-this-guide)
3. [Naming, Namespaces, and Aliases](#3-naming-namespaces-and-aliases)
4. [Language Constructs (`USE`, `GRAPH`, `CALL`)](#4-language-constructs-use-graph-call)
5. [Graph Qualification (`@graph`) Rules](#5-graph-qualification-graph-rules)
6. [Graph Priority with `COALESCE`](#6-graph-priority-with-coalesce)
7. [End-to-End Examples](#7-end-to-end-examples)
8. [Border Cases Specification](#8-border-cases-specification)
9. [Updates, Transactions, and Locking](#9-updates-transactions-and-locking)
10. [Output Formatting, JSON, and Columnar IPC (`TIPC`)](#10-output-formatting-json-and-columnar-ipc-tipc)
11. [Explicit Non-Goals (Current Version)](#11-explicit-non-goals-current-version)
12. [Grammar Summary & Error Reference](#12-grammar-summary--error-reference)

---

## 1. Core Model & Invariants

| Invariant | Rule |
| :--- | :--- |
| **`1 .db = 1 graph`** | Every `.db` file is one graph with its own catalog, B+Trees, secondary indexes, and rollback journal. |
| **Nodes match by `NodeName`** | Two nodes in different `.db` files represent the same entity in a join if and only if they have the exact same [`NodeName`](../internals/storage.md#node-identifiers-name--nodename) (same type and canonical value: String, `uint64`, normalized `HEX`, or `UUID`). |
| **Edges are strictly graph-local** | Edge IDs (`_e0`, `_e1`, ...) are scoped to a single `.db` file. `_e0` in `social` and `_e0` in `finance` are completely unrelated and never join. |
| **Properties, labels, and indexes are graph-local** | The same node (`Ada`) can carry different labels, properties, tensors, and BM25/text index entries in each `.db` file. Properties are **never** merged implicitly. |
| **No graph variables (for now)** | Every graph name must be known before execution starts: plain identifiers, quoted names, or query parameters (`$param`). Query **variables** in graph position (`GRAPH ?g`, `USE ?g`) are **not allowed** in this version. |
| **100% backwards-compatible** | Every existing single-graph MQL query runs identically with the exact same syntax, semantics, and execution plan. `USE`, `GRAPH`, and `WITH` are contextual keywords (like `CALL`, `DESCRIBE`, and `SHOW`). |

---

## 2. Sample Graphs Used in This Guide

The examples throughout this guide use three separate `.db` files:

**`social.db`** (graph name `social`):
```text
Ada   :Person name:"Ada Lovelace"  city:"London"  bio:"analytical engine pioneer"
Alan  :Person name:"Alan Turing"   city:"London"  email:"alan@bletchley.uk"
Grace :Person name:"Grace Hopper"  city:"New York" verified:false
Linus :Person name:"Linus Torvalds" city:"Portland"
Ada   -> Alan  :Knows since:1940
Alan  -> Grace :Knows since:1944
Grace -> Linus :Knows since:1991
```

**`finance.db`** (graph name `finance`):
```text
Ada   :Customer name:"A. Lovelace"  tier:"gold"   risk:0.0  balance:5000
Alan  :Customer                     tier:"silver" risk:0.2  balance:1200
Grace :Customer name:"G. M. Hopper" tier:"gold"   risk:0.1  balance:8000 verified:true
BankX :Merchant name:"Bank X"
Ada   -> Alan  :Paid amount:250  year:1941
Alan  -> Grace :Paid amount:900  year:1945
Grace -> BankX :Paid amount:400  year:1950
```

**`hr.db`** (graph name `hr`):
```text
Ada   :Employee name:"Ada Byron"     dept:"R&D"
Grace :Employee name:"Admiral Hopper" dept:"Systems"
```

Notice the intentional overlaps and differences:
- `Ada` has a different `name` in all three graphs and `risk: 0.0` (falsy, non-null) in `finance`.
- `Alan` has **no** `name` property in `finance`, only in `social`.
- `Grace` has `verified: false` (falsy, non-null) in `social` and `verified: true` in `finance`.
- `Linus` exists **only** in `social`; `BankX` exists **only** in `finance`.
- Both `social` and `finance` have an edge `_e0` (different edges).

---

## 3. Naming, Namespaces, and Aliases

MQL queries always reference graphs by **logical name**, never by raw filesystem paths.

### 3.1 Graph Name Syntax

| Form | Example | When to use |
| :--- | :--- | :--- |
| Plain identifier | `social`, `finance`, `prod_v2` | Names matching `[A-Za-z][A-Za-z0-9_]*` |
| Quoted string | `"org/team/finance"`, `"prod-2026"`, `"v1.2"` | Names containing `/`, `-`, `.`, spaces, leading digits, or keywords |
| Query parameter | `$primary`, `$tenant_graph` | Reusable query templates; must bind to a `String` in `Params` before execution |
| `default` | `default` | Refers explicitly to the ambient default graph of the connection/endpoint (if one is set) |

Names are matched with the same case-sensitivity and path rules as `tucodb serve` (up to 8 `/`-separated namespace segments, max 256 bytes).

With a query parameter, you can qualify properties directly using `@$param` or bind a shorter `AS <alias>`:

```mql
// Direct @$param qualification:
USE $src
MATCH (?p :Person),
      GRAPH $dst { (?p)-[?tx :Paid]->(?m) }
RETURN ?p, ?p@$src.name, ?tx@$dst.amount

// Or with aliases:
USE $src AS src
MATCH (?p :Person),
      GRAPH $dst AS dst { (?p)-[?tx :Paid]->(?m) }
RETURN ?p, ?p@src.name, ?tx@dst.amount
```

### 3.2 Graph Aliases (`AS <alias>`)

Both `USE` and `GRAPH` accept an optional `AS <alias>` so long or namespaced graph paths stay concise when qualifying variables:

```mql
USE "org/team/social" AS soc
MATCH (?p :Person)-[:Knows]->(?f),
      GRAPH "org/team/finance" AS fin { (?p)-[:Paid]->(?f) }
RETURN ?p, ?p@soc.name, ?p@fin.balance
```

Alias rules:
- An alias must be a plain identifier (`[A-Za-z][A-Za-z0-9_]*`).
- Once a graph is given an alias in a scope, either the alias (`?p@fin.balance`) or the original graph name (`?p@"org/team/finance".balance`) refers to that same graph.
- Binding the **same alias** to two **different** graphs in the same query scope is a compile-time error.
- Giving two aliases to the **same** graph is allowed; both aliases resolve to that graph.

### 3.3 How Logical Names Map to `.db` Files

| Environment | How graphs are registered |
| :--- | :--- |
| **`tucodb serve` (HTTP / MCP / Web UI)** | Graph names map directly to the databases managed by `DatabaseManager` (e.g., `social`, `org/team/finance`). Every referenced graph is checked against the caller's auth token before execution starts. |
| **CLI (`tucodb query`)** | Pass `--graph name=path.db` (repeatable) and/or `--dir ./dbs/`, plus an optional default database argument. |
| **Embedded API (Rust / Python / Node / WASM)** | Register open `Database` instances in a `Workspace` (or attach named graphs to a `Database` session) before running multi-graph queries. |

---

## 4. Language Constructs (`USE`, `GRAPH`, `CALL`)

TucoDB supports **both** scoped `GRAPH` blocks (SPARQL style) and `USE` / `CALL { USE ... }` clauses (GQL / Cypher Fabric style). They coexist cleanly because both lower to the same internal `GraphScope` operator:

- **`USE <graph>`** sets the **ambient (default) graph** for a query or `CALL` subquery.
- **`GRAPH <graph> { ... }`** **temporarily overrides** the active graph for a pattern block.

### 4.1 `USE <graph> [AS <alias>]`

Placed at the start of a query (or a `UNION` branch, or a `CALL { ... }` subquery):

```mql
USE finance
MATCH (?c :Customer)
WHERE ?c.balance >= 5000
RETURN ?c, ?c.name, ?c.balance
```

- If `USE` is omitted at the top level, the ambient graph is the connection's default database (the database passed to `tucodb query`, `/v1/dbs/:db/query`, or `Database::query`).
- If a query runs against a multi-DB workspace with **no** default database and **no** top-level `USE`, every `MATCH` pattern must be inside an explicit `GRAPH <name> { ... }` block (otherwise parsing fails with `"No active graph in scope; specify USE <graph> or GRAPH <graph> { ... }"`).

### 4.2 `GRAPH <graph> [AS <alias>] { <pattern-block> }`

Used inside `MATCH`, `OPTIONAL { ... }`, `EXISTS { ... }`, and `NOT EXISTS { ... }`:

```mql
MATCH
  GRAPH social  { (?p :Person)-[:Knows]->(?f) },
  GRAPH finance { (?p)-[?tx :Paid]->(?f) WHERE ?tx.amount >= 500 }
RETURN ?p, ?f, ?p@social.name, ?tx@finance.amount
```

Inside `{ ... }`, you may write any graph pattern block that MQL supports:
- Node, edge, label, and inline property patterns (`(?p :Customer {tier: "gold"})`)
- Regular path queries (`(?a)=[ANY SHORTEST ?path :Knows+]=>(?b)`)
- Inner `OPTIONAL { ... }` blocks and inner `WHERE` / `LET` clauses
- Nested `GRAPH <other> { ... }` blocks (temporarily overriding the enclosing `GRAPH`)

Everything directly inside `GRAPH g { ... }` runs against `g`'s catalog, B+Trees, and optimizer (including full Leapfrog Triejoin).

### 4.3 `CALL { [USE <graph> [AS <alias>]] [WITH ...] <subquery> }`

Used when another graph needs its own **full query pipeline**—such as `GROUP BY`, `ORDER BY ... LIMIT` (Top-K), `UNION`, or `CALL BM25_SEARCH(...)`—correlated with outer variables:

```mql
USE social
MATCH (?p :Person)
CALL {
  USE finance
  WITH ?p
  MATCH (?p)-[?tx :Paid]->(?m)
  RETURN COUNT(?tx) AS ?tx_count, SUM(?tx.amount) AS ?total_paid
}
RETURN ?p, ?p.name, ?tx_count, ?total_paid
```

Rules for `CALL { ... }`:
- `WITH ?v1, ?v2, ...` explicitly declares which outer variables are imported into the subquery (optional if the subquery is uncorrelated).
- Inside `CALL { ... }`, the ambient graph is the subquery's `USE <graph>` if present, or inherited from the enclosing scope if omitted.
- The `CALL { ... }` body is an **isolated graph context**: if the `CALL` body only touches `finance`, unqualified `?tx.amount` is valid inside the `CALL`, and the `CALL` only exports the columns in its `RETURN` clause (`?tx_count`, `?total_paid`).
- Because the outer query above only reads from `social` directly (and only receives plain scalar outputs `?tx_count` and `?total_paid` from the `CALL`), the outer query remains a **single-graph context** (`social`), so `?p.name` is valid! *(See [§5.2](#52-exact-single-graph-vs-multi-graph-scope-rules) for the exact rule when `CALL` returns node variables.)*
- If the subquery produces 0 rows for an outer row, that outer row is dropped (inner-join semantics, like GQL/Cypher). Use `OPTIONAL CALL { ... }` (or an aggregate like `COUNT`/`SUM` without `GROUP BY`, which always produces 1 row) to preserve unmatched outer rows.

---

## 5. Graph Qualification (`@graph`) Rules

This is the central rule of multi-graph MQL:

> **Rule:** Bare `?x.prop` (and bare `LABELS(?x)`, `PROPERTIES(?x)`, `BM25_SCORE(?x, ...)`, `DESCRIBE ?x`) is allowed **only when the active graph is clearly and uniquely defined** (a single-graph context). In any **multi-graph context**, you **must** qualify graph-dependent operations explicitly with `@graph` (e.g., `?p@social.name`).

### 5.1 What Requires `@graph` vs. What Does Not

| Operation | Depends on graph storage? | Syntax in single-graph context | Syntax in multi-graph context |
| :--- | :---: | :--- | :--- |
| Property access | **Yes** | `?p.name` *(or `?p@g.name`)* | **`?p@social.name`** (bare `?p.name` is an error) |
| Edge property access | **Yes** | `?e.amount` *(or `?e@g.amount`)* | **`?e@finance.amount`** (bare `?e.amount` is an error) |
| Fixed-node property access | **Yes** | `Ada.name` | **`Ada@social.name`** |
| `LABELS(...)` | **Yes** | `LABELS(?p)` | **`LABELS(?p@social)`** |
| `PROPERTIES(...)` | **Yes** | `PROPERTIES(?p)` | **`PROPERTIES(?p@social)`** |
| `BM25_SCORE(...)` | **Yes** | `BM25_SCORE(?p, "idx", "q")` | **`BM25_SCORE(?p@social, "idx", "q")`** |
| `DESCRIBE` | **Yes** | `DESCRIBE ?p` | **`DESCRIBE ?p@social`** *(or `USE social` single-graph)* |
| Returning/comparing a node | **No** *(portable `NodeName`)* | `RETURN ?p`, `?p == Ada`, `STR(?p)` | `RETURN ?p`, `?p == Ada`, `STR(?p)` — **no `@` needed** |
| Plain values (`LET`, scalars, lists, dicts) | **No** | `?age + 1`, `?total`, `?d` | `?age + 1`, `?total`, `?d` — **no `@` needed** |
| Aggregates on scalars or node identity | **No** | `COUNT(?p)`, `SUM(?amt)` | `COUNT(?p)`, `SUM(?amt)` — **no `@` needed** |

**Operator precedence:** `@<graph>` binds **tighter than `.key`**:
- `?p@social.name` parses as `(?p@social).name`.
- `?p@social.name + "!"` parses as `((?p@social).name) + "!"`.
- Qualified access is only valid on a variable or fixed entity (`?var@g`, `Ada@g`, `_n1@g`, `_e0@g`), not on arbitrary expressions like `(?a + 1)@g`.

### 5.2 Exact Single-Graph vs. Multi-Graph Scope Rules

Every lexical scope has a well-defined **scope graph set** $G_{\text{scope}}$:

1. **Inside `GRAPH g { ... }`:**
   - The active graph is uniquely **`g`**, regardless of how many other graphs exist in the outer query.
   - **Bare `?p.name`, `LABELS(?p)`, `PROPERTIES(?p)` are allowed** and always read from `g`.
   - You may still write `?p@other.prop` inside a `GRAPH g { ... }` inner `WHERE` / `LET` to reference a property from another graph `other` (provided `?p` is in scope).
   - If the block itself contains a nested `GRAPH h { ... }` (where `h != g`), then expressions *outside* the inner `GRAPH h { ... }` but *inside* `GRAPH g { ... }` see `{g, h}` → multi-graph context requiring `@g` / `@h`!

2. **Top-level query (or `UNION` branch, or `CALL { ... }` body):**
   - Collect all graphs referenced in this scope's `USE` (or implicit `default` if bare patterns exist), `GRAPH <g> { ... }` blocks (including inside `OPTIONAL`, `EXISTS`, `NOT EXISTS`), and explicit `@<g>` qualifiers in this scope.
   - **Do NOT** pull in graphs encapsulated inside a nested `CALL { USE h ... }` block, *except* if the `CALL` returns node variables that you read properties of outside (which is unambiguous only if the outer scope itself has a single ambient graph; if the outer scope has no ambient graph, `@h` is required).
   - **If $|G_{\text{scope}}| = 1$** (only `default`, or only `USE g`, or only one `GRAPH g { ... }` block):
     - **Single-graph context.** Bare `?p.name`, `LABELS(?p)`, `PROPERTIES(?p)` are allowed and resolve against that single graph.
   - **If $|G_{\text{scope}}| \ge 2$:**
     - **Multi-graph context.** Outside any single-graph `GRAPH g { ... }` block (i.e., in outer `WHERE`, `LET`, `GROUP BY`, `HAVING`, `ORDER BY`, `RETURN`, `SET`, `INSERT`), **every graph-dependent access must use `@graph`**.
     - Bare `?p.name` raises a **compile-time error**—even if `?p` only appeared inside one of the `GRAPH` blocks!

> **Why reject bare `?p.name` even when `?p` appeared in only one `GRAPH` block?**
> Two reasons: (1) readability—anyone reading `RETURN ?p@finance.tier, ?f@social.city` sees immediately which `.db` each field comes from without scanning back through `MATCH`; (2) safety—adding `(?p)` to a second `GRAPH` block later will never silently change what `RETURN ?p.name` reads.

### 5.3 Decision Matrix

| Query shape | Where the expression sits | Allowed? | Meaning / Error |
| :--- | :--- | :---: | :--- |
| `MATCH (?p :Person) RETURN ?p.name` | `RETURN` | Yes | Single-graph (`default`) |
| `USE social MATCH (?p :Person) RETURN ?p.name` | `RETURN` | Yes | Single-graph (`social`) |
| `MATCH GRAPH social { (?p :Person) WHERE ?p.city == "London" } RETURN ?p.name` | `WHERE` & `RETURN` | Yes | Only 1 graph (`social`) in entire scope |
| `MATCH GRAPH social { (?p) WHERE ?p.city == "London" }, GRAPH finance { (?p) WHERE ?p.balance > 100 } RETURN ?p@social.name` | Inside each `GRAPH` (`WHERE`) & outer `RETURN` | Yes | Inside each `GRAPH`, graph is unique; outer `RETURN` uses `@social` |
| `MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN ?p.name` | Outer `RETURN` | **Error** | Multi-graph context (`social`, `finance`); must write `?p@social.name` or `?p@finance.name` |
| `USE social MATCH (?p) OPTIONAL { GRAPH finance { (?p)-[:Paid]->(?m) } } RETURN ?p.name` | Outer `RETURN` | **Error** | Multi-graph context (`social`, `finance`); must write `?p@social.name` |
| `MATCH (?p :Person) OPTIONAL { GRAPH finance { (?p)-[:Paid]->(?m) } } RETURN ?p@default.name, ?m@finance.name` | Outer `RETURN` | Yes | Multi-graph (`default`, `finance`); both explicitly qualified |
| `USE social MATCH (?p :Person) RETURN ?p@social.name, ?p@finance.tier` | Outer `RETURN` | Yes | `@finance` makes scope multi-graph (`social`, `finance`), so `@social` is also required |
| `USE social MATCH (?p :Person) RETURN ?p.name, ?p@finance.tier` | Outer `RETURN` | **Error** | `@finance` introduces a second graph into the scope; `?p.name` must be `?p@social.name` |

### 5.4 Enriching Without a `GRAPH` Block (Direct `@graph` Lookup)

You can qualify a node variable with `@other` even when `other` does not appear in a `GRAPH` clause—as long as `other` exists in the workspace:

```mql
USE social
MATCH (?p :Person)
RETURN ?p, ?p@social.name, ?p@finance.tier
```

- Because `finance` is referenced via `@finance`, the query scope is `{social, finance}` (multi-graph), so `?p@social.name` is required too.
- For each `?p` matched in `social`, TucoDB looks up `?p`'s `NodeName` in `finance`'s `NameNode` index:
  - If `?p` exists in `finance` and has `tier`, returns its value.
  - If `?p` does not exist in `finance` (like `Linus`) or lacks `tier`, returns `null`.
- If the graph name `finance` does not exist in the workspace (or the user lacks read permission), the query fails **at plan time before execution**.

---

## 6. Graph Priority with `COALESCE`

Because properties are never merged automatically across graphs, **`COALESCE`** is the standard way to declare graph precedence.

### 6.1 Specification of `COALESCE`

- **Syntax:** `COALESCE(<expr_1>, <expr_2>[, ...])` (case-insensitive; requires at least 1 argument, typically 2+).
- **Evaluation:** Evaluates arguments strictly **left to right** with **short-circuiting**—as soon as an argument evaluates to a non-`null` value, `COALESCE` returns it without evaluating (or reading storage for) the remaining arguments.
- **Return value:** The first argument that is `IS NOT NULL`, or `null` if every argument evaluates to `null`.
- **Where allowed:** Any expression position (`RETURN`, `LET`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `INSERT`, `SET`).

### 6.2 Critical Distinction: `null` vs. Falsy Values

In MQL `WHERE` clauses, `0`, `0.0`, `false`, `""`, `[]`, and `{}` are *falsy* ([expressions.md §3](../reference/expressions.md#3-truthiness-rules)).
**`COALESCE` does NOT use truthiness—it checks `IS NOT NULL` only.**

| Expression (on our sample graphs) | Evaluates to | Why |
| :--- | :---: | :--- |
| `COALESCE(Alan@finance.name, Alan@social.name)` | `"Alan Turing"` | `Alan` has no `name` in `finance` (`null`), falls back to `social`. |
| `COALESCE(Ada@finance.risk, Ada@social.risk, 1.0)` | `0.0` | `Ada@finance.risk` is `0.0`, which is **not `null`**, so it wins! |
| `COALESCE(Grace@social.verified, Grace@finance.verified)` | `false` | `Grace@social.verified` is `false` (not `null`), so `social` wins over `finance` (`true`). |
| `COALESCE(Linus@finance.tier, "unranked")` | `"unranked"` | `Linus` is absent from `finance` → `Linus@finance.tier` is `null` → literal default wins. |
| `COALESCE(LABELS(Ada@finance), LABELS(Ada@social))` | `["Customer"]` | Non-null list from `finance`. |
| `COALESCE(LABELS(Linus@finance), LABELS(Linus@social))` | `["Person"]` | `Linus` is absent from `finance` → `LABELS(Linus@finance)` is `null` → falls back to `social`. |

> **Border case with empty `LABELS` / `PROPERTIES`:** If a node **exists** in `finance` with **zero labels**, `LABELS(?p@finance)` returns `[]` (an empty list, which is **not `null`**), so `COALESCE(LABELS(?p@finance), LABELS(?p@social))` returns `[]`! Only when `?p` is **absent** from `finance` (or `?p` itself is `null`) does `LABELS(?p@finance)` return `null`. Same for `PROPERTIES(?p@finance)` returning `{}` when present vs. `null` when absent.

---

## 7. End-to-End Examples

### Example 1: Cross-graph inner join (shared friends who also paid each other)
```mql
MATCH
  GRAPH social  { (?a :Person)-[:Knows]->(?b :Person) },
  GRAPH finance { (?a)-[?tx :Paid]->(?b) }
RETURN ?a, ?b,
       ?a@social.name AS ?from_name,
       ?b@social.name AS ?to_name,
       ?tx@finance.amount AS ?amount
ORDER BY ?amount DESC
```
Result:
```text
| ?a   | ?b    | ?from_name   | ?to_name     | ?amount |
| Alan | Grace | Alan Turing  | Grace Hopper | 900     |
| Ada  | Alan  | Ada Lovelace | Alan Turing  | 250     |
```
*(The edge `Grace -> Linus` in `social` and `Grace -> BankX` in `finance` are excluded by the inner join.)*

### Example 2: 3-graph priority profile with `OPTIONAL` and `COALESCE`
Prefer HR's official name, then Finance's, then Social's, and default missing tier to `"none"`:
```mql
USE social
MATCH (?p :Person)
OPTIONAL { GRAPH finance { (?p) } }
OPTIONAL { GRAPH hr      { (?p) } }
LET ?display_name = COALESCE(?p@hr.name, ?p@finance.name, ?p@social.name, "Unknown")
LET ?tier         = COALESCE(?p@finance.tier, "none")
RETURN ?p, ?display_name, ?tier, ?p@social.city AS ?city
ORDER BY ?p
```
Result:
```text
| ?p    | ?display_name  | ?tier  | ?city    |
| Ada   | Ada Byron      | gold   | London   |
| Alan  | Alan Turing    | silver | London   |
| Grace | Admiral Hopper | gold   | New York |
| Linus | Linus Torvalds | none   | Portland |
```
*(Notice: after `LET ?display_name = ...`, `?display_name` is a plain string variable and needs no `@graph`.)*

### Example 3: Anti-join across graphs (`NOT EXISTS`)
Find people in `social` who have **never** made a payment in `finance`:
```mql
USE social
MATCH (?p :Person)
WHERE NOT EXISTS { GRAPH finance { (?p)-[:Paid]->(?any) } }
RETURN ?p, ?p@social.name AS ?name
```
Result: `Linus` (`Linus Torvalds`).

### Example 4: Correlated aggregation across graphs (`CALL { USE ... }`)
Total outgoing payment volume per London resident (including people with 0 payments):
```mql
USE social
MATCH (?p :Person {city: "London"})
CALL {
  USE finance
  WITH ?p
  MATCH (?p)-[?tx :Paid]->(?to)
  RETURN COUNT(?tx) AS ?n_tx, SUM(?tx.amount) AS ?total
}
RETURN ?p, ?p.name, ?n_tx, COALESCE(?total, 0) AS ?total_paid
```
*(Notice: `SUM` with no `GROUP BY` always produces 1 row—returning `0` / `null` when `?p` has no matching edges in `finance`—and the outer query stays a single-graph `social` context, so `?p.name` is valid!)*

### Example 5: Cross-graph BM25 search + enrichment (`CALL { USE ... }`)
Search bios in `social` using its BM25 index, then fetch financial tier and risk from `finance`:
```mql
CALL {
  USE social
  CALL BM25_SEARCH("bio_bm25", "analytical pioneer", 10)
  YIELD ?object AS ?p, ?score
  RETURN ?p, ?score
}
OPTIONAL { GRAPH finance { (?p) } }
RETURN ?p, ?score, ?p@social.name AS ?name, COALESCE(?p@finance.tier, "none") AS ?tier
ORDER BY ?score DESC
```

### Example 6: Combining independent RPQs from two graphs
Find everyone reachable from `Ada` via `:Knows+` in `social` who can also reach `BankX` via `:Paid+` in `finance`:
```mql
MATCH
  GRAPH social  { (Ada)=[ANY SHORTEST ?social_path :Knows+]=>(?mid) },
  GRAPH finance { (?mid)=[ANY SHORTEST ?pay_path :Paid+]=>(BankX) }
RETURN ?mid, ?mid@social.name AS ?name, ?social_path, ?pay_path
```

### Example 7: `UNION ALL` across graphs
Each `UNION` branch has its own single-graph `USE` scope:
```mql
USE social
MATCH (?p :Person)
RETURN ?p, ?p.name AS ?name, "social" AS ?source
UNION ALL
USE finance
MATCH (?p :Customer)
RETURN ?p, COALESCE(?p.name, "(unnamed)") AS ?name, "finance" AS ?source
```

---

## 8. Border Cases Specification

### 8.1 Missing Nodes & Unmatched `OPTIONAL` Variables

| Case | Expression | Result |
| :--- | :--- | :--- |
| `?p` matched in `social`, absent from `finance` (`Linus`) | `?p@finance.tier` | `null` (never an error) |
| `?p` matched in `social`, absent from `finance` (`Linus`) | `LABELS(?p@finance)` | `null` |
| `?p` matched in `social`, absent from `finance` (`Linus`) | `PROPERTIES(?p@finance)` | `null` |
| `?p` exists in `finance`, has **no labels** | `LABELS(?p@finance)` | `[]` (non-null empty list) |
| `?p` exists in `finance`, has **no properties** | `PROPERTIES(?p@finance)` | `{}` (non-null empty dict) |
| `?m` is `null` (from an unmatched `OPTIONAL`) | `?m@finance.name`, `LABELS(?m@finance)`, `PROPERTIES(?m@finance)` | `null` |
| `?x` is a scalar (`LET ?x = 42`) | `?x@finance.name`, `LABELS(?x@finance)` | `null` |

### 8.2 Null-Comparison Trap with Upper Bounds (`<`, `<=`)

Remember that in MQL, **`null` compares smaller than every other value** (`null < 0.5` is `true`, see [expressions.md](../reference/expressions.md#62-ordering-comparisons-)).
When filtering on a property from an `OPTIONAL` graph:

```mql
// CAREFUL: Linus is absent from finance, so ?p@finance.risk is null, and null < 0.5 is TRUE!
USE social
MATCH (?p :Person)
OPTIONAL { GRAPH finance { (?p) } }
WHERE ?p@finance.risk < 0.5
RETURN ?p

// SAFE (exclude missing):
WHERE ?p@finance.risk IS NOT NULL AND ?p@finance.risk < 0.5

// SAFE (explicit default via COALESCE):
WHERE COALESCE(?p@finance.risk, 1.0) < 0.5
```

### 8.3 Cross-Graph `NodeName` Identity & Deterministic Ordering

- **Equality (`==` / `!=`) and joins:** Two nodes match across graphs if and only if their `NodeName`s have the **same variant and normalized value**:
  - `Ada` (`String`) == `"Ada"` (`String`) → **matches**
  - `_n42` (`Uint64`) == `_n42` (`Uint64`) → **matches**
  - `0xFACADE` (`Hex`) == `0x00facade` (`Hex`) → **matches**
  - `_n42` (`Uint64`) vs `"_n42"` (`String`) → **does NOT match** (different `NodeName` types)
- **Ordering (`<`, `<=`, `>`, `>=`, `ORDER BY ?p`):**
  - In a single `.db`, internal `NodeID`s are file-local. Across multiple graphs, internal `NodeID`s are not comparable.
  - Therefore, in multi-graph contexts, ordering nodes compares by **canonical `NodeName` order** (`Uint64` / `Hex` / `Uuid` / `String` tag + canonical byte order), guaranteeing deterministic `ORDER BY ?p` regardless of join order or which `.db` produced the node first.
- **Fixed node literals (`Ada`, `_n42`) in patterns vs. expressions:**
  - Inside `GRAPH g { (Ada)-[:Knows]->(?f) }`: `(Ada)` is resolved in `g`. If `Ada` does not exist in `g`, that pattern simply yields 0 rows (same as single-graph MQL).
  - In an expression (`WHERE ?p == Ada`): `Ada` is a portable `NodeName` literal and does not require `Ada` to exist in every referenced graph!
  - In a qualified expression (`Ada@finance.balance`): resolves `Ada` in `finance`; returns `null` if `Ada` does not exist in `finance`.

### 8.4 Edge Variables & Fixed Edge IDs Across Graphs

Edges are strictly bound to the single graph where they were matched:

1. **Same edge variable in two graphs → compile-time error:**
   ```mql
   // ERROR: Edge variable ?e cannot span multiple graphs (social, finance)
   MATCH GRAPH social { (?a)-[?e]->(?b) }, GRAPH finance { (?a)-[?e]->(?b) }
   RETURN ?e
   ```
2. **Qualifying an edge variable with the wrong graph → compile-time error:**
   ```mql
   // ERROR: Edge variable ?tx is bound in graph 'finance', not 'social'
   MATCH GRAPH social { (?a)-[:Knows]->(?b) }, GRAPH finance { (?a)-[?tx :Paid]->(?b) }
   RETURN ?tx@social.amount
   ```
3. **Comparing edges from two different graphs:**
   - Edge values carry their source graph identity at runtime; `?e1 == ?e2` across two different graphs is always `false` (even if both happen to have local ID `_e0`).
4. **Fixed edge IDs (`_e0`):**
   - Inside `GRAPH finance { (?a)-[_e0]->(?b) }`: refers to edge 0 in `finance`.
   - Outside a `GRAPH` block in a multi-graph query, bare `_e0` is a **compile-time error**; write `_e0@finance`.

### 8.5 Nested `GRAPH` Blocks & Shadowing

Nested `GRAPH` blocks are allowed and follow standard lexical scoping:

```mql
MATCH GRAPH social {
  (?a :Person)-[:Knows]->(?b :Person)
  WHERE ?a.city == "London"              // single-graph inside social -> OK
  OPTIONAL {
    GRAPH finance {
      (?a)-[?tx :Paid]->(?b)
      WHERE ?tx.amount > 100             // single-graph inside finance -> OK
    }
  }
}
RETURN ?a, ?b, ?a@social.name, ?tx@finance.amount
```

- Inside `GRAPH finance { ... }`, the active graph is `finance` (unqualified `?tx.amount` reads `finance`).
- After the inner `}` closes, if there were another sibling pattern directly inside `GRAPH social { ... }` (making that `GRAPH social` block itself span `{social, finance}`), any `WHERE` placed *after* the inner `GRAPH finance` block in the outer `GRAPH social` block is in a multi-graph context (`{social, finance}`) and requires `@social` / `@finance`.
- **Self-reference:** `MATCH GRAPH social { (?a)-[:Knows]->(?b) }, GRAPH social { (?b)-[:Knows]->(?c) }` references only one graph (`social`), so $|G_{\text{scope}}| = 1$ (single-graph context).

### 8.6 `RETURN *` in Multi-Graph Queries

In a multi-graph query, `RETURN *` projects:
- Every named variable (`?a`, `?b`, `?tx`, plus `LET` variables)
- Every qualified property / `LABELS` / `PROPERTIES` expression referenced in `WHERE` or `ORDER BY`, using its qualified column header:
  - `?a@social.name`
  - `?.LABELS(?a@social)`
  - `?.PROPERTIES(?tx@finance)`

### 8.7 `GROUP BY`, `HAVING`, `ORDER BY`, and `LET`

- **`LET` produces plain values:** Once bound with `LET ?name = COALESCE(?p@hr.name, ?p@social.name)`, `?name` is a scalar variable and is used without `@graph` in `WHERE`, `GROUP BY`, `ORDER BY`, and `RETURN`.
- **Grouping by a node (`GROUP BY ?p`):**
  - Groups by canonical `NodeName`.
  - In `HAVING`, `ORDER BY`, and `RETURN`, you may read properties, `LABELS`, or `PROPERTIES` of the grouped node `?p`, using `@graph` in multi-graph contexts:
    ```mql
    MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p)-[?tx :Paid]->(?m) }
    GROUP BY ?p
    HAVING SUM(?tx@finance.amount) >= 200
    RETURN ?p, ?p@social.name AS ?name, SUM(?tx@finance.amount) AS ?total
    ```
- **Grouping by a qualified property (`GROUP BY ?p@social.city`):**
  - Post-group expressions may reference `?p@social.city` directly (or its `RETURN` alias) and aggregates.
- **`ORDER BY` after `RETURN` aliases:**
  - `RETURN COALESCE(?p@hr.name, ?p@social.name) AS ?name ORDER BY ?name` resolves `?name` to the alias as usual.

### 8.8 `UNION` and `UNION ALL` Across Graphs

- Each `UNION` branch is an **independent query scope** (just like variable scoping in single-graph MQL):
  - `USE <graph>` at the start of branch 1 applies **only to branch 1**.
  - Branch 2 specifies its own `USE <graph>` (or uses the connection's default graph if omitted).
- **Deduplication in `UNION` (without `ALL`):**
  - Returned nodes are deduplicated by `NodeName`, so `Ada` from `social` and `Ada` from `finance` collapse into one row if all other columns match.
  - Returned edges carry graph identity, so `_e0` from `social` and `_e0` from `finance` do **not** deduplicate into one row.
- **`LIMIT` / `OFFSET`:** Same rule as single-graph MQL—trailing `LIMIT`/`OFFSET` after the final branch applies to the combined union result.

### 8.9 Regular Path Queries (RPQs) and Path Values (`?path`)

- An RPQ always executes inside **one single graph** (the active `GRAPH` or `USE` graph).
- A query may bind **multiple paths from different graphs** (e.g., `?social_path` from `social` and `?pay_path` from `finance`).
- `STR(?path)`, `STR(?path, true)`, and `LEN(?path)` operate on the materialized path value itself and do **not** require `@graph`.
- **Limitation:** A single path expression `=[ :Knows | :Paid ]=>` cannot hop across edges belonging to two different `.db` files.

### 8.10 `DESCRIBE` in Multi-Graph Queries

- **Single-graph context:** `DESCRIBE Ada` or `MATCH (?p :Person) DESCRIBE ?p` works unchanged on the active `USE` / default graph.
- **Multi-graph context:** You must specify which graph to describe:
  - Standalone: `USE finance DESCRIBE Ada` (or `DESCRIBE Ada@finance`).
  - Pipeline: `MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p) } DESCRIBE LABELS PROPERTIES ?p@finance LIMIT 5`.
  - Bare `DESCRIBE ?p` in a multi-graph query is a compile-time error.

### 8.11 `SHOW INDEX` and Schema Procedures (`NODE_LABELS`, `EDGE_LABELS`, `PROPERTY_KEYS`)

- Built-in procedures (`NODE_LABELS()`, `EDGE_LABELS()`, `PROPERTY_KEYS()`, `TEXT_SEARCH(...)`, `BM25_SEARCH(...)`, `HYBRID_SEARCH(...)`) and `SHOW INDEX` always target a single graph:
  - Top-level: `USE finance SHOW INDEX` or `USE finance CALL NODE_LABELS()`.
  - Inside a multi-graph query: wrap in `CALL { USE finance CALL BM25_SEARCH(...) YIELD ... RETURN ... }`.
- `BM25_SCORE(?p@social, "bio_bm25", "pioneer")` is an expression and can be used directly in any multi-graph `WHERE`, `LET`, `ORDER BY`, or `RETURN`—the `@social` qualifier tells the engine both which node representation and which graph's `"bio_bm25"` index to score against.

### 8.12 `EXPLAIN` and `EXPLAIN ANALYZE`

- `EXPLAIN` / `EXPLAIN ANALYZE` work identically on multi-graph queries.
- The printed plan shows explicit `GraphScope(<graph>)` nodes around each single-graph subplan and reports per-graph buffer pool I/O and cross-graph join operators (`HashJoin` or `CrossGraphNameProbe`).
- Single-graph queries without `USE`/`GRAPH` omit `GraphScope` so existing `EXPLAIN` output stays unchanged.

### 8.13 Parameterized Graph Names (`$param`)

Because MQL resolves `Params` before planning (`parse_query_with_params`), query parameters work anywhere a `GraphRef` is allowed (`USE $g`, `GRAPH $g { ... }`, `?p@$g.name`, `LABELS(?p@$g)`, `DESCRIBE ?p@$g`) while preserving pre-execution lock ordering and RBAC checks:

| Case | Behavior |
| :--- | :--- |
| **Missing `$param`** | Parse/plan error: `"Missing parameter '$g' for graph name"`. |
| **Non-string `$param` (`null`, `42`, `true`, `[]`)** | Parse/plan error: `"Graph name parameter '$g' must be a string"`. |
| **Invalid path (e.g. `""`, `"../secret"`, >8 segments)** | Rejected by the same `DatabaseManager` / workspace name validator as literal graph names. |
| **Same `$param` used twice** (`GRAPH $g { ... }, GRAPH $g { ... }`) | Single-graph context (`|G_scope| = 1`); bare `?p.name` is allowed. |
| **Two distinct parameters (`$g1`, `$g2`) bound to the *same* string** (e.g. both `"social"`) | **Still treated as a multi-graph context statically**—bare `?p.name` and cross-block shared edge variables `?e` remain errors so a query template never changes validity depending on parameter values. At execution time, locks on `"social"` are deduplicated (acquired once). |
| **Mixing `$g` and literal `"social"` when `$g = "social"`** | Treated as two distinct syntactic graph references (multi-graph context statically), with deduplicated locking on `"social"`. |
| **Aliasing a parameter** (`GRAPH $g AS fin { ... }`) | Both `?p@fin.name` and `?p@$g.name` refer to the same graph. |
| **Server permissions (`tucodb serve`)** | The resolved graph name is checked against the caller's auth token before execution starts, identically to a literal graph name. |

---

## 9. Updates, Transactions, and Locking

Keeping `1 .db = 1 graph` means each `.db` file has its own rollback journal and ACID `WriteTransaction`. To preserve full ACID guarantees without distributed two-phase commit:

### 9.1 The Single-Writer Rule

- **A single statement may READ from any number of graphs, but may WRITE to at most ONE graph.**
- The **write target** is the ambient graph (`USE <target>`, or the connection default if `USE` is omitted).
- Attempting to write to more than one graph in a single query (e.g., via `INSERT`/`SET`/`DELETE` inside two different `USE` scopes or targeting a different graph than `USE`) is a **compile-time error**.

### 9.2 Cross-Graph ETL Examples (Read from A/B, Write to C)

**Copy verified customers from `staging` + `finance` into `prod`:**
```mql
USE prod
MATCH
  GRAPH staging { (?p :Person) WHERE ?p.verified == true },
  GRAPH finance { (?p) WHERE ?p.tier == "gold" }
LET ?name = COALESCE(?p@finance.name, ?p@staging.name)
INSERT (?p :VipCustomer {name: ?name, tier: ?p@finance.tier})
```

**Update properties in `social` using data from `finance`:**
```mql
USE social
MATCH (?p :Person),
      GRAPH finance { (?p) WHERE ?p.tier == "gold" }
SET ?p.vip = true, ?p.balance_snapshot = ?p@finance.balance
```
*(Notice: in `SET ?p.vip = ...`, the **left-hand side** always mutates the single write target `social`; the **right-hand side** is an expression in a multi-graph context and uses `@finance`!)*

### 9.3 Update Border Cases

| Case | Behavior |
| :--- | :--- |
| **`DELETE ?p` / `DETACH DELETE ?p`** | Deletes `?p` (and its incident edges, for `DETACH DELETE`) **only in the write target graph**. Other `.db` files are never modified. If `?p` does not exist in the write target graph, it is a no-op. |
| **`SET ?e.k = v` or `DELETE ?e` on an edge from another graph** | **Compile-time error:** `"Cannot modify edge ?e bound in graph 'finance' when writing to 'social'"`. |
| **`SET ?p.k = v` when `?p` does not exist in the write target graph** | No-op (consistent with single-graph `SET` on a non-existent/null target); use `INSERT (?p {k: v})` if you want get-or-create semantics. |
| **Write target is read-only** | Fails before execution with read-only error (even if other read-only graphs are only read). |
| **Halloween protection** | All read rows (including cross-graph reads and property lookups) are materialized eagerly before mutations apply to the write target, matching single-graph update semantics. |
| **Deadlock prevention** | All referenced graphs are collected statically at plan time and sorted by canonical graph name. Locks (shared read lock for read-only graphs, exclusive write lock for the single write target) are acquired in that strict total order before execution begins. |
| **Transaction rollback** | If the write fails mid-statement (e.g., `DELETE` on a node with incident edges), the write target's rollback journal rolls back cleanly; read graphs were never modified. |

---

## 10. Output Formatting, JSON, and Columnar IPC (`TIPC`)

Just like `@graph` in query syntax, edge graph provenance appears in outputs **only when the query works with multiple graphs**. Whenever a query touches a single graph (default graph, `USE g` alone, or a single `GRAPH g { ... }` block), outputs remain **100% identical** to single-graph TucoDB.

### 10.1 When `_e0` vs. `_e0@graph` Is Used

| Query kind | CLI / CSV / Compact JSON / `STR(?e)` | `STR(?path, true)` | Typed HTTP JSON | TIPC Wire Format |
| :--- | :--- | :--- | :--- | :--- |
| **Single-graph query** *(graph is obvious from the query)* | `_e0` | `(Ada)-[_e0 :Paid]->(Alan)` | `{"$t": "edge", "id": 0}` | Standalone `Database::query_ipc`: byte-identical TIPC v1 (`flags = 0`, `COL_FLAG_HAS_GRAPH = 0`); `tucodb serve` / `GraphWorkspace`: attaches graph provenance with `STREAM_FLAG_MULTI_GRAPH = 0` |
| **Multi-graph query** *(2+ graphs in the query, incl. cross-graph `UNION`)* | `_e0@finance` *(or `_e0@"org/team/finance"`)* | `(Ada)-[_e0@finance :Paid]->(Alan)` | `{"$t": "edge", "id": 0, "graph": "finance"}` | TIPC with graph provenance and `STREAM_FLAG_MULTI_GRAPH = 0x0001` (see [§10.2](#102-tipc-wire-format-extensions)) |

Formatting rules for multi-graph outputs:
- **Canonical graph name, not alias:** Outputs always use the **resolved canonical graph name** (`"org/team/finance"`), not a temporary query alias (`fin`) or `$param` name, so clients, Graph View, and follow-up `DESCRIBE` requests can address the real `.db` file directly.
- **Quoting in text form:** Plain identifiers format without quotes (`_e0@finance`); namespaced or special-character graph names format with double quotes (`_e0@"org/team/finance"`), matching MQL input syntax so formatted edge values round-trip cleanly.
- **`STR(?path)` (without edge IDs):** Remains `(Ada)-[:Paid]->(Alan)` in both single- and multi-graph queries; edge qualification only appears when edge IDs are requested (`STR(?path, true)` or `tucodb query --path-edges`).
- **Nodes (`Ada`, `_n42`, `0xFACADE`, UUID):** Never carry `@graph` in outputs because `NodeName` is already globally portable across graphs.

### 10.2 TIPC Wire Format Extensions

TIPC ([ipc-protocol.md](../reference/ipc-protocol.md)) preserves zero-copy `u64` edge arrays and cleanly separates **graph provenance** (which graph owns an edge or path) from **display scope** (whether text/string clients should qualify `_e0` as `_e0@graph`):

- **Standalone embedded `Database::query_ipc`:** Byte-identical TIPC v1 (`stream_flags = 0`, `COL_FLAG_HAS_GRAPH = 0`, `val_tag::EDGE` `9`, `val_tag::PATH` `14`).
- **Server (`tucodb serve`) and `GraphWorkspace::query_ipc`:** Always attach canonical graph provenance on edges and paths—even for single-graph queries such as `USE hr` sent to a `social`-default endpoint—so programmatic consumers (Web UI Graph View, click-to-inspect, WASM `GraphEdge.graph`, `ColumnView.graph_at(i)` / `graphAt(i)`) always know which graph owns every edge without parsing the MQL query.
- **Stream header flag (`STREAM_FLAG_MULTI_GRAPH = 0x0001` in header `bytes[6..8]`):**
  - `0` for single-graph queries: string-based decoders (Python, Node, `@tucodb/client`) still return `"_e0"` (and `GraphEdge.toString()` returns `"_e0"` while `edge.graph` is still populated).
  - `0x0001` when 2+ graphs participated in the query: decoders qualify string output as `"_e0@finance"` (or `"_e0@\"org/team/finance\""`), even for batches whose rows happen to come from only one of the participating graphs.
- **`ColumnEncoding::Edge` (`tag = 9`) with `COL_FLAG_HAS_GRAPH = 0x02`:**
  - Uses the previously unused `buf1` / `buf2` slots in the 40-byte column descriptor:
    - `buf0`: `edge_ids: u64[n]` LE *(unchanged—still zero-copy `BigUint64Array` / `memoryview('Q')`!)*
    - `buf1`: compact graph-name dictionary (`count: u16`, followed by `count` entries of `len: u32 + UTF-8 bytes`)
    - `buf2`: `graph_idx: u16[n]` LE when `count > 1`; **empty (`(0, 0)`) when `count == 1`** (all valid rows in the batch belong to dictionary entry `0`, adding only ~20 bytes per batch with zero per-row overhead).
- **`Mixed` columns (heterogeneous columns, `List`, `Dict`, `COALESCE`, `Path`):**
  - `val_tag::QUALIFIED_EDGE` (`15`): `edge_id: u64` LE, `graph_len: u32` LE, UTF-8 graph name.
  - `val_tag::QUALIFIED_PATH` (`16`): `graph_len: u32` LE, UTF-8 graph name (stored once per path since every path traverses a single graph), followed by the existing `Path` payload.
- **Multi-graph `ColumnEncoding::Node` (`tag = 10`):**
  - Wire layout is **unchanged** (`buf1`/`buf2` already carry the portable `NodeName`). Because internal `NodeID`s are `.db`-local, `buf0` (`node_ids: u64[n]`) is unspecified (`0`) for multi-graph queries; clients identify nodes by `NodeName`.

### 10.3 Binding & Codec Touchpoints

Implementing multi-graph edge provenance touches:
1. Core Rust: `src/catalog/resolved.rs` (`ResolvedValue::Edge` / `ResolvedPath` carrying optional `graph: Option<Arc<str>>`), `src/query/ipc.rs`, `src/server/codec.rs`.
2. Client & UI decoders: `bindings/python/`, `bindings/node/`, `bindings/client-ts/`, `bindings/wasm/`, and `ui/vendor/tipc/ipc.js`.

---

## 11. Explicit Non-Goals (Current Version)

The following are intentionally **out of scope** for this version (and rejected cleanly at parse time):

1. **Graph variables (`GRAPH ?g { ... }`, `USE ?g`):**
   - Disallowed so every query's graph set, property disambiguation, lock acquisition order, and server RBAC permissions can be verified before execution starts. (Query *parameters* like `USE $g` / `GRAPH $g { ... }` **are** allowed because their values are known at plan time.)
2. **Multi-graph atomic writes (mutating 2+ `.db` files in one statement):**
   - Would require a cross-file 2PC coordinator across independent rollback journals.
3. **Single RPQ traversing edges across multiple `.db` files simultaneously:**
   - Each `.db` has independent `NodeID`/`LabelID` spaces. Cross-graph path traversal is better addressed later via explicit ephemeral graph projections (`WITH GRAPH ... CONSTRUCT ...`).
4. **Implicit property merging across graphs:**
   - Always explicit via `@graph` and `COALESCE`.
5. **Cross-graph secondary indexes:**
   - Each `.db` owns its own BM25, TextTrie, and Tensor stores. Use `CALL { USE ... }` or `BM25_SCORE(?p@g, ...)` to combine scores explicitly.

---

## 12. Grammar Summary & Error Reference

### 12.1 Additive EBNF Grammar

`USE`, `GRAPH`, and `WITH` are parsed as **contextual keywords** (`TokenKind::Ident`), so unquoted node names like `(USE)`, `(GRAPH)`, `(WITH)`, labels like `:GRAPH`, and properties like `?p.use` remain 100% valid.

```ebnf
QueryBody      ::= [ UseClause ] ( ReadQuery | UpdateQuery | DescribeStmt | ShowIndexStmt ) ;
UseClause      ::= "USE" GraphRef [ "AS" Ident ] ;
GraphRef       ::= Ident | StringLiteral | Parameter ;   (* static names or $param; ?var forbidden *)

MatchItem      ::= PatternPath | GraphBlock ;
GraphBlock     ::= "GRAPH" GraphRef [ "AS" Ident ] "{" EmbeddedPatternBlock "}" ;

CallSubquery   ::= [ "OPTIONAL" ] "CALL" "{"
                     [ UseClause ]
                     [ "WITH" Variable ( "," Variable )* ]
                     QueryBody
                   "}" ;

QualifiedRef   ::= ( Variable | FixedNode | FixedEdge ) "@" GraphRef ;
PropertyAccess ::= ( QualifiedRef | PrimaryExpr ) "." Ident ;
CoalesceExpr   ::= "COALESCE" "(" Expr ( "," Expr )* ")" ;
```

### 12.2 Compile-Time & Runtime Error Reference

| Error Condition | When Detected | Example Trigger | How to Fix |
| :--- | :---: | :--- | :--- |
| Ambiguous bare property/metadata in multi-graph context | Parse / Analyze | `MATCH GRAPH a { (?p) }, GRAPH b { (?p) } RETURN ?p.name` | Write `?p@a.name` or `COALESCE(?p@a.name, ?p@b.name)` |
| Variable graph name | Parse | `MATCH GRAPH ?g { (?p) } RETURN ?p` | Use a graph name or `$param` (`GRAPH social { ... }` or `GRAPH $g { ... }`) |
| Missing or non-string graph parameter | Parse / Plan | `USE $g MATCH (?p) RETURN ?p` with `$g = 42` or unbound | Bind `$g` to a valid graph name string in `Params` |
| Edge variable spans multiple graphs | Analyze | `MATCH GRAPH a { ()-[?e]->() }, GRAPH b { ()-[?e]->() }` | Use distinct edge variables (`?e1`, `?e2`) |
| Edge qualified with wrong graph | Analyze | `?tx@social.amount` when `?tx` was bound in `finance` | Use `?tx@finance.amount` |
| Fixed edge unqualified in multi-graph context | Analyze | `WHERE ?e == _e0` in a multi-graph outer `WHERE` | Write `_e0@finance` |
| Duplicate alias for different graphs | Analyze | `USE social AS g MATCH GRAPH finance AS g { ... }` | Use distinct aliases |
| No active graph in scope | Analyze | Bare `MATCH (?p)` on a workspace with no default and no `USE` | Add `USE <graph>` or wrap in `GRAPH <graph> { ... }` |
| Multi-graph write | Analyze | Writing inside two different `USE` scopes in one statement | Split into two statements (one per write target) |
| Mutating foreign edge | Analyze | `USE social MATCH GRAPH finance { ()-[?e]->() } DELETE ?e` | Only mutate edges belonging to the write target graph |
| Unknown graph | Plan | `USE nonexistent ...` or `?p@nonexistent.name` | Register/attach the `.db` or fix the graph name |
| Forbidden graph (`tucodb serve`) | Plan | Token lacks `read` on a read graph or `write` on the write target | Grant required token scope for every graph referenced in the query |
