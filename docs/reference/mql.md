# MQL Reference

MQL (Millennium Query Language) is the query language of TucoDB. Its patterns look like
Cypher, `(?a)-[:Knows]->(?b)`; variables start with `?` as in SPARQL; and its path queries
follow GQL.

The examples use this graph (see [Importing data](../guides/importing-data.md)):

```text
Ada   :Person name:"Ada Lovelace"   born:1815
Alan  :Person name:"Alan Turing"    born:1912
Grace :Person name:"Grace Hopper"   born:1906
Linus :Person name:"Linus Torvalds" born:1969
Ada   -> Alan  :Inspired
Alan  -> Grace :Knows since:1944
Grace -> Linus :Inspired
```

**Contents:** [Query shape](#query-shape) · [Patterns](#patterns) · [Filtering](#filtering) ·
[Returning results](#returning-results) · [Aggregation](#aggregation) ·
[Optional patterns, subqueries and union](#optional-patterns-subqueries-and-union) ·
[Path queries](#path-queries) · [Parameters](#parameters) · [Updates](#updates) ·
[Looking at the data](#looking-at-the-data) · [Query plans](#query-plans) ·
[Search](#search) · [Multi-graph queries](../guides/multi-graph.md)

## Query shape

```text
[USE <graph> [AS <alias>]]
MATCH <patterns | GRAPH <graph> [AS <alias>] { ... }>
[OPTIONAL { <patterns> [WHERE ...] }]...
[[OPTIONAL] CALL { [USE <graph>] [WITH ?v1, ...] <subquery> }]...
[LET ?var = <expr>, ...]
[WHERE <condition>]
[GROUP BY <exprs> [HAVING <condition>]]
[ORDER BY <expr> [ASC|DESC], ...]
RETURN [DISTINCT] <expr> [AS ?alias], ... | *
[LIMIT n] [OFFSET n]
```

`ORDER BY` may also come after `RETURN`, and `SKIP` is another name for `OFFSET`. Keywords are
case-insensitive. `//` starts a comment that runs to the end of the line.

## Patterns

### Nodes

| Pattern | Matches |
| :--- | :--- |
| `(?p)` | Any node, bound to `?p` |
| `(?p :Person)` | Nodes with the label `Person` |
| `(?p :Person :Engineer)` | Nodes with both labels |
| `(?p {born: 1912})` | Nodes whose property `born` is `1912` |
| `(Ada)` | The node named `Ada`. A name without `?` is a fixed node. |
| `("Ada Lovelace")`, `(_n42)`, `(0xFACADE)`, `(123e4567-e89b-12d3-a456-426614174000)` | Fixed nodes with other kinds of names |

### Edges

| Pattern | Matches |
| :--- | :--- |
| `(?a)-[:Knows]->(?b)` | An edge labelled `Knows` from `?a` to `?b` |
| `(?b)<-[:Knows]-(?a)` | The same, written right to left |
| `(?a)-[?e :Knows]->(?b)` | Binds the edge to `?e`, so you can read `?e.since` |
| `(?a)-[?e]->(?b)`, `(?a)->(?b)` | An edge with any label |
| `(?a)-[?e :?type]->(?b)` | An edge with any label, binding its label to `?type` (a string such as `"Knows"`) |
| `(?a)-[:Knows {since: 1944}]->(?b)` | An edge with a property value |
| `-[_e0]->` | The edge with id 0 |

Separate several patterns with commas. They are joined on their shared variables:

```text
MATCH (?a)-[:Inspired]->(?b), (?b)-[:Knows]->(?c)
RETURN ?a, ?b, ?c
```

A variable is either a node or an edge: using the same one in both positions, such as `(?e)` and
`-[?e]->`, is an error. A value bound with `LET` never matches a pattern position of the other
kind.

### Properties

`?p.name` reads a property. A missing property is `null`.

## Filtering

```text
MATCH (?p :Person)
WHERE ?p.born >= 1900 AND ?p.name IS NOT NULL AND NOT REGEX(?p.name, "^L")
RETURN ?p.name
```

| Kind | Operators |
| :--- | :--- |
| Comparison | `==` (or `=`), `!=` (or `<>`), `<`, `<=`, `>`, `>=` |
| Logic | `AND`, `OR`, `NOT` |
| Arithmetic | `+`, `-`, `*`, `/`, `%` |
| Null tests | `IS NULL`, `IS NOT NULL` |
| Functions | `LABELS`, `PROPERTIES`, `STR`, `LEN`, `COALESCE`, `NORMALIZE`, `REGEX`, `EDIT_DISTANCE`, and the vector distance functions |
| Literals | `"text"`, `42`, `2.5`, `true`, `null`, `[1, 2]`, `{a: 1, "b": "hi"}`, `decimal("19.99")`, `date("2024-05-01")`, `datetime(...)`, `time(...)`, `tensor([0.1, 0.2])` |

`LET` names a computed value so you can reuse it:

```text
MATCH (?p :Person)
LET ?age = 2026 - ?p.born
WHERE ?age < 100
RETURN ?p, ?age
```

The full rules, including types, `null` handling and every function, are in
[Expressions and functions](expressions.md).

## Returning results

```text
MATCH (?p :Person)
RETURN ?p, ?p.name AS ?name, LABELS(?p) AS ?labels
ORDER BY ?p.born DESC
LIMIT 2 OFFSET 1
```

- `AS ?alias` renames a column. Aliases start with `?` too.
- `RETURN DISTINCT` removes duplicate rows.
- `RETURN *` returns every named variable and every property the query mentions.
- `ORDER BY` with `LIMIT` keeps only the top rows instead of sorting everything.
- `null` sorts after every other value, with both `ASC` and `DESC`. (In comparisons such as
  `?x < 5`, `null` is still smaller than every value; see [expressions](expressions.md).)
  Filter it out (`WHERE ?x IS NOT NULL`) if you don't want it.

A query without `MATCH` evaluates its expressions once: `RETURN 1 + 2 AS ?x`.

## Aggregation

```text
MATCH (?p :Person)
GROUP BY ?p.born >= 1900
RETURN ?p.born >= 1900 AS ?modern, COUNT(*) AS ?n, COLLECT(?p.name) AS ?names
```

Functions: `COUNT(*)`, `COUNT([DISTINCT] expr)`, `SUM`, `AVG`, `MIN`, `MAX`,
`COLLECT([DISTINCT] expr)`.

- Without `GROUP BY`, aggregates cover all rows and return a single row, even when nothing matched.
- `HAVING` filters groups, and can use aliases from `RETURN`:
  `GROUP BY ?p.city HAVING ?n > 1 RETURN ?p.city, COUNT(*) AS ?n`.
- After grouping, you can only use the grouped expressions and aggregates.

## Optional patterns, subqueries and union

**`OPTIONAL`** keeps the row when the inner pattern has no match; its variables are then `null`:

```text
MATCH (?p :Person)
OPTIONAL { (?p)-[?e :Knows]->(?f) }
RETURN ?p, ?f, ?e.since
```

`OPTIONAL` blocks can be nested, written one after another, contain `UNION` / `UNION ALL`
branches, and have their own `WHERE`. A later `OPTIONAL` or `EXISTS` that uses a variable bound
by an earlier `OPTIONAL` is joined on its value. If that variable is `null` because the earlier
block didn't match, the later pattern matches nothing:

```text
MATCH (?p :Person)
OPTIONAL { (?p)-[:Knows]->(?f) }
OPTIONAL { (?f)-[:WorksAt]->(?c) }    // ?c is null when ?f is null
RETURN ?p, ?f, ?c
```

**`EXISTS` / `NOT EXISTS`** test whether a pattern matches, without adding rows:

```text
MATCH (?p :Person)
WHERE NOT EXISTS { (?p)-[:Inspired]->(?x) }
RETURN ?p
```

**`UNION`** combines the rows of two queries with the same number of columns. `UNION` removes
duplicates and `UNION ALL` keeps them. Each branch is a separate query, so the same variable name
can mean different things in different branches:

```text
MATCH (?a)-[:Inspired]->(?b) RETURN ?b
UNION
MATCH (?a)-[:Knows]->(?b) RETURN ?b
```

`LIMIT` and `OFFSET` after the last `RETURN` apply to the combined rows (after `UNION` removes
duplicates). A `LIMIT` inside an earlier branch only limits that branch:

```text
MATCH (?a)-[:Inspired]->(?b) RETURN ?b LIMIT 1
UNION ALL
MATCH (?a)-[:Knows]->(?b) RETURN ?b
LIMIT 10
```

## Path queries

A path pattern uses `=[ ... ]=>` (or `<=[ ... ]=`) and a regular expression over edge labels:

```text
MATCH (Ada)=[ANY SHORTEST ?path (:Inspired | :Knows)+]=>(?b)
RETURN ?b, ?path
```

```text
| Alan  | (Ada)-[:Inspired]->(Alan)                                        |
| Grace | (Ada)-[:Inspired]->(Alan)-[:Knows]->(Grace)                      |
| Linus | (Ada)-[:Inspired]->(Alan)-[:Knows]->(Grace)-[:Inspired]->(Linus) |
```

| Syntax | Meaning |
| :--- | :--- |
| `:Knows` | One edge labelled `Knows` |
| `^:Knows` | One `Knows` edge followed backwards |
| `:_` | One edge with any label (`^:_` followed backwards; e.g. `:_*`, `:_+`, `(:_ \| ^:_)+`) |
| `a / b` | `a` then `b` |
| `a \| b` | `a` or `b` |
| `a*`, `a+`, `a?` | Zero or more, one or more, zero or one |
| `a{2}`, `a{2,}`, `a{1,3}` | Exactly, at least, or between counts |
| `?path` | Binds the path found (optional). Use `STR(?path, true)` (or `tucodb query --path-edges`) to include edge IDs such as `(Ada)-[_e0 :Inspired]->(Alan)`. |

The mode at the start chooses which paths are returned:

| Mode | Returns |
| :--- | :--- |
| `ANY` (default) | One path for each pair of end nodes |
| `ANY SHORTEST` | One shortest path for each pair |
| `ALL SHORTEST` | Every shortest path for each pair |
| `ALL TRAILS`, `ALL SIMPLE`, `ALL ACYCLIC` | Every path that follows the restriction. Plain `ALL` is not allowed, since there can be infinitely many walks. |
| `SHORTEST 3` | The 3 shortest paths for each pair |
| `SHORTEST 3 GROUPS` | Every path whose length is one of the 3 shortest lengths, for each pair |

A restriction can follow the mode: `WALKS` (default; anything goes), `TRAILS` (no repeated
edge), `SIMPLE` (no repeated node, except that the path may end where it started) or `ACYCLIC`
(no repeated node at all). Example: `=[ALL SHORTEST TRAILS ?p :Knows+]=>`.

A path expression is compiled into an automaton with at most 262,144 states. Fixed repetitions of
alternations grow it fastest (`(:A | :B)* / :A / (:A | :B){n}` needs about 2<sup>n+1</sup>
states); a larger expression is rejected with "path pattern is too complex".

## Parameters

Write `$name` instead of putting values into the query text. Parameters work in expressions,
inline properties, `LIMIT`/`OFFSET`, `INSERT` and `SET`:

```text
MATCH (?p :Person) WHERE ?p.born > $year RETURN ?p LIMIT $n
```

Every binding and client takes parameters as a map, for example
`db.query(mql, {"year": 1900, "n": 10})` in Python.

## Updates

Each statement is atomic. Use the transaction API of your binding to group several.

```text
INSERT (Margaret :Person {name: "Margaret Hamilton", born: 1936}),
       (Grace)-[:Inspired]->(Margaret)
```

- `INSERT` with a node name creates the node if it doesn't exist, and otherwise adds the labels
  and properties to the existing node.
- A node without a name, such as `(:Person {name: "X"})`, always creates a new node named `_n<id>`.
- `INSERT` can follow a `MATCH` to use matched variables: `MATCH (?a {name: "Ada Lovelace"}) INSERT (?a)-[:Knows]->(Linus)`.

```text
MATCH (?p :Person {name: "Margaret Hamilton"})
SET ?p.born = 1936, ?p :Engineer       // set a property, add a label
REMOVE ?p.tmp, ?p :Draft               // remove a property, remove a label
```

`SET ?p.k = null` also removes the property. The variable that `SET`, `REMOVE` or `DELETE` changes
must be bound by the query (`MATCH`, `OPTIONAL`, `LET`, ...) or by an `INSERT` in the same
statement; otherwise the statement is rejected.

```text
MATCH (?p :Person {name: "Margaret Hamilton"}) DELETE ?p          // fails if the node has edges
MATCH (?p :Person {name: "Margaret Hamilton"}) DETACH DELETE ?p   // also deletes its edges
```

Updates first find every matching row, then apply the changes, so a statement never sees its own
changes. The details are in [internals/transactions_and_updates.md](../internals/transactions_and_updates.md).

## Looking at the data

| Statement | Returns |
| :--- | :--- |
| `CALL NODE_LABELS()` | Each node label and how many nodes have it (`?name`, `?count`) |
| `CALL EDGE_LABELS()` | The same for edge labels |
| `CALL PROPERTY_KEYS()` | Each property key and how many nodes and edges have it |
| `DESCRIBE Ada` | A node's labels, properties, and outgoing and incoming edges |
| `DESCRIBE _e0` | An edge |
| `SHOW INDEX` | The text and BM25 indexes (also `SHOW TEXT INDEX`, `SHOW BM25 INDEX`) |

`CALL` can be followed by other clauses, and `YIELD` picks and renames its columns:

```text
CALL EDGE_LABELS() YIELD ?name AS ?label, ?count
RETURN ?label ORDER BY ?count DESC
```

`DESCRIBE` takes the sections to include and limits for each one, and can come at the end of a
`MATCH`:

```text
DESCRIBE LABELS PROPERTIES OUTGOING LIMIT 10 Ada
MATCH (?p :Person) ORDER BY ?p.born DESCRIBE PROPERTIES ?p LIMIT 5
```

## Query plans

Put `EXPLAIN` before a query to see how it will run, without running it. `EXPLAIN ANALYZE` runs
it and adds the time spent and the rows produced by each step, and the cache usage:

```text
EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.born > 1900 RETURN ?p
```

How the planner works is described in [internals/query_execution.md](../internals/query_execution.md).

## Search

Text, BM25, vector and hybrid search have their own reference: [Search](search.md).

```text
CREATE BM25 INDEX "bios" WITH { property: "bio" }
CALL BM25_SEARCH("bios", "computing pioneer", 5) YIELD ?object, ?score RETURN ?object.name, ?score

MATCH (?p :Person)
LET ?s = BM25_SCORE(?p, "bios", "computing pioneer")
WHERE ?s > 1.0
ORDER BY ?s DESC
RETURN ?p.name, ?s LIMIT 10

REINDEX "bios"

MATCH (?d :Doc)
LET ?dist = COSINE_DISTANCE(?d.emb, $query)
ORDER BY ?dist
RETURN ?d, ?dist LIMIT 10
```

`REINDEX "name"` rebuilds a BM25 index's scoring upper bounds from its postings (updates only
ever loosen them); it runs as an update statement inside a write transaction. See
[Search §3.4](search.md#34-maintaining-bound-tightness-reindex).
