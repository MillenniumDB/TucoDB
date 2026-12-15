# Search User Guide: Text Index, BM25, Nearest Neighbor & Hybrid Search

This guide explains how to use `hupaludb`'s search features in MQL—when to choose each index or search mode, how to create and manage indexes, and how to write fast lexical, vector, and hybrid queries.

---

## 1. Choosing the Right Search Mode

| Feature | Best For | Query Mechanism | Ranked By |
| :--- | :--- | :--- | :--- |
| **Text Index** | Autocomplete, prefix matching, exact & typo-tolerant (fuzzy) lookup on names, titles, and short strings | `CALL TEXT_SEARCH(...)` | Token match count, edit distance, token coverage |
| **BM25 Sparse Search** | Ranked full-text search over prose, abstracts, notes, and articles | `CALL BM25_SEARCH(...)` | Okapi BM25 (TF saturation, IDF rarity, document length normalization) |
| **Nearest Neighbor (Vector)** | Semantic similarity search over dense embeddings (`tensor([...])`) | `ORDER BY COSINE_DISTANCE(...) LIMIT k` (and L2, L1, dot product) | Exact vector distance or dot product |
| **Hybrid Search** | Combining lexical precision (exact terms, IDs, rare jargon) with semantic vector recall | `CALL HYBRID_SEARCH({ ... })` | RRF, Min-Max Linear, or DBSF fusion |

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
CALL TEXT_SEARCH(index_name, query [, mode [, max_errors]])
  YIELD ?object, ?match, ?score, ?errors
```

- **`index_name`**: Name of a text index, or `"*"` to search across all text indexes.
- **`mode`** (default `"prefix"`):
  - `"match"` (or `"exact"`): exact token match (`max_errors` defaults to `0`).
  - `"prefix"`: prefix token match (`max_errors` defaults to `0`).
  - `"match_errors"` (or `"fuzzy"`): fuzzy exact match (`max_errors` defaults to `1`).
  - `"prefix_errors"` (or `"fuzzy_prefix"`): fuzzy prefix match (`max_errors` defaults to `1`).
- **`max_errors`**: Optional Levenshtein edit distance limit (`0..=255`).
- **Yield slots**:
  - `?object`: Matched node or edge (can be joined in downstream `MATCH` clauses; alias with `YIELD ?object AS ?place`).
  - `?match`: Matched property value.
  - `?score`: Integer relevance score (`0` = best exact match; lower is better).
  - `?errors`: Total edit distance across matched query tokens.
  - Defaults if `YIELD` is omitted or `YIELD *`: `?object, ?match`.

**Examples:**

```mql
-- Prefix autocomplete with Spanish accent/ñ normalization
CALL TEXT_SEARCH("place_name_idx", "san", "prefix") YIELD ?object, ?match
RETURN ?match

-- Fuzzy search allowing up to 1 character edit, joined with graph traversal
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

Inspect and drop indexes:

```mql
SHOW INDEX
SHOW BM25 INDEX
DROP BM25 INDEX "abstract_bm25"
```

`SHOW BM25 INDEX` returns columns: `?name, ?target, ?property, ?normalization, ?tokenization, ?stopwords, ?k1, ?b`. Use `SHOW INDEX` to list all created indexes (BM25, Text, and any other secondary indexes) together with their `?options` and live `?stats`.

### 3.2 Querying with `CALL BM25_SEARCH`

```mql
CALL BM25_SEARCH(index_name, query [, limit] [, { label, labels, k1, b, limit }])
  YIELD ?object, ?score, ?match
```

- **`limit`** (optional): Maximum number of top-ranked results to return. Passing a `limit` enables early pruning for faster queries. If omitted, all matching entities are returned in descending score order.
- **Options block `{ ... }`** (optional 3rd or 4th argument):
  - `label: "Published"` or `labels: ["Paper", "Published"]`: Pre-filter candidates by one or more labels before scoring.
  - `k1: 1.5`, `b: 0.6`: Override BM25 parameters at query time without rebuilding the index.
  - `limit: 20`: Alternative to passing `limit` positionally.
- **Yield slots**:
  - `?object`: Matched node or edge.
  - `?score`: Floating-point BM25 score (higher is better).
  - `?match`: The indexed string property value.
  - Defaults if `YIELD` is omitted or `YIELD *`: `?object, ?score`.

**Examples:**

```mql
-- Top-10 ranked papers with English stopword removal
CALL BM25_SEARCH("abstract_bm25", "the graph database indexing", 10)
  YIELD ?object, ?score
RETURN ?object.title, ?score

-- Pre-filtered by label and joined with graph edges
CALL BM25_SEARCH("abstract_bm25", "sparse postings", 5, { label: "Published" })
  YIELD ?object AS ?paper, ?score
MATCH (?author :Author)-[:Wrote]->(?paper)
RETURN ?author.name, ?paper.title, ?score

-- Spanish full-text search (stopwords folded, ñ preserved)
CALL BM25_SEARCH("nota_es_bm25", "el niño de España y también grafos", 5)
  YIELD ?object, ?score
RETURN ?object.title, ?score
```

---

## 4. Dense Nearest Neighbor (Vector / Tensor Search)

`hupaludb` natively stores dense numeric vectors as property values and executes exact nearest-neighbor Top-K searches without requiring a separate vector index DDL.

### 4.1 Storing Vectors

Write a vector as `tensor([1.0, 2.0])`, with an optional datatype: `FLOAT32` (default, alias `F32`) or `FLOAT64` (aliases `F64`, `DOUBLE`), as in `tensor([1.0, 2.0], FLOAT64)`. Names are case-insensitive, and the elements must be number literals. The dimension is the length of the list, in `[2, 65536]`. On bulk import, a line that has a malformed tensor literal (bad number, NaN/Inf, dimension out of range), is skipped with a warning. At runtime, `INSERT`/`SET` reject such values with an error.

Tensors under one key can differ in element type and dimension (up to 256 combinations per key), for example while moving to another embedding model, and the key can hold other values too. A distance is only defined between tensors of the same dimension, and is `NULL` otherwise. `FLOAT32` and `FLOAT64` tensors can be compared: the `FLOAT32` elements are converted to `FLOAT64`, so `0.1` in one is not exactly `0.1` in the other. The operator `==` still requires the same datatype. `NULL` sorts first in ascending order, so add `WHERE ?d IS NOT NULL` to an ascending nearest-neighbor query on such a key, or on one that some nodes lack. With that filter the query computes every distance row by row instead of using the parallel scan; similarity metrics sorted with `DESC` need no filter. `HYBRID_SEARCH` ignores tensors of other dimensions than its query, and fails if the property has none of the query's dimension.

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

To get automatic multi-threaded Top-K vector scanning (and label pre-filtering), write your query as a single-node `MATCH` with `ORDER BY <metric>(...) LIMIT k`:

```mql
-- Nearest neighbors to a query vector (literal or $param)
MATCH (?article :AcademicArticle)
LET ?dist = COSINE_DISTANCE(tensor([1.0, 0.0, 0.0, 0.0]), ?article.embedding)
ORDER BY ?dist
RETURN ?article.title, ?dist
LIMIT 10

-- Nearest neighbors to an existing node's embedding
LET ?seed = art101811
MATCH (?similar :AcademicArticle)
LET ?dist = COSINE_DISTANCE(?seed.embedding, ?similar.embedding)
ORDER BY ?dist
RETURN ?similar.title, ?dist
LIMIT 10

-- Highest dot product (note DESC!)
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
CALL HYBRID_SEARCH({
    sparse: {
        index: "abstract_bm25",
        query: "graph database indexing",
        k1: 1.2,                          -- optional override
        b: 0.75                           -- optional override
    },
    dense: {
        property: "embedding",
        query: $query_vec,                -- tensor literal, $param, or ?node.embedding
        metric: "cosine"                  -- optional: "cosine" | "cosine_similarity" | "euclidean" | "manhattan" | "dot_product"
    },
    fusion: "rrf",                        -- optional: "rrf" | "linear" | "dbsf"
    alpha: 0.5,                           -- optional: dense weight in [0.0, 1.0] (sparse = 1 - alpha)
    rrf_k: 60,                            -- optional: RRF rank constant (> 0.0)
    oversample: 4,                        -- optional: candidate pool multiplier
    limit: 10,                            -- optional: number of fused results
    label: "Published"                    -- optional: string or labels: ["Paper", "Published"]
}) YIELD ?object, ?score, ?sparse_score, ?dense_score, ?match
```

**Options Summary:**

| Option | Required | Default | Description |
| :--- | :---: | :--- | :--- |
| `sparse.index` | Yes | — | Name of an existing BM25 index |
| `sparse.query` | Yes | — | Text query string for BM25 |
| `sparse.k1` / `sparse.b` | No | Index defaults | Query-time BM25 parameter overrides |
| `dense.property` | Yes | — | Name of the dense tensor property (on the same node/edge side as `sparse.index`) |
| `dense.query` | Yes | — | Query vector (`tensor([...])` literal, `$param`, or variable property) |
| `dense.metric` | No | `"cosine"` | `"cosine"`, `"cosine_similarity"`, `"euclidean"` (`"l2"`), `"manhattan"` (`"l1"`), or `"dot_product"` (`"dot"`, `"ip"`) |
| `fusion` | No | `"rrf"` | `"rrf"`, `"linear"` (`"minmax"`), or `"dbsf"` |
| `alpha` | No | `0.5` | Dense weight in `[0.0, 1.0]`; sparse weight is `1.0 - alpha` (`0.0` = sparse only, `1.0` = dense only) |
| `rrf_k` | No | `60` | Smoothing constant $k$ for RRF (higher reduces sensitivity to top ranks) |
| `oversample` | No | `4` | Each branch retrieves `max(limit * oversample, 100)` candidates before fusion |
| `limit` | No | `10` | Final number of fused results returned |
| `label` / `labels` | No | None | Single label string or list `["A", "B"]` applied to **both** sparse and dense branches |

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
-- Hybrid search using a query parameter and shared label filter
CALL HYBRID_SEARCH({
    sparse: { index: "abstract_bm25", query: "bm25 hybrid graph" },
    dense:  { property: "embedding", query: $qvec, metric: "cosine" },
    fusion: "rrf",
    alpha: 0.5,
    limit: 10,
    label: "Published"
}) YIELD ?object, ?score, ?sparse_score, ?dense_score
RETURN ?object.title, ?score, ?sparse_score, ?dense_score

-- Hybrid search seeded from an existing node's embedding, chained with graph traversal
LET ?seed = P1
CALL HYBRID_SEARCH({
    sparse: { index: "abstract_bm25", query: "sparse inverted postings" },
    dense:  { property: "embedding", query: ?seed.embedding, metric: "cosine" },
    fusion: "dbsf",
    alpha: 0.4,
    limit: 5,
    labels: ["Paper", "Published"]
}) YIELD ?object AS ?paper, ?score
MATCH (?author :Author)-[:Wrote]->(?paper)
RETURN ?paper.title, ?author.name, ?score
```

---

## 6. Live Updates & Transactions

- **Automatic synchronization:** Both Text Indexes and BM25 Indexes stay up to date automatically on `INSERT`, `SET`, `REMOVE`, `DELETE`, and `DETACH DELETE`.
- **ACID rollback:** Index creations, drops, and incremental updates participate in write transactions. If a transaction rolls back or crashes before commit, index state and dense vector sidecars roll back atomically with the graph.
