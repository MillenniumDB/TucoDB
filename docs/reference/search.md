# Search User Guide: Text Index, BM25, Nearest Neighbor & Hybrid Search

This guide explains how to use `tucodb`'s search features in MQL—when to choose each index or search mode, how to create and manage indexes, and how to write fast lexical, vector, and hybrid queries.

---

## 1. Choosing the Right Search Mode

| Feature | Best For | Query Mechanism | Ranked By |
| :--- | :--- | :--- | :--- |
| **Text Index** | Autocomplete, prefix matching, exact & typo-tolerant (fuzzy) lookup on names, titles, and short strings | `CALL TEXT_SEARCH(...)` | Token match count, edit distance, token coverage |
| **BM25 Sparse Search** | Ranked full-text search over prose, abstracts, notes, and articles | `CALL BM25_SEARCH(...)`; per-entity scoring with `BM25_SCORE(...)` | Okapi BM25 (TF saturation, IDF rarity, document length normalization) |
| **Nearest Neighbor (Vector)** | Semantic similarity search over dense embeddings (`tensor([...])`) | `ORDER BY COSINE_DISTANCE(...) LIMIT k` (and L2, L1, dot product) | Exact vector distance or dot product |
| **Hybrid Search** | Combining lexical precision (exact terms, IDs, rare jargon) with semantic vector recall | `CALL HYBRID_SEARCH(...)` | RRF, Min-Max Linear, or DBSF fusion |

All search procedures compose naturally with graph patterns (`MATCH`, `WHERE`, `LET`, `ORDER BY`, `RETURN`, `LIMIT`).

---

## 2. Text Index (Prefix & Fuzzy Search)

Use a **Text Index** for autocomplete, prefix search, and typo-tolerant matching on a single string property of nodes or edges.

### 2.1 Creating, Listing, and Dropping Text Indexes

```mql
CREATE TEXT INDEX "place_name_idx" WITH {
    property: "name",
    target: "node",
    normalization: "nfkdCasefold",
    tokenization: "wsSplitPunc"
}
```

*(Both `:` and `=` are accepted inside `WITH { ... }`.)*

**Options:**

| Option | Required | Default | Values |
| :--- | :---: | :--- | :--- |
| `property` | Yes | — | Name of the string property to index |
| `target` | No | `"node"` | `"node"` (`"nodes"`) or `"edge"` (`"edges"`) |
| `normalization` | No | `"nfkdCasefold"` | `"nfkdCasefold"` (lowercasing + diacritic stripping, preserving Spanish `ñ`) or `"identity"` |
| `tokenization` | No | `"wsSplitPunc"` | `"wsSplitPunc"`, `"wsRmPunc"`, `"wsKeepPunc"`, `"identity"` |

Inspect and drop indexes:

```mql
SHOW INDEX
SHOW TEXT INDEX
DROP TEXT INDEX "place_name_idx"
```

`SHOW INDEX` lists every created secondary index across all index types with columns `?name, ?type, ?target, ?property, ?options, ?stats` (where `?options` holds index-specific configuration and `?stats` holds live index counters such as `indexed_elements` and token counts). `SHOW TEXT INDEX` lists only text indexes with flat columns `?name, ?target, ?property, ?normalization, ?tokenization`.

### 2.2 Querying with `CALL TEXT_SEARCH`

```mql
CALL TEXT_SEARCH(index_name, query [, mode [, max_errors [, tokens]]])
  YIELD ?object, ?match, ?score, ?errors
```

- **`index_name`**: Name of a text index, or `"*"` to search across all text indexes.
- **`mode`** (default `"prefix"`):
  - `"match"` (or `"exact"`): exact token match (`max_errors` defaults to `0`).
  - `"prefix"`: prefix token match (`max_errors` defaults to `0`).
  - `"match_errors"` (or `"fuzzy"`): fuzzy exact match (`max_errors` defaults to `1`).
  - `"prefix_errors"` (or `"fuzzy_prefix"`): fuzzy prefix match (`max_errors` defaults to `1`).
- **`max_errors`**: Optional Levenshtein edit distance limit (`0..=255`).
- **`tokens`** (default `"all"`): How multi-token queries combine per-token matches:
  - `"all"`: Every distinct query token must match (intersection / AND).
  - `"any"`: Any query token may match (union / OR), ranked by matched token count first.
- Arguments can also be given by name, after the positional ones, as in `CALL TEXT_SEARCH("place_name_idx", "san", max_errors=1)` or `CALL TEXT_SEARCH("place_name_idx", "san jose", tokens="any")`. This works for every procedure. To use the default of an optional argument, leave it out: `NULL` is a type error. Procedure, argument and `YIELD` names ignore case.
- **Yield slots**:
  - `?object`: Matched node or edge (can be joined in downstream `MATCH` clauses; alias with `YIELD ?object AS ?place`).
  - `?match`: Matched property value.
  - `?score`: Integer relevance score (`0` = best exact match; lower is better).
  - `?errors`: Total edit distance across matched query tokens.
  - Defaults if `YIELD` is omitted or `YIELD *`: `?object, ?match`.

**Examples:**

```mql
// Prefix autocomplete with Spanish accent/ñ normalization
CALL TEXT_SEARCH("place_name_idx", "san", "prefix") YIELD ?object, ?match
RETURN ?match

// Multi-token lookup requiring all tokens (default: tokens="all")
CALL TEXT_SEARCH("doc_idx", "602-2025") YIELD ?object, ?match
RETURN ?match

// Multi-token search matching any token, ranked by matched token count first
CALL TEXT_SEARCH("place_name_idx", "san valparaiso", tokens="any") YIELD ?object, ?match
RETURN ?match

// Fuzzy search allowing up to 1 character edit, joined with graph traversal
CALL TEXT_SEARCH("place_name_idx", "santigo", "match_errors", 1) YIELD ?object AS ?city, ?errors
MATCH (?user :Person)-[:LivesIn]->(?city)
RETURN ?user.name, ?city.name, ?errors
```

---

## 3. BM25 Sparse Search

Use a **BM25 Index** for ranked full-text retrieval over natural-language properties. BM25 scores documents by:
- **IDF (Inverse Document Frequency)**: rarer query terms carry more weight.
- **TF Saturation (`k1`)**: repeating a word helps, with diminishing returns.
- **Length Normalization (`b`)**: concise documents matching a term outrank very long documents that mention it once.

### 3.1 Creating, Listing, and Dropping BM25 Indexes

```mql
CREATE BM25 INDEX "abstract_bm25" WITH {
    property: "abstract",
    target: "node",
    normalization: "nfkdCasefold",
    tokenization: "wsSplitPunc",
    stopwords: "en",
    k1: 1.2,
    b: 0.75
}
```

**Options:**

| Option | Required | Default | Values |
| :--- | :---: | :--- | :--- |
| `property` | Yes | — | Single string property key to index |
| `target` | No | `"node"` | `"node"` or `"edge"` |
| `normalization` | No | `"nfkdCasefold"` | `"nfkdCasefold"` (preserves `ñ`) or `"identity"` (exact terms; stopwords still match in any case) |
| `tokenization` | No | `"wsSplitPunc"` | `"wsSplitPunc"`, `"wsRmPunc"`, `"wsKeepPunc"`, `"identity"` |
| `stopwords` | No | `"none"` | `"none"`, `"en"` (English), `"es"` (Spanish) |
| `k1` | No | `1.2` | Finite number `>= 0.0` (controls TF saturation) |
| `b` | No | `0.75` | Finite number in `[0.0, 1.0]` (`0.0` disables length penalty, `1.0` full normalization) |
| `backend` | No | `"bpt"` | `"bpt"` (one B+Tree record per posting) or `"blocks"` (128-doc varint-compressed blocks with per-block upper bounds) |
| `stemmer` | No | `"none"` | `"none"`, `"en"` (Porter English), or `"es"` (simplified Spanish); conflates morphological variants at index and query time |

> **Stemming.** With `stemmer: "en"`, documents containing `running`, `runs` or `run` all match
> a query for any of those forms — stemming applies symmetrically to documents and queries,
> after stopword filtering. `"es"` is a simplified Snowball-inspired Spanish stemmer (plural,
> verb and derivational suffixes, attached pronouns, accent folding; `ñ` preserved), not the
> full Snowball algorithm. Both stemmers expect lowercased tokens (pair them with the default
> `nfkdCasefold` normalization; non-lowercase tokens under `identity` pass through unchanged).
> Like the normalization table, the stemmer is fixed at `CREATE` time: to change it, drop and
> recreate the index. Indexes created without a stemmer behave exactly as before.

> **Choosing a backend.** `"blocks"` trades a little per-update work (rewriting the affected
> block) for faster retrieval on large corpora — roughly 1.7× faster top-k at 20k documents
> in the engine benchmark — and smaller postings storage. Hits, scores and semantics are
> bit-identical to `"bpt"`, including under updates, `REINDEX` and rollback. The choice is
> fixed at `CREATE` time; to switch, drop and recreate the index.

Inspect and drop indexes:

```mql
SHOW INDEX
SHOW BM25 INDEX
DROP BM25 INDEX "abstract_bm25"
```

`SHOW BM25 INDEX` returns columns: `?name, ?target, ?property, ?normalization, ?tokenization, ?stopwords, ?k1, ?b`. Use `SHOW INDEX` to list all created indexes (BM25, Text, and any other secondary indexes) together with their full `?options` (including `backend` and `stemmer` for BM25 indexes) and live `?stats`.

### 3.2 Querying with `CALL BM25_SEARCH`

```mql
CALL BM25_SEARCH(index_name, query [, limit] [, labels] [, k1] [, b])
  YIELD ?object, ?score, ?match
```

- **`limit`** (optional): Maximum number of top-ranked results to return. Passing a `limit` enables early pruning for faster queries. If omitted, all matching entities are returned in descending score order.
- **`labels`** (optional, also accepted as `label`): `labels=["Paper", "Published"]` or `label="Published"` keeps only entities that have all of these labels, before scoring.
- **`k1`**, **`b`** (optional): BM25 parameters for this search only, as in `k1=1.5, b=0.6`. If omitted, the search uses the ones the index was created with.
- **Yield slots**:
  - `?object`: Matched node or edge.
  - `?score`: Floating-point BM25 score (higher is better).
  - `?match`: The indexed string property value.
  - Defaults if `YIELD` is omitted or `YIELD *`: `?object, ?score`.

**Examples:**

```mql
// Top-10 ranked papers with English stopword removal
CALL BM25_SEARCH("abstract_bm25", "the graph database indexing", 10)
  YIELD ?object, ?score
RETURN ?object.title, ?score

// Pre-filtered by label and joined with graph edges
CALL BM25_SEARCH("abstract_bm25", "sparse postings", 5, label="Published")
  YIELD ?object AS ?paper, ?score
MATCH (?author :Author)-[:Wrote]->(?paper)
RETURN ?author.name, ?paper.title, ?score

// Spanish full-text search (stopwords folded, ñ preserved)
CALL BM25_SEARCH("nota_es_bm25", "el niño de España y también grafos", 5)
  YIELD ?object, ?score
RETURN ?object.title, ?score
```

### 3.3 Scoring with `BM25_SCORE`

`BM25_SCORE(object, index_name, query [, k1 [, b]])` returns the exact BM25 score of one node or
edge as a `Double` — the same score `CALL BM25_SEARCH` computes for it — anywhere an expression
is allowed: `LET`, `WHERE`, `ORDER BY`, `RETURN`, `HAVING`, arithmetic. Use it to re-score graph
joins, fuse lexical and vector evidence with your own weights, or build weighted multi-field
rankings.

**Arguments:**

| Argument | Required | Description |
| :--- | :---: | :--- |
| `object` | Yes | Node or edge expression, usually a pattern variable (`?p`) or fixed reference |
| `index_name` | Yes | String naming a BM25 index (literal, `$param`, or expression) |
| `query` | Yes | Text query, analyzed with the index's own normalization, tokenization and stopwords |
| `k1`, `b` | No | Per-call scoring overrides, validated exactly as in `CALL BM25_SEARCH` |

**Result semantics:**

| Situation | Result |
| :--- | :--- |
| `object` is `null`, or a node against an edge index (or vice versa) | `null` |
| `object` has no value the index holds postings for (missing property, non-string value, or text with no kept tokens, e.g. all stopwords) | `null` |
| `object` is indexed but matches no query term (including an empty or all-stopword query) | `0.0` |
| Otherwise | Exact BM25 score (`Double`, ≥ 0, higher is better) |
| `index_name` does not name a BM25 index | Error (at plan time for a literal name) |
| `query` is not a string, or `k1`/`b` are invalid | Error |

Scores are **bit-identical** to `CALL BM25_SEARCH` for the same entity, query and parameters,
and reproducible across rebuilds of the same corpus. `ORDER BY` puts `null` last in both
directions, so unscored entities never displace real hits.

**Examples:**

```mql
// Re-score a graph join with lexical relevance
MATCH (?a :Author)-[:WROTE]->(?p :Paper)
WHERE ?a.name == "Ada"
LET ?s = BM25_SCORE(?p, "paper_bm25", "graph joins")
RETURN ?p.title, ?s
ORDER BY ?s DESC

// Top-k idiom: filter, rank and cut
MATCH (?p :Paper)
LET ?s = BM25_SCORE(?p, "paper_bm25", "graph database")
WHERE ?s > 0
ORDER BY ?s DESC
LIMIT 10

// Manual fusion of lexical and vector evidence with your own weights
MATCH (?p :Paper)
LET ?s = 0.7 * BM25_SCORE(?p, "paper_bm25", $q) + 0.3 * COSINE_SIMILARITY($v, ?p.emb)
ORDER BY ?s DESC
LIMIT 10

// Weighted multi-field ranking (one index per field)
MATCH (?p :Paper)
LET ?s = 2.0 * BM25_SCORE(?p, "title_bm25", $q) + BM25_SCORE(?p, "body_bm25", $q)
ORDER BY ?s DESC
LIMIT 10
```

> **Performance.** The top-k idiom above — `MATCH (?x :Label) LET ?s = BM25_SCORE(?x, "idx", q)
> ORDER BY ?s DESC LIMIT k [OFFSET o]`, or with `BM25_SCORE` directly as the sort expression —
> is automatically rewritten into the same exact MaxScore top-k scan behind `CALL BM25_SEARCH`,
> with no per-row scoring. The rewrite needs a top-level single-node pattern with fixed labels,
> a single `DESC` sort key, a literal index name targeting nodes, and query/`k1`/`b` given as
> literals, `$param`s or pre-`MATCH` `LET` variables; `EXPLAIN` shows
> `Bm25SearchScan [rewritten from ORDER BY BM25_SCORE]`. A `WHERE BM25_SCORE(?x, "idx", q) > t`
> filter (also `>=`, or the flipped `t < score` form, with a numeric literal `t`) over the same
> single-node pattern is rewritten into a fixed-floor MaxScore scan that prunes everything
> below `t` — alone or combined with `ORDER BY ... DESC LIMIT k`. Strict comparisons fire for
> `t >= 0`, inclusive ones for `t > 0`. All other shapes score per row (one posting probe per
> query term, query analyzed once per execution) — cheap after a selective `MATCH`/`WHERE`/join. Among
> exact score ties at the `LIMIT` boundary the scan picks entities in id order, like
> `CALL BM25_SEARCH`. The weighted multi-field recipe approximates BM25F; it does not reproduce
> BM25F's per-field length normalization exactly. Each field index can carry its own stemmer
> and stopwords, so title and body can be analyzed differently.

### 3.4 Maintaining bound tightness (`REINDEX`)

MaxScore pruning relies on per-term upper bounds (`max_tf`, `min_doc_len`). Incremental updates
keep them **exact but loose**: inserting a posting can raise `max_tf`/lower `min_doc_len` in
O(1), but deleting one cannot know the new extremum without a scan, so the old bound stays.
On frequently updated indexes pruning gradually weakens (results stay exact — only speed
degrades).

```mql
REINDEX "paper_bm25"
```

`REINDEX` rebuilds the term-stats tree from one full postings pass, restoring tight bounds.
It is an update statement (like `CREATE`/`DROP INDEX`): it runs inside a write transaction, is
fully journaled, and rolls back cleanly. It does not touch postings, the vocabulary, or scores —
retrieval results are bit-identical before and after. Currently BM25 indexes only; other index
kinds error. Run it after heavy update batches, or periodically on write-heavy indexes.

---

## 4. Dense Nearest Neighbor (Vector / Tensor Search)

`tucodb` natively stores dense numeric vectors as property values and executes exact nearest-neighbor Top-K searches without requiring a separate vector index DDL.

### 4.1 Storing Vectors

Write a vector as `tensor([1.0, 2.0])`, with an optional datatype: `FLOAT32` (default, alias `F32`) or `FLOAT64` (aliases `F64`, `DOUBLE`), as in `tensor([1.0, 2.0], FLOAT64)`. Names are case-insensitive, and the elements must be number literals. The dimension is the length of the list, in `[2, 65536]`. On bulk import, a line that has a malformed tensor literal (bad number, NaN/Inf, dimension out of range), is skipped with a warning. At runtime, `INSERT`/`SET` reject such values with an error.

Tensors under one key can differ in element type and dimension (up to 256 combinations per key), for example while moving to another embedding model, and the key can hold other values too. A distance is only defined between tensors of the same dimension, and is `NULL` otherwise. `FLOAT32` and `FLOAT64` tensors can be compared: the `FLOAT32` elements are converted to `FLOAT64`, so `0.1` in one is not exactly `0.1` in the other. The operator `==` still requires the same datatype. `ORDER BY` puts `NULL` last in both directions, so nodes without a comparable tensor only fill the end of a nearest-neighbor result when there aren't enough scored nodes. `HYBRID_SEARCH` ignores tensors of other dimensions than its query, and fails if the property has none of the query's dimension.

**In `.qm` bulk import:**
```text
P1 :AcademicArticle title:"Vector Graphs" embedding:tensor([0.9, 0.1, 0.0, 0.0])
P2 :AcademicArticle title:"Graph Engines" embedding:tensor([0.8, 0.2, 0.0, 0.0])
```

**In MQL `INSERT` / `SET`:**
```mql
INSERT (P3 :AcademicArticle {
    title: "Hybrid Search",
    embedding: tensor([0.95, 0.05, 0.0, 0.0])
})
```

### 4.2 Supported Distance & Similarity Metrics

| Function | Meaning | Best Matches First |
| :--- | :--- | :--- |
| `COSINE_DISTANCE(a, b)` | $1 - \frac{a \cdot b}{\|a\|\|b\|}$ (range `[0, 2]`) | `ORDER BY ?d ASC` (default) |
| `COSINE_SIMILARITY(a, b)` | $\frac{a \cdot b}{\|a\|\|b\|}$ (range `[-1, 1]`) | `ORDER BY ?s DESC` |
| `EUCLIDEAN_DISTANCE(a, b)` | L2 distance $\sqrt{\sum (a_i - b_i)^2}$ | `ORDER BY ?d ASC` |
| `MANHATTAN_DISTANCE(a, b)` | L1 distance $\sum \|a_i - b_i\|$ | `ORDER BY ?d ASC` |
| `DOT_PRODUCT(a, b)` | Inner product $\sum a_i b_i$ (`NULL` if it overflows to NaN) | `ORDER BY ?d DESC` |

### 4.3 Fast Nearest-Neighbor Queries

To get automatic multi-threaded Top-K vector scanning (and label pre-filtering), write your query as a single-node `MATCH` with `ORDER BY <metric>(...) LIMIT k`.

> **Nodes without the vector come last.** A node that matches the pattern but has no value for the vector property has a `null` distance, and `ORDER BY` puts `null` after every number in both directions. They only appear when `LIMIT` is larger than the number of nodes that have the vector; filter with `WHERE ?dist IS NOT NULL` to leave them out entirely.

```mql
// Nearest neighbors to a query vector (literal or $param)
MATCH (?article :AcademicArticle)
LET ?dist = COSINE_DISTANCE(tensor([1.0, 0.0, 0.0, 0.0]), ?article.embedding)
ORDER BY ?dist
RETURN ?article.title, ?dist
LIMIT 10

// Nearest neighbors to an existing node's embedding
LET ?seed = art101811
MATCH (?similar :AcademicArticle)
LET ?dist = COSINE_DISTANCE(?seed.embedding, ?similar.embedding)
ORDER BY ?dist
RETURN ?similar.title, ?dist
LIMIT 10

// Highest dot product (note DESC!)
MATCH (?article :AcademicArticle)
LET ?sim = DOT_PRODUCT($query_vec, ?article.embedding)
ORDER BY ?sim DESC
RETURN ?article.title, ?sim
LIMIT 10
```

Vector distance functions also work anywhere in `LET`, `WHERE`, `ORDER BY`, `RETURN`, and on edge properties:

```mql
LET ?src = art101811
MATCH (art101811)-[?e :CITES]->(?target)
LET ?d = COSINE_DISTANCE(?src.embedding, ?e.embedding)
ORDER BY ?d
RETURN ?target.title, ?d
```

---

## 5. Hybrid Search (BM25 + Dense Vector)

**Hybrid Search** executes a BM25 sparse search and a dense vector nearest-neighbor search in parallel, applies any shared label filter to both branches, and fuses the rankings into a single Top-K result list.

### 5.1 Syntax & Reference

```mql
CALL HYBRID_SEARCH(
    sparse_index="abstract_bm25",
    sparse_query="graph database indexing",
    dense_property="embedding",
    dense_query=$query_vec,               -- tensor literal, $param, or ?node.embedding
    limit=10,
    labels=["Paper", "Published"]
) YIELD ?object, ?score, ?sparse_score, ?dense_score, ?match
```

**Arguments**, in positional order:

| Argument | Required | Default | Description |
| :--- | :---: | :--- | :--- |
| `sparse_index` | Yes | — | Name of an existing BM25 index |
| `sparse_query` | Yes | — | Text query string for BM25 |
| `dense_property` | Yes | — | Name of the dense tensor property (on the same node/edge side as `sparse_index`) |
| `dense_query` | Yes | — | Query vector (`tensor([...])` literal, `$param`, or variable property) |
| `limit` | No | `10` | Final number of fused results returned |
| `labels` (or `label`) | No | No filter | Single label string or list `["A", "B"]` (entities must have all of them), applied to **both** sparse and dense branches |
| `dense_metric` | No | `"cosine"` | `"cosine"`, `"cosine_similarity"`, `"euclidean"` (`"l2"`), `"manhattan"` (`"l1"`), or `"dot_product"` (`"dot"`, `"ip"`) |
| `fusion` | No | `"rrf"` | `"rrf"`, `"linear"` (`"minmax"`), or `"dbsf"` |
| `alpha` | No | `0.5` | Dense weight in `[0.0, 1.0]`; sparse weight is `1.0 - alpha` (`0.0` = sparse only, `1.0` = dense only) |
| `rrf_k` | No | `60` | Smoothing constant $k$ for RRF (higher reduces sensitivity to top ranks) |
| `oversample` | No | `4` | Each branch retrieves `max(limit * oversample, 100)` candidates before fusion |
| `sparse_k1`, `sparse_b` | No | The index's values | BM25 parameters for this search only |

**Yield slots:**
- `?object`: Matched node or edge.
- `?score`: Final fused score (higher is better).
- `?sparse_score`: Raw BM25 score (`NULL` if the entity did not match the lexical query).
- `?dense_score`: Raw dense metric value (distance for cosine/L2/L1, similarity for cosine_similarity, inner product for dot product; `NULL` if unavailable).
- `?match`: The BM25-indexed string property value.
- Defaults if `YIELD` is omitted or `YIELD *`: `?object, ?score`.

### 5.2 Choosing a Fusion Method

- **`"rrf"` (Reciprocal Rank Fusion — Recommended Default):**
  $$\text{RRF}(d) = \frac{1 - \alpha}{k + \text{rank}_{\text{sparse}}(d)} + \frac{\alpha}{k + \text{rank}_{\text{dense}}(d)}$$
  Scale-invariant and requires no score calibration across BM25 and any dense distance metric. Strongly rewards documents ranked well by *both* retrievers.
- **`"linear"` (Min-Max Normalized Weighted Sum):**
  Normalizes sparse and dense similarity scores to `[0, 1]` over the candidate union and combines $(1 - \alpha)\hat{s}_{\text{sparse}} + \alpha\hat{s}_{\text{dense}}$. BM25 scores are divided by the best BM25 score (a non-match is 0), dense similarities are min-max scaled. Unlike RRF, it preserves large score gaps (e.g., an exact multi-term lexical match). Candidates found by only one branch get their exact score from the other branch filled in before normalization.
- **`"dbsf"` (Distribution-Based Score Fusion):**
  Normalizes each branch using $\mu \pm 3\sigma$ clamped to `[0, 1]` (also with exact dense backfill). Similar to `"linear"` but much more resilient to single extreme outlier scores.

### 5.3 Examples

```mql
// Hybrid search using a query parameter and shared label filter
CALL HYBRID_SEARCH(
    sparse_index="abstract_bm25", sparse_query="bm25 hybrid graph",
    dense_property="embedding", dense_query=$qvec,
    limit=10,
    label="Published"
) YIELD ?object, ?score, ?sparse_score, ?dense_score
RETURN ?object.title, ?score, ?sparse_score, ?dense_score

// Hybrid search seeded from an existing node's embedding, chained with graph traversal
LET ?seed = P1
CALL HYBRID_SEARCH(
    sparse_index="abstract_bm25", sparse_query="sparse inverted postings",
    dense_property="embedding", dense_query=?seed.embedding,
    fusion="dbsf",
    alpha=0.4,
    limit=5,
    labels=["Paper", "Published"]
) YIELD ?object AS ?paper, ?score
MATCH (?author :Author)-[:Wrote]->(?paper)
RETURN ?paper.title, ?author.name, ?score
```

---

## 6. Live Updates & Transactions

- **Automatic synchronization:** Both Text Indexes and BM25 Indexes stay up to date automatically on `INSERT`, `SET`, `REMOVE`, `DELETE`, and `DETACH DELETE`.
- **ACID rollback:** Index creations, drops, and incremental updates participate in write transactions. If a transaction rolls back or crashes before commit, index state and dense vectors roll back atomically with the graph.
