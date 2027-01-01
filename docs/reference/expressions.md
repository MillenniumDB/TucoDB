# MQL Expressions Reference

This document describes every expression currently implemented in `tucodb`'s MQL query engine, including syntax, operator precedence, type behavior, `null` semantics, and examples.

All behaviors documented here are verified end-to-end by the integration test suite under [`integration_tests/expressions/`](../../integration_tests/expressions/).

---

## 1. Where Expressions Can Be Used

Expressions are parsed by the Pratt parser ([`src/query/parser/expr_parser.rs`](../../src/query/parser/expr_parser.rs)) and evaluated by `BindingExpr` ([`src/query/expr/mod.rs`](../../src/query/expr/mod.rs)). They can appear in:

- **`WHERE <expr>`**: Keeps rows where `<expr>` evaluates to a [truthy](#3-truthiness-rules) value. Aggregate functions are not allowed in `WHERE`.
- **`GROUP BY <expr>, ...`**: Groups matched rows by the evaluated grouping key expression(s). Aggregate functions are not allowed in `GROUP BY`.
- **`HAVING <expr>`**: Filters grouped rows after aggregation (supports aggregates, grouped expressions, properties/`LABELS`/`PROPERTIES` of grouped entity variables, and `RETURN` aliases).
- **`ORDER BY <expr> [ASC | DESC], ...`**: Sorts rows by the evaluated expression result (ascending by default). Supports `RETURN` aliases as well as aggregates when grouping is active.
- **`RETURN <expr> [AS ?alias], ...`**: Projects computed values for each matched or grouped row.
  - Queries without a `MATCH` clause evaluate against a single unit row (e.g. `RETURN 1 + 2 AS ?sum`).
  - Aliases must begin with `?` (e.g. `AS ?total`). Without an alias, simple variables keep `?var`, property accesses keep `?var.key`, and compound expressions use their formatted expression string.
  - With `GROUP BY`, `RETURN *` projects the `GROUP BY` expressions (`RETURN *` is disallowed with global aggregation without `GROUP BY`).

---

## 2. Operator Precedence & Associativity

Operators are listed from **highest precedence** (binds tightest) to **lowest precedence** (binds loosest):

| Precedence (Binding Power) | Operator(s) | Fixity / Associativity | Category |
| :---: | :--- | :--- | :--- |
| Primary | Literals, `?var`, `NodeName` (`I1`, `_n<id>`, `0x...`, UUID), `_e<id>`, `LABELS(<expr>)`, `PROPERTIES(<expr>)`, `STR(<expr>)`, `LEN(<expr>)`, `COALESCE(<expr1>[, ...])`, `NORMALIZE(<expr>[, <form>])`, `REGEX(<text>, <pattern>[, <flags>])`, `EDIT_DISTANCE(<expr1>, <expr2>[, <metric>])`, `(expr)` | Atomic / Call / Grouping | Primary |
| 80 | `.key` | Postfix | Property access |
| 60 | `+expr`, `-expr` | Prefix (unary) | Unary sign |
| 55 | `*`, `/`, `%` | Infix, left-associative | Arithmetic (multiplicative) |
| 50 | `+`, `-` | Infix, left-associative | Arithmetic (additive) |
| 40 | `==`, `=`, `!=`, `<>`, `<`, `<=`, `>`, `>=` | Infix, left-associative | Comparison |
| 40 | `IS NULL`, `IS NOT NULL` | Postfix | Null check |
| 30 | `NOT expr` | Prefix (unary) | Logical negation |
| 20 | `AND` | Infix, left-associative | Logical conjunction |
| 10 | `OR` | Infix, left-associative | Logical disjunction |

Keyword operators (`AND`, `OR`, `NOT`, `IS`, `NULL`, `true`, `false`) are **case-insensitive**.

> **Precedence notes:**
> - `NOT` (30) binds looser than comparisons and `IS NULL` (40), and tighter than `AND` (20) and `OR` (10). Thus `NOT ?i.count < 0` parses as `NOT (?i.count < 0)`, and `NOT ?i.note IS NULL` parses as `NOT (?i.note IS NULL)`.
> - `AND` (20) binds tighter than `OR` (10), so `A OR B AND C` parses as `A OR (B AND C)`.
> - Use parentheses `(...)` to override precedence.

---

## 3. Truthiness Rules

`tucodb` uses **two-valued truthiness** (not SQL three-valued logic) in boolean contexts (`WHERE`, `AND`, `OR`, `NOT`). Any `Value` can be evaluated as a boolean according to `is_truthy`:

| Value Type | Truthy (`true`) | Falsy (`false`) |
| :--- | :--- | :--- |
| `Null` | Never | Always (`null`) |
| `Bool` | `true` | `false` |
| `Int` | Non-zero (`!= 0`, including negative integers) | `0` |
| `Double` | Non-zero and not `NaN` | `0.0` or `NaN` |
| `Decimal` | Non-zero internal value | `0` |
| `String` | Non-empty (`len > 0`) | Empty string (`""`) |
| `Node`, `Edge`, `Label`, `Key`, `DateTime` | Always | Never |
| `List` | Non-empty | Empty list (`[]`) |
| `Dict` | Non-empty | Empty dictionary (`{}`) |

Because `null` is falsy, `NOT null` evaluates to `true`.

---

## 4. Primary Expressions

### 4.1 Literals

| Literal Kind | Syntax Examples | Runtime `Value` | Notes |
| :--- | :--- | :--- | :--- |
| **Integer** | `42`, `0`, `-7` | `Value::Int(i64)` | Signed 64-bit integer. |
| **Double** | `3.5`, `0.0`, `-2.25` | `Value::Double(f64)` | Requires digits on both sides of `.`. |
| **String** | `"hello"`, `'world'` | `Value::String` | Single or double quotes. Escapes `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'`; any other `\x` keeps its backslash. NULs are kept wherever they occur (`"a\0"` != `"a"`). Same rules as `.qm` import ([`string_escape.rs`](../../src/catalog/string_escape.rs)). |
| **Raw String** | `r"^\d{4}-\d{2}-\d{2}$"`, `r'a\nb'`, `r#"say "hi""#`, `R##"a"#b"##` | `Value::String` | Prefixed with `r` or `R` and zero or more `#` delimiters around `"..."` or `'...'`. Backslashes are preserved verbatim with no escape processing (useful for regex patterns and file paths); use `#` delimiters to embed quotes. Accepted everywhere string literals are valid in MQL. |
| **Boolean** | `true`, `false`, `TRUE`, `FALSE` | `Value::Bool(bool)` | Case-insensitive keywords. |
| **Null** | `null`, `NULL` | `Value::Null` | Case-insensitive keyword. |
| **Date** | `date("2026-12-04")`, `date("2026-12-04-03:00")` | `Value::DateTime(DateTime)` | XSD `xsd:date` (`-?YYYY+-MM-DD[Z|[+-]HH:MM]`). Case-insensitive constructor. |
| **Time** | `time("09:00:00")`, `time("09:14:00.500Z")` | `Value::DateTime(DateTime)` | XSD `xsd:time` (`hh:mm:ss[.s+][Z|[+-]HH:MM]`). Case-insensitive constructor. |
| **DateTime** | `datetime("2026-12-04T09:14:00.500Z")`, `dateTime("2002-05-30T09:00:00")` | `Value::DateTime(DateTime)` | XSD `xsd:dateTime` (also `dateTimeStamp("...")` requiring an explicit timezone). |
| **Decimal** | `decimal("19.99")`, `DECIMAL(42)`, `decimal(2.675)` | `Value::Decimal(Decimal)` | Exact fixed-point number with 4 fractional digits (range about ±922 trillion). A string argument (`[+-]digits[.digits]`, no exponent) is parsed exactly; a Double argument uses its shortest decimal digits, so `decimal(2.675)` is exactly `2.675`. Digits past the 4th round half-to-even (`decimal("0.00005")` is `0`, `decimal("0.00015")` is `0.0002`). Invalid or out-of-range input is a query error. Displayed without trailing zeros (`2.75`, `3`). Case-insensitive constructor; also accepted in `INSERT` property maps and `.qm` import. |
| **List** | `[]`, `[1, "two", ?x.score + 1]` | `Value::List(Arc<Vec<Value>>)` | Comma-separated expressions (optional trailing comma). Constant lists fold at parse time; dynamic elements evaluate per row. Also accepted in `MATCH` inline properties and `INSERT`/`SET`. |
| **Dict** | `{}`, `{a: 1, "b c": ?x.name}` | `Value::Dict(Arc<BTreeMap<String, Value>>)` | Comma-separated `key: expr` pairs (identifier or string keys; quote keywords like `"count"`; optional trailing comma; last key wins on duplicates). Constant dicts fold at parse time; dynamic values evaluate per row. Also accepted in `MATCH` inline properties and `INSERT`/`SET`. |
| **Tensor** | `tensor([1.0, 2.5])`, `tensor([1, 2], FLOAT64)` | `Value::Tensor(Tensor)` | Dense vector of 2 to 65,536 finite number literals. The optional datatype is `FLOAT32` (default, alias `F32`) or `FLOAT64` (aliases `F64`, `DOUBLE`). Displayed in the same form, always with the datatype: `tensor([1.0, 2.5], FLOAT32)`; shell tables shorten tensors of more than 8 elements, CSV output does not. Case-insensitive; also accepted in `INSERT` property maps and `.qm` import. |

**Example:**
```mql
RETURN 42 AS ?n, -2.25 AS ?f, "hello" AS ?s, true AS ?b, null AS ?empty
```

### 4.2 Variables

- **Syntax:** `?<name>` (letters, digits, and `_`)
- **Behavior:** Evaluates to the current row's bound `Value` for `?name`. If a variable was never bound in the query, it evaluates to `null`.

**Example:**
```mql
MATCH (?i :Item)
RETURN ?i
```

### 4.3 Fixed Node & Edge References

Bare identifiers without `?` inside an expression resolve to fixed graph entity literals:

- **Fixed named node (String):** `I1` — looked up in the graph catalog at parse time and lowered to `Value::Node(NodeId)`. If the identifier does not match any node in the database, parsing fails with an error (reminding that variables must start with `?`).
- **Fixed `uint64` node name:** `_n<u64>` (e.g. `_n0`, `_n1`) — looked up in the graph catalog (`name_node` index) and lowered to `Value::Node(NodeId)`.
- **Fixed HEX node name:** `0x<hex-digits>` (e.g. `0xFACADE`, `0x010203040506070809`) — normalized and looked up in the graph catalog (`name_node` index) and lowered to `Value::Node(NodeId)`.
- **Fixed UUID node name:** `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (e.g. `f47ac10b-58cc-4372-a567-0e02b2c3d479`) — decoded to 16 bytes, looked up in the graph catalog (`name_node` index), and lowered to `Value::Node(NodeId)`.
- **Fixed edge ID:** `_e<u64>` (e.g. `_e0`) — lowered to `Value::Edge(EdgeId)`.

**Example:**
```mql
MATCH (?a :Item)-[?e :Links]->(?b :Item)
WHERE ?a == I1 AND ?e == _e0
RETURN ?a, ?b, ?e
```

### 4.4 Built-in Functions

#### `LABELS(<expr>)`

- **Syntax:** `LABELS(<expr>)` (case-insensitive function name, single argument)
- **Behavior:**
  - When `<expr>` evaluates to a `Value::Node`, returns a `Value::List` of `Value::String` label names attached to that node (0 or more elements), **always sorted in ascending lexicographical (UTF-8 byte) order** (or an empty list `[]` if the node has no labels).
  - When `<expr>` evaluates to a `Value::Edge`, returns a single-element `Value::List` containing the edge's label as a `Value::String` (e.g., `["Married"]`).
  - The canonical sorted order for nodes is independent of the order labels appear in the input graph or internal label ID assignment. As a result, `LABELS(?x) == LABELS(?y)` and `LABELS(?x) != LABELS(?y)` behave as order-independent label-set comparisons (e.g., a node declared `:City :Capital` returns `["Capital", "City"]`), and `ORDER BY LABELS(?x)` is deterministic.
  - Returns `null` when `<expr>` evaluates to `null` or any non-entity value (such as a string, number, or boolean).
  - When `LABELS(?var)` appears in `WHERE` or `ORDER BY`, `RETURN *` projects it automatically under the column name `?.LABELS(?var)`.

**Examples:**
```mql
MATCH (?x)
RETURN LABELS(?x)

MATCH (?x)-[?e]->(?y)
RETURN LABELS(?e) AS ?l

MATCH (?x)->(?y)
WHERE LABELS(?x) != LABELS(?y)
RETURN *
```

#### `PROPERTIES(<expr>)`

- **Syntax:** `PROPERTIES(<expr>)` (case-insensitive function name, single argument)
- **Behavior:**
  - When `<expr>` evaluates to a `Value::Node` or `Value::Edge`, returns a `Value::Dict` mapping each property key (`String`) to its `Value` (e.g., `{"age": 10, "name": "John Doe"}`), or an empty dictionary `{}` if the entity has no properties.
  - Keys in the returned dictionary are **always sorted in ascending lexicographical (UTF-8 byte) order** (backed by `BTreeMap`), independent of the order properties appear in the input graph or internal key ID assignment. As a result, `PROPERTIES(?x) == PROPERTIES(?y)` and `PROPERTIES(?x) != PROPERTIES(?y)` behave as order-independent map comparisons, and `ORDER BY PROPERTIES(?x)` is deterministic.
  - Returns `null` when `<expr>` evaluates to `null` or any non-entity value (such as a string, number, or boolean).
  - When `PROPERTIES(?var)` appears in `WHERE` or `ORDER BY`, `RETURN *` projects it automatically under the column name `?.PROPERTIES(?var)`.

**Examples:**
```mql
MATCH (?x)
RETURN ?x, PROPERTIES(?x)

MATCH (?x)-[?e]->(?y)
RETURN PROPERTIES(?e) AS ?props

MATCH (?x)->(?y)
WHERE PROPERTIES(?x) != PROPERTIES(?y)
RETURN *
```

#### `STR(<expr>[, <include_edges>])`

- **Syntax:** `STR(<expr>)` or `STR(<expr>, <include_edges>)` (case-insensitive function name, 1 or 2 arguments; `<include_edges>` must be a boolean, default `false`)
- **Behavior:**
  - Converts any non-null value into a `Value::String`:
    - `String` — returned unchanged (no extra quotes).
    - `Int`, `Double`, `Decimal`, `Bool` — standard textual representation (e.g. `"42"`, `"2.5"`, `"2.75"`, `"true"`; `-0.0` formats as `"0"`).
    - `DateTime` / `Date` / `Time` — ISO-8601 lexical string without wrapper (e.g. `"2026-01-15"`, `"12:30:00"`).
    - `Node` — plain node name (`"I1"`, `"_n42"`, `"0xDEADBEEF"`, or UUID string).
    - `Edge` — `"_e<id>"`.
    - `Path` — `(A)-[:Knows]->(B)` by default, or `(A)-[_e0 :Knows]->(B)` when `<include_edges>` is `true`.
    - `List`, `Dict`, `Tensor` — formatted collection/array string (e.g. `["Item"]`, `{"a": 1}`, and `[1.0, 2.0]` for a tensor); nested paths honor `<include_edges>`.
  - Returns `null` when `<expr>` evaluates to `null`.

**Examples:**
```mql
MATCH (?i :Item)
WHERE REGEX(STR(?i.count), r"^1")
RETURN STR(?i) AS ?id, STR(?i.count) AS ?count_str

MATCH (A)=[ANY SHORTEST ?p :_+]=>(?b)
RETURN STR(?p, true) AS ?path_with_edges
```

#### `LEN(<expr>)`

- **Syntax:** `LEN(<expr>)` (case-insensitive function name, single argument)
- **Behavior:**
  - Returns the length of `<expr>` as a `Value::Int` for supported value types:
    - `String` — number of Unicode scalar values (`char`, e.g. `LEN("café")` → `4`, `LEN("")` → `0`).
    - `List` — number of elements (`LEN([1, 2, 3])` → `3`, `LEN([])` → `0`).
    - `Dict` — number of key-value entries (`LEN(PROPERTIES(?x))` → property count, `LEN({})` → `0`).
    - `Tensor` — number of elements / dimensionality (`LEN(tensor([1, 2, 3]))` → `3`).
    - `Path` — number of edges (hops) in the path (`0` for a 0-hop path `(a)`).
  - Returns `null` when `<expr>` evaluates to `null` or any other type (`Int`, `Double`, `Decimal`, `Bool`, `DateTime`, `Node`, `Edge`, `Label`, `Key`).

**Examples:**
```mql
MATCH (?i :Item)
WHERE LEN(?i.name) >= 5
ORDER BY LEN(?i.name) DESC, ?i
RETURN ?i, ?i.name, LEN(?i.name) AS ?name_len, LEN(PROPERTIES(?i)) AS ?prop_count

MATCH (A)=[ALL SHORTEST WALKS ?p :Knows*]=>(?b)
WHERE LEN(?p) <= 3
RETURN ?b, LEN(?p) AS ?hops
```

#### `COALESCE(<expr1>[, <expr2>, ...])`

- **Syntax:** `COALESCE(<expr1>[, <expr2>, ...])` (case-insensitive function name, 1 or more arguments)
- **Behavior:**
  - Evaluates arguments left to right with **short-circuiting** and returns the first argument that is not `null`.
  - Returns `null` if every argument evaluates to `null`.
  - Checks `IS NOT NULL` rather than [truthiness](#3-truthiness-rules): falsy non-null values (`0`, `0.0`, `false`, `""`, `[]`, `{}`) are returned immediately and do **not** fall through to later arguments.
  - Usable anywhere an expression is accepted (`RETURN`, `LET`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `INSERT`, and `SET`).

**Examples:**
```mql
MATCH (?i :Item)
LET ?display = COALESCE(?i.note, ?i.tag, ?i.name, "unnamed")
WHERE COALESCE(?i.count, 0) >= 0
ORDER BY COALESCE(?i.score, -1.0) DESC
RETURN ?i, ?display, COALESCE(?i.active, true) AS ?is_active
```

#### `NORMALIZE(<expr>[, <form>])`

- **Syntax:** `NORMALIZE(<expr>)` or `NORMALIZE(<expr>, <form>)` (case-insensitive function name and form name, 1 or 2 arguments)
- **Behavior:**
  - Applies Unicode normalization (and optional case-folding / accent-folding) to a `Value::String`, returning `Value::String`.
  - When `<form>` is omitted, defaults to `"NFKD_CASEFOLD"`.
  - Supported `<form>` values (case-insensitive):
    - `"NFC"` — Unicode Canonical Decomposition followed by Canonical Composition.
    - `"NFD"` — Unicode Canonical Decomposition.
    - `"NFKC"` — Unicode Compatibility Decomposition followed by Canonical Composition.
    - `"NFKD"` — Unicode Compatibility Decomposition.
    - `"NFC_CASEFOLD"` — Full Unicode case-folding + `NFC` (preserves accents in precomposed form).
    - `"NFD_CASEFOLD"` — Full Unicode case-folding + `NFD` (preserves accents in decomposed form).
    - `"NFKC_CASEFOLD"` — Full Unicode case-folding + `NFKC` (folds compatibility forms like `"ﬁ"` → `"fi"`, preserves accents in precomposed form).
    - `"NFKD_CASEFOLD"` *(default)* — Full Unicode case-folding + `NFKD` (folds compatibility forms, preserves accents in decomposed form).
    - `"SEARCH"` — Diacritic removal + case-folding matching TucoDB's `TEXT`/`BM25` index normalizer (preserves Spanish `ñ`: `"San José"` → `"san jose"`, `"ESPAÑA"` → `"españa"`).
    - `"ASCII_FOLD"` — NFKD + combining-mark stripping + case-folding and common Latin folds (folds all diacritics including `ñ` → `n`: `"ESPAÑA"` → `"espana"`, `"Łódź"` → `"lodz"`).
  - Returns `null` if `<expr>` or `<form>` evaluates to `null` or a non-string value.
  - Unknown form names raise a query error (validated at parse time for string literals, and at execution time for `$param` or dynamic expressions).

**Examples:**
```mql
MATCH (?i :Item)
WHERE NORMALIZE(?i.name) == NORMALIZE("alpha")
RETURN ?i, NORMALIZE(?i.name, "NFC_CASEFOLD") AS ?norm

MATCH (?n :Place)
WHERE NORMALIZE(?n.city, "ASCII_FOLD") == "san jose"
RETURN ?n.city
```

#### `REGEX(<text>, <pattern>[, <flags>])`

- **Syntax:** `REGEX(<text>, <pattern>)` or `REGEX(<text>, <pattern>, <flags>)` (case-insensitive function name, 2 or 3 arguments)
- **Behavior:**
  - Tests whether `<text>` matches the regular expression `<pattern>` using substring (unanchored) matching; use `^` and `$` anchors for full-string matches.
  - Returns `Value::Bool(true)` on a match and `Value::Bool(false)` otherwise when all provided arguments evaluate to `Value::String`.
  - Returns `null` if `<text>`, `<pattern>`, or `<flags>` evaluates to `null` or a non-string value (e.g. missing property or integer). Because `null` is falsy, `WHERE REGEX(?x.key, ...)` excludes non-string and missing values.
  - Supported optional `<flags>` characters (combinable, e.g. `"is"`):
    - `i` — case-insensitive matching (Unicode-aware)
    - `m` — multi-line mode (`^` and `$` match line boundaries)
    - `s` — dot-all mode (`.` matches `\n`)
    - `x` — ignore whitespace and `#` comments in `<pattern>`
  - Invalid regex syntax or unknown flag characters raise a query error (validated at parse time for string literals, and at execution time for `$param` or dynamic expressions).
  - Constant literal patterns are compiled once at plan time; dynamic patterns/flags (`$param` or expressions) are cached across rows.

**Examples:**
```mql
MATCH (?x)
WHERE REGEX(?x.key, r"^\d{4}-\d{2}-\d{2}$", "i")

MATCH (?i :Item)
WHERE REGEX(?i.name, r"^(alpha|beta)$", "i")
RETURN ?i, ?i.name
```

#### `EDIT_DISTANCE(<expr1>, <expr2>[, <metric>])`

- **Syntax:** `EDIT_DISTANCE(<expr1>, <expr2>)` or `EDIT_DISTANCE(<expr1>, <expr2>, <metric>)` (case-insensitive function name and metric name, 2 or 3 arguments)
- **Behavior:**
  - Computes string edit distance over Unicode scalar values (`char`) between `<expr1>` and `<expr2>`.
  - When `<metric>` is omitted, defaults to `"LEVENSHTEIN"`.
  - Supported `<metric>` values (case-insensitive):
    - `"LEVENSHTEIN"` (default) — minimum single-character insertions, deletions, and substitutions (`Value::Int`).
    - `"DAMERAU"` (alias `"DAMERAU_LEVENSHTEIN"`) — unrestricted Damerau-Levenshtein distance adding adjacent character transpositions (`Value::Int`).
    - `"LCS"` — Longest Common Subsequence (indel) distance, $|a| + |b| - 2 \cdot \text{LCS}(a, b)$ (`Value::Int`).
    - `"HAMMING"` — strict Hamming distance (number of differing positions); returns `null` if the two strings have different character lengths (`Value::Int` or `null`).
    - `"JARO"` — Jaro distance, $1 - \text{jaro\_similarity}(a, b)$, in `[0.0, 1.0]` (`Value::Double`, `0.0` = identical).
    - `"JARO_WINKLER"` — Jaro-Winkler distance ($p = 0.1$, max prefix length $4$), in `[0.0, 1.0]` (`Value::Double`, `0.0` = identical).
  - Returns `null` if `<expr1>`, `<expr2>`, or `<metric>` evaluates to `null` or a non-string value.
  - Unknown metric names raise a query error (validated at parse time for string literals, and at execution time for `$param` or dynamic expressions).

**Examples:**
```mql
MATCH (?i :Item)
WHERE EDIT_DISTANCE(?i.name, "Beta") <= 2
ORDER BY EDIT_DISTANCE(?i.name, "Beta")
RETURN ?i, ?i.name, EDIT_DISTANCE(?i.name, "Beta") AS ?dist

MATCH (?i :Item)
RETURN
    ?i.name,
    EDIT_DISTANCE(?i.name, "Beta", "DAMERAU") AS ?damerau,
    EDIT_DISTANCE(?i.name, "Beta", "LCS") AS ?lcs,
    EDIT_DISTANCE(?i.name, "Beta", "HAMMING") AS ?hamming,
    EDIT_DISTANCE(?i.name, "Beta", "JARO_WINKLER") AS ?jw
```

#### `BM25_SCORE(<object>, <index_name>, <query>[, <k1>[, <b>]])`

- **Syntax:** `BM25_SCORE(<object>, <index_name>, <query>)` with up to two optional scoring
  overrides (case-insensitive function name, 3 to 5 arguments).
- **Behavior:**
  - Returns the exact Okapi BM25 score of `<object>` (a node or edge) under the named BM25
    index as a `Value::Double` (≥ 0, higher is better) — bit-identical to the score
    `CALL BM25_SEARCH` gives the same entity for the same query and parameters.
  - The query text is analyzed with the index's own normalization, tokenization and stopwords;
    `k1` and `b` override the index's scoring parameters for this call only.
  - Returns `null` when `<object>` is `null`, is of the wrong node/edge kind for the index, or
    has no value the index holds postings for (missing property, non-string value, or text with
    no kept tokens). Returns `0.0` when the object is indexed but matches no query term.
  - An unknown index name is a query error (at plan time for a literal name); a non-string
    query or invalid `k1`/`b` is an error.
  - Composes with `LET`, `WHERE`, `ORDER BY`, arithmetic and vector-distance functions; see the
    [Search guide §3.3](search.md#33-scoring-with-bm25_score) for recipes (re-scoring joins,
    top-k, manual hybrid fusion, weighted multi-field).

**Examples:**
```mql
MATCH (?p :Paper)
LET ?s = BM25_SCORE(?p, "paper_bm25", "graph database")
WHERE ?s > 0
ORDER BY ?s DESC
RETURN ?p.title, ?s
LIMIT 10

MATCH (?p :Paper)
RETURN ?p.title, 0.7 * BM25_SCORE(?p, "paper_bm25", $q) + 0.3 * COSINE_SIMILARITY($v, ?p.emb) AS ?s
ORDER BY ?s DESC
LIMIT 10
```

### 4.5 Parenthesized Grouping

- **Syntax:** `(<expr>)`
- **Behavior:** Evaluates `<expr>` and returns its value unchanged; used to override operator precedence.

---

## 5. Property Access

### `?var.key`

- **Syntax:** `<var>.<key>` (postfix, precedence 80)
- **Behavior:**
  - Fetches property `<key>` on the `Node` or `Edge` bound to `<var>`.
  - Returns `null` if:
    - the node or edge does not have that property,
    - the property key does not exist anywhere in the database, or
    - `<var>` is bound to `null` or a non-entity value.
  - Property access is only allowed on a variable (including a parenthesized variable such as `(?i).name`, since parentheses unwrap to the inner expression). Accessing a property on a literal or computed expression (e.g. `(?i.count + 1).name`) produces a parse error.

**Example:**
```mql
MATCH (?a :Item)-[?e :Links]->(?b :Item)
RETURN ?a.name, ?e.weight, ?b.note
```

---

## 6. Unary Operators

### 6.1 Unary Plus (`+expr`)

- **Syntax:** `+<expr>` (prefix, precedence 60)
- **Behavior:** Acts as a pass-through identity operator — evaluates and returns `<expr>` unchanged for any value type.

**Example:**
```mql
MATCH (?i :Item)
RETURN +?i.count AS ?same_count
```

### 6.2 Unary Minus (`-expr`)

- **Syntax:** `-<expr>` (prefix, precedence 60)
- **Behavior:**
  - When `-` is immediately followed by an ASCII digit (e.g. `-7`, `-2.25`), the lexer scans it directly as a negative numeric literal.
  - Otherwise (e.g. `-?i.count`, `-(?i.count + 2)`), the parser lowers `-<expr>` to `0 - <expr>`.
  - Negates `Int` (returning `Int`) and `Double` (returning `Double`).
  - Returns `null` for `null` or any non-numeric operand (such as strings or booleans).

> **Lexer spacing note:** Because `-` followed directly by a digit is lexed as a negative literal, always write binary subtraction with a space after `-` when the right-hand side is a numeric literal (e.g. `?i.count - 5`, not `?i.count -5`).

**Example:**
```mql
MATCH (?i :Item)
RETURN -?i.count AS ?neg_count, -(?i.count + 2) AS ?neg_sum
```

### 6.3 Logical Negation (`NOT expr`)

- **Syntax:** `NOT <expr>` (prefix, precedence 30, case-insensitive)
- **Behavior:** Evaluates `<expr>` using [truthiness rules](#3-truthiness-rules) and returns the negated `Value::Bool`.
  - `NOT true` → `false`
  - `NOT false` → `true`
  - `NOT null` → `true`
  - `NOT 0` → `true`, `NOT 10` → `false`
  - `NOT ""` → `true`, `NOT "abc"` → `false`
  - Can be chained (e.g. `NOT NOT ?i.count` coerces any value to its `Bool` truthiness).
  - Note: `!` is **not** a unary negation operator (use `NOT`).

**Example:**
```mql
MATCH (?i :Item)
WHERE NOT ?i.active
RETURN ?i, NOT ?i.count < 0 AS ?non_negative
```

---

## 7. Arithmetic Operators

#### Numeric types

Arithmetic works on `Int`, `Decimal` and `Double`. With mixed operands:

| Operands | Result |
| :--- | :--- |
| Any `Double` operand | `Double` |
| `Decimal` with `Decimal` or `Int` (no `Double`) | Exact `Decimal`; `*` and `/` round half-to-even to 4 places |
| `Int` with `Int` | `Int`, except `/`, which always gives a `Double` |

An `Int` or `Decimal` result that does not fit promotes to `Double`. A zero divisor, or any non-numeric operand (including `null`), gives `null`.

Binary arithmetic operators are infix and left-associative. `*`, `/` and `%` have precedence 55 and bind tighter than `+` and `-` (precedence 50), so `2 + 3 * 4` is `14`. Unary minus binds tighter still: `-?a * 2` is `(-?a) * 2`.

### 7.1 Addition (`+`)

- **Syntax:** `<lhs> + <rhs>`
- **Behavior:**
  - `Int + Int` → `Int`. If the sum overflows 64 bits, the result is the `Double` sum instead.
  - `Decimal + Decimal`, `Decimal + Int` → exact `Decimal` (`Double` if it does not fit).
  - `Double + Double` → `Double`
  - `Int + Double` or `Double + Int` → `Double` (promotes `Int` to `f64`)
  - Any other operand types — including `null`, `String`, `Bool`, `Node`, `Edge` — return `null`. (`+` does **not** concatenate strings.)

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.count IS NOT NULL
RETURN ?i, ?i.count + 5 AS ?plus_five, ?i.count + ?i.score AS ?mixed_sum
```

### 7.2 Subtraction (`-`)

- **Syntax:** `<lhs> - <rhs>`
- **Behavior:**
  - `Decimal - Decimal`, `Decimal - Int`, `Int - Decimal` → exact `Decimal` (`Double` if it does not fit).
  - `Int - Int` → `Int`. If the difference overflows 64 bits, the result is the `Double` difference instead. This also applies to unary minus (`-x` is `0 - x`), so `-(-9223372036854775807 - 1)` is a `Double`.
  - `Double - Double` → `Double`
  - `Int - Double` or `Double - Int` → `Double` (promotes `Int` to `f64`)
  - Any other operand types (including `null`) return `null`.
  - Left-associative: `10 - 3 - 2` evaluates as `(10 - 3) - 2 = 5`.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.count IS NOT NULL
RETURN ?i, ?i.count - 3 AS ?minus_three, ?i.score - ?i.count AS ?diff
```

### 7.3 Multiplication (`*`)

- **Syntax:** `<lhs> * <rhs>`
- **Behavior:**
  - `Int * Int` → `Int`. If the product overflows 64 bits, the result is the `Double` product instead.
  - `Decimal * Decimal` → `Decimal` rounded half-to-even (`decimal("0.0003") * decimal("0.5")` is `0.0002`); `Decimal * Int` → exact `Decimal`.
  - Any `Double` operand → `Double`
  - Any other operand types (including `null`) return `null`.

### 7.4 Division (`/`)

- **Syntax:** `<lhs> / <rhs>`
- **Behavior:**
  - Two `Int`s give a `Double`: `7 / 2` is `3.5` and `6 / 3` is `2.0`.
  - With a `Decimal` operand (and no `Double`), the quotient is a `Decimal` rounded half-to-even: `decimal(1) / 3` is `0.3333`, `10 / decimal(4)` is `2.5`.
  - Any `Double` operand gives a `Double`.
  - Division by zero (`0` or `0.0`) returns `null`.
  - Any non-numeric operand (including `null`) returns `null`.
  - Left-associative: `20 / 2 / 5` evaluates as `(20 / 2) / 5 = 2.0`.

### 7.5 Modulo (`%`)

- **Syntax:** `<lhs> % <rhs>`
- **Behavior:**
  - Remainder with the sign of the dividend (truncated division): `-7 % 2` is `-1`, `7 % -2` is `1`.
  - `Int % Int` → `Int`; with a `Decimal` operand (and no `Double`) → exact `Decimal` (`decimal("-7.5") % 2` is `-1.5`). Any `Double` operand gives a `Double` remainder: `7.5 % 2` is `1.5`.
  - A zero divisor (`0` or `0.0`) returns `null`.
  - Any non-numeric operand (including `null`) returns `null`.

> **Lexer note:** `//` starts a line comment, so write division with spaces (`?a / ?b`), never as `?a//?b`.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.count * 2 > 10
RETURN ?i, ?i.count * ?i.score AS ?product, ?i.count / 4 AS ?quarter, ?i.count % 10 AS ?last_digit
```

---

## 8. Comparison Operators

All comparison operators are infix, left-associative, precedence 40, and always return `Value::Bool`.

### 8.1 Equality (`==`, `=`) and Inequality (`!=`, `<>`)

- **Syntax:**
  - Equality: `<lhs> == <rhs>` or `<lhs> = <rhs>` (synonymous)
  - Inequality: `<lhs> != <rhs>` or `<lhs> <> <rhs>` (synonymous)
- **Behavior:**
  - **Numbers compare by value** across `Int`, `Double` and `Decimal`: `10 == 10.0`, `decimal(10) == 10` and `decimal("0.1") == 0.1` are all **`true`**.
    - `Int` vs `Double` and `Int` vs `Decimal` are exact: `9007199254740993 == 9007199254740992.0` is `false`, although both round to the same `f64`.
    - `Decimal` vs `Double` converts the Decimal to the nearest `f64` (correctly rounded, like PostgreSQL), so an integral Decimal converts exactly like the equal `Int`. Above about 450 billion, adjacent Decimals share one `f64`, so two different Decimals can both equal the same Double.
    - `NaN` is never equal to anything, including another `NaN` and inside lists (`[NaN] == [NaN]` is `false`).
  - Other values are equal only if they have the same type and value; values of different types (e.g. `"5" == 5`) are **not** equal. `date`/`datetime` values compare as instants. Lists and dicts compare element by element **including element types**.
  - `null == null` evaluates to **`true`**; `null != null` evaluates to **`false`**; `null != 10` evaluates to **`true`**.
  - Inline property maps use the same rule: `(?x {price: 5})` matches `5`, `5.0` and `decimal(5)`.
  - `DISTINCT`, `GROUP BY` and `UNION` deduplication stay type-strict: `5` and `5.0` are separate rows or groups. They treat all `NaN`s as one value (one row / group, like `null`), and `0.0` and `-0.0` as one value. Hash joins follow `==`: `null` keys match each other (two entities both missing a property join on it, exactly as the `WHERE` filter would), and a `NaN` key matches nothing. A hash join returns exactly the pairs a row-by-row `==` would, including both Decimals that equal one large Double.
- **Indexing:** `?x.k == <literal or $param>` in a `WHERE` conjunction is answered from the property index, like an inline `{k: v}` map. A number looks up each equal stored encoding (Int, Double, Decimal) that the key actually holds, so a key stored with one numeric type costs a single index seek.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.count == 10 AND ?i.name <> "Alpha"
RETURN ?i, ?i.note == null AS ?no_note
```

### 8.2 Ordering Comparisons (`<`, `<=`, `>`, `>=`)

- **Syntax:** `<lhs> < <rhs>`, `<lhs> <= <rhs>`, `<lhs> > <rhs>`, `<lhs> >= <rhs>`
- **Behavior:** Uses `Value::partial_cmp` ([`src/catalog/value.rs`](../../src/catalog/value.rs)):
  - **Same type:**
    - `Int`, `Double`, `Decimal`: numeric order.
    - `DateTime`: chronological UTC timeline order. `date` (anchored at `00:00:00.000`) and `datetime` share a single timeline and compare directly across types and timezones (e.g. `date("2000-01-01") == datetime("2000-01-01T00:00:00")`, `datetime("2026-12-04T06:14:00.500-03:00") == datetime("2026-12-04T09:14:00.500Z")`). `time` compares by UTC-normalized time-of-day and sorts after `date`/`datetime`.
    - `Bool`: `false < true`.
    - `String`: lexicographical UTF-8 byte order (e.g. `"Alpha" < "Delta"`).
    - `Node`, `Edge`, `Label`, `Key`, `List`, `Dict`: ordered by internal ID / element-wise / sorted key-value order.
  - **Mixed numeric (`Int`, `Double`, `Decimal`):** Compares numerically (so `10 <= 10.0` and `10 >= 10.0` are both `true`, `-5 < -1.5` is `true`, and `decimal("4.5") < 5`), consistently with `==`. `Int` vs `Double` and `Int` vs `Decimal` are exact; `Decimal` vs `Double` converts the Decimal to `f64`. `ORDER BY` uses the same order, so mixed numeric values sort on one scale.
  - **`NaN`:** Unordered in comparisons: `NaN < x`, `NaN > x`, `NaN <= NaN` are all `false`. `ORDER BY` (and `ORDER BY ... LIMIT`) still needs a total order, so it sorts `NaN` after every other number and before booleans, all `NaN`s equal; `DESC` reverses this.
  - **`Null` ordering:** `Null` is strictly smaller than every non-`Null` value (`null < -100`, `null < false`, and `null <= ""` are all `true`). This applies to comparison operators only: `ORDER BY` sorts `Null` last in both directions.
  - **Other cross-type comparisons:** Ordered by variant type rank:
    `Null (0) < Int (1) < Double (2) < Decimal (3) < Bool (4) < DateTime (5) < String (6) < Node (7) < Edge (8) < Label (9) < Key (10) < List (11) < Dict (12)`.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.count IS NOT NULL AND ?i.count >= 0 AND ?i.score < 10.0
RETURN ?i, ?i.name
```

> **Tip:** Because `null` compares less than any number (e.g. `null < 10` is `true`), combine upper-bound filters with `?x.prop IS NOT NULL` when missing properties should be excluded.

---

## 9. Null Checks

### 9.1 `IS NULL`

- **Syntax:** `<expr> IS NULL` (postfix, precedence 40, case-insensitive)
- **Behavior:** Desugars to `<expr> == null`. Returns `true` if `<expr>` evaluates to `Value::Null` (missing property, unbound variable, `null` literal, or arithmetic type mismatch), and `false` otherwise.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.note IS NULL
RETURN ?i
```

### 9.2 `IS NOT NULL`

- **Syntax:** `<expr> IS NOT NULL` (postfix, precedence 40, case-insensitive)
- **Behavior:** Desugars to `<expr> != null`. Returns `true` if `<expr>` evaluates to any non-`Null` value, and `false` if it evaluates to `Value::Null`.

**Example:**
```mql
MATCH (?a :Item)-[?e :Links]->(?b :Item)
WHERE ?e.weight IS NOT NULL
RETURN ?a, ?b, ?e.weight
```

---

## 10. Logical Operators

### 10.1 `AND`

- **Syntax:** `<lhs> AND <rhs>` (infix, left-associative, precedence 20, case-insensitive)
- **Behavior:**
  - Evaluates `<lhs>` for [truthiness](#3-truthiness-rules).
  - **Short-circuits:** if `<lhs>` is falsy, immediately returns `Value::Bool(false)` without evaluating `<rhs>`.
  - Otherwise evaluates `<rhs>` for truthiness and returns `Value::Bool(is_truthy(rhs))`.
  - Always returns a `Bool` (even when operands are non-boolean values such as integers or strings).

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.active AND ?i.count > 0
RETURN ?i
```

### 10.2 `OR`

- **Syntax:** `<lhs> OR <rhs>` (infix, left-associative, precedence 10, case-insensitive)
- **Behavior:**
  - Evaluates `<lhs>` for [truthiness](#3-truthiness-rules).
  - **Short-circuits:** if `<lhs>` is truthy, immediately returns `Value::Bool(true)` without evaluating `<rhs>`.
  - Otherwise evaluates `<rhs>` for truthiness and returns `Value::Bool(is_truthy(rhs))`.
  - Always returns a `Bool`.

**Example:**
```mql
MATCH (?i :Item)
WHERE ?i.active OR ?i.count == 10
RETURN ?i
```

---

## 11. Aggregate Functions, `GROUP BY`, and `HAVING`

Aggregate functions reduce multiple rows within each `GROUP BY` bucket (or across all matched rows for implicit global aggregation) into a single summary value. Function names are **case-insensitive**.

| Function | Syntax | Empty / All-`NULL` Result | Behavior |
| :--- | :--- | :---: | :--- |
| **`COUNT(*)`** | `COUNT(*)` | `0` (`Int`) | Counts all rows in the group, including rows containing `null`. |
| **`COUNT(DISTINCT *)`** | `COUNT(DISTINCT *)` | `0` (`Int`) | Counts distinct bindings of all named variables in scope within the group (rows containing `null` are preserved as distinct tuples). |
| **`COUNT`** | `COUNT([DISTINCT] <expr>)` | `0` (`Int`) | Counts non-`null` values of `<expr>` (deduplicated when `DISTINCT` is specified). |
| **`SUM`** | `SUM([DISTINCT] <expr>)` | `null` | Sums numeric values (`Int`, `Decimal`, `Double`) with the same rules as `+`: pure `Int` stays `Int`, `Decimal` mixed with `Int` stays an exact `Decimal`, and any `Double` gives a `Double` (as does an overflow). Skips `null`, `NaN`, and non-numeric values. |
| **`AVG`** | `AVG([DISTINCT] <expr>)` | `null` | Arithmetic mean of numeric values (`Int`, `Decimal`, `Double`) as `Double`. Skips `null`, `NaN`, and non-numeric values. |
| **`MIN`** | `MIN([DISTINCT] <expr>)` | `null` | Smallest non-`null`, non-`NaN` value according to `Value::partial_cmp`. |
| **`MAX`** | `MAX([DISTINCT] <expr>)` | `null` | Largest non-`null`, non-`NaN` value according to `Value::partial_cmp`. |
| **`COLLECT`** | `COLLECT([DISTINCT] <expr>)` | `[]` (`List`) | Collects non-`null` values into a `Value::List` (preserving insertion order; deduplicated with `DISTINCT`). |

### Scoping & Validation Rules

- **Implicit global aggregation:** When aggregate functions or `HAVING` appear without `GROUP BY`, all input rows form a single group. If the input has 0 rows, 1 row is still emitted (`COUNT` → `0`, `COLLECT` → `[]`, `SUM`/`AVG`/`MIN`/`MAX` → `null`) before `HAVING` is evaluated.
- **Valid post-group expressions (`HAVING`, `ORDER BY`, `RETURN`):** Every non-aggregate variable reference must either match a `GROUP BY` expression directly, or be a property access (`?v.key`) / `LABELS(?v)` / `PROPERTIES(?v)` on a grouped entity variable `?v` (`GROUP BY ?v`). Unrelated ungrouped variables raise a validation error.
- **`HAVING` with `RETURN` aliases:** `HAVING` (and `ORDER BY`) may reference `RETURN` aliases directly (e.g. `HAVING ?cnt >= 3 ... RETURN COUNT(*) AS ?cnt`). `HAVING` lowers to a dedicated `OpHaving` / `Having` operator in `EXPLAIN` output.
- **Disallowed placements:** Nested aggregates (e.g. `SUM(COUNT(*))`), aggregates in `WHERE`, and aggregates in `GROUP BY` are rejected at parse time.

**Example:**
```mql
MATCH (?p :Person)
GROUP BY ?p.city
HAVING ?cnt >= 3 AND AVG(?p.age) > 30
ORDER BY ?cnt DESC, ?p.city ASC
RETURN ?p.city AS ?city,
       COUNT(*) AS ?cnt,
       COUNT(DISTINCT ?p.tag) AS ?tags,
       AVG(?p.age) AS ?avg_age,
       COLLECT(DISTINCT ?p.tag) AS ?tag_list
```

---

## 12. Running the Expression Integration Tests

All expression integration tests live under [`integration_tests/expressions/`](../../integration_tests/expressions/) and are grouped by feature folder (`literals/`, `functions/`, `property_access/`, `arithmetic/`, `comparisons/`, `null_checks/`, `boolean/`, `precedence/`, `clauses/`, and `errors/`).

Run only the expression suite:

```powershell
# Windows
scripts\run-tests.cmd --no-color --failures-only expressions

# Unix / Git Bash
./scripts/run-tests.sh --no-color --failures-only expressions
```
