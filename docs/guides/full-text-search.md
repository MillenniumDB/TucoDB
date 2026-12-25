# Full-Text and Hybrid Search

A task-oriented walkthrough: go from a `.qm` file to ranked full-text search, declarative
scoring, and hybrid lexical + vector retrieval. For the full contract of every option and
function, see the [Search reference](../reference/search.md).

You will build a small paper graph, search it with BM25, re-score graph joins, fuse lexical
and vector evidence, and keep the index fast as data changes.

## 1. Load a small corpus

Save this as `papers.qm` (the [`.qm` format](importing-data.md)):

```text
P1 :Paper title:"Graph Engines" abstract:"A graph database engine for fast joins" year:2020 embedding:tensor([0.9, 0.1, 0.0, 0.2])
P2 :Paper title:"Vector Search" abstract:"Nearest neighbor search with vectors" year:2021 embedding:tensor([0.1, 0.9, 0.1, 0.0])
P3 :Paper title:"Hybrid Retrieval" abstract:"Combining BM25 and vector search for retrieval" year:2022 embedding:tensor([0.5, 0.5, 0.2, 0.1])
P4 :Paper title:"Index Structures" abstract:"Indexing and indexed structures for databases" year:2019 embedding:tensor([0.7, 0.2, 0.3, 0.1])
P5 :Paper title:"Query Planning" abstract:"Planning graph queries with joins" year:2023 embedding:tensor([0.6, 0.3, 0.1, 0.4])
P6 :Paper title:"Storage Layouts" abstract:"Page layouts for graph storage" year:2018 embedding:tensor([0.4, 0.2, 0.5, 0.2])
Ada :Author name:"Ada"
Alan :Author name:"Alan"
Ada -> P1 :WROTE
Ada -> P3 :WROTE
Ada -> P4 :WROTE
Alan -> P2 :WROTE
Alan -> P5 :WROTE
Alan -> P6 :WROTE
```

Import it and create a BM25 index over the abstracts:

```bash
tucodb import papers.qm papers.db
tucodb query papers.db 'CREATE BM25 INDEX "abstract_bm25" WITH { property: "abstract", stopwords: "en" }'
```

The index builds from the existing data and stays in sync with every later `INSERT`, `SET`
and `DELETE` automatically — there is nothing to refresh manually after ordinary writes.

## 2. Your first ranked search

```bash
tucodb query papers.db 'CALL BM25_SEARCH("abstract_bm25", "graph database", 5)
  YIELD ?object, ?score, ?match
  RETURN ?object.title, ?score, ?match'
```

- `?object` is the matching node, `?score` its BM25 relevance (higher is better), and
  `?match` the indexed text that matched.
- Results come back ranked `(score DESC, entity id ASC)`.
- BM25 rewards rare terms (IDF), saturates repeated terms (`k1`), and normalizes document
  length (`b`). The [reference](../reference/search.md#3-bm25-sparse-search) explains the
  formula and every option.

## 3. Score anything with `BM25_SCORE`

`BM25_SCORE(object, index_name, query)` is an ordinary expression: the exact score of one
node or edge, usable in `LET`, `WHERE`, `ORDER BY`, `RETURN` and arithmetic. It returns the
same score `CALL BM25_SEARCH` would give that entity.

**Re-score a graph join** — rank only the papers a specific author wrote:

```bash
tucodb query papers.db 'MATCH (?a :Author)-[:WROTE]->(?p :Paper)
  WHERE ?a.name == "Ada"
  LET ?s = BM25_SCORE(?p, "abstract_bm25", "graph database")
  RETURN ?p.title, ?s
  ORDER BY ?s DESC'
```

**Top-k idiom** — filter, rank, cut:

```bash
tucodb query papers.db 'MATCH (?p :Paper)
  LET ?s = BM25_SCORE(?p, "abstract_bm25", "graph database")
  WHERE ?s > 0
  ORDER BY ?s DESC
  RETURN ?p.title, ?s
  LIMIT 5'
```

This shape is automatically rewritten into the same fast MaxScore scan behind
`CALL BM25_SEARCH` — no per-row scoring. Put `EXPLAIN` in front of the query to see the
`Bm25SearchScan` with a `[rewritten from ... BM25_SCORE]` annotation. A
`WHERE BM25_SCORE(...) > t` filter is pushed down the same way. Other shapes score per row,
which is cheap after a selective `MATCH` or join.

**NULL vs 0.0:** an entity the index does not cover (missing property, non-string value,
wrong node/edge kind) scores `NULL`; an indexed entity that matches no query term scores
`0.0`. `ORDER BY` puts `NULL` last in both directions.

## 4. Tune the ranking

Per-index defaults are set at `CREATE`; per-call overrides apply to one query only:

```bash
tucodb query papers.db 'CALL BM25_SEARCH("abstract_bm25", "graph database", 5, k1=1.5, b=0.4)
  YIELD ?object, ?score RETURN ?object.title, ?score'
```

- Lower `b` (toward `0`) ignores document length; higher `b` (toward `1`) penalizes long
  documents more.
- `k1` controls how quickly repeated terms stop adding score.
- `stopwords`, `normalization` and `tokenization` are also `CREATE` options — see the
  [reference table](../reference/search.md#31-create-bm25-index).

**Stemming** conflates morphological variants, at index and query time alike:

```bash
tucodb query papers.db 'CREATE BM25 INDEX "abstract_stem" WITH { property: "abstract", stopwords: "en", stemmer: "en" }'
tucodb query papers.db 'CALL BM25_SEARCH("abstract_stem", "index", 5) YIELD ?object RETURN ?object.title'
```

Now `index` also matches P4, whose abstract says *Indexing* and *indexed* (Porter stems all
three to `index`). `"es"` provides a simplified Spanish stemmer. The stemmer is fixed at
`CREATE` time — to change it, drop and recreate the index.

## 5. Fuse lexical and vector evidence

**Manual fusion** — weight the two signals yourself with ordinary arithmetic:

```bash
tucodb query papers.db 'MATCH (?p :Paper)
  LET ?s = 0.7 * BM25_SCORE(?p, "abstract_bm25", "graph database")
         + 0.3 * COSINE_SIMILARITY(tensor([0.9, 0.1, 0.0, 0.2]), ?p.embedding)
  WHERE ?s > 0
  ORDER BY ?s DESC
  RETURN ?p.title, ?s
  LIMIT 5'
```

**Built-in hybrid search** — runs both retrievers and fuses their rankings (RRF by default,
scale-invariant and a good default):

```bash
tucodb query papers.db 'CALL HYBRID_SEARCH(
    sparse_index="abstract_bm25", sparse_query="graph database",
    dense_property="embedding", dense_query=tensor([0.9, 0.1, 0.0, 0.2]),
    limit=5
  ) YIELD ?object, ?score, ?sparse_score, ?dense_score
  RETURN ?object.title, ?score, ?sparse_score, ?dense_score'
```

Use `fusion="linear"` or `"dbsf"` and `alpha=` to weight the dense branch; `labels=[...]`
filters both branches. Details and more examples: [Hybrid Search](../reference/search.md#5-hybrid-search-bm25--dense-vector).

**Weighted multi-field ranking** — one index per field, combined with weights. Create a
title index first (`CREATE BM25 INDEX "title_bm25" WITH { property: "title" }`), then:

```mql
MATCH (?p :Paper)
LET ?s = 2.0 * BM25_SCORE(?p, "title_bm25", "graph") + BM25_SCORE(?p, "abstract_bm25", "graph")
ORDER BY ?s DESC
RETURN ?p.title, ?s
LIMIT 5
```

This approximates BM25F; each field index can carry its own stemmer and stopwords.

## 6. Keep it fast as data changes

**Choose a backend at CREATE time.** The default `"bpt"` stores one B+Tree record per
posting. `"blocks"` stores 128-document compressed blocks and is faster to search on large
corpora (~1.7× top-k at 20k documents in the engine benchmark), with identical results:

```bash
tucodb query papers.db 'CREATE BM25 INDEX "abstract_blocks" WITH { property: "abstract", backend: "blocks" }'
```

**Rebuild scoring bounds after heavy updates.** MaxScore pruning uses per-term upper bounds
that incremental updates keep exact but can only loosen (a delete cannot know the new
extremum without a scan). Results stay correct; only speed degrades. `REINDEX` rebuilds the
bounds from the postings in one pass — an update statement, fully journaled and
rollback-safe, leaving postings and scores untouched:

```bash
tucodb query papers.db 'REINDEX "abstract_bm25"'
```

Run it after large update batches, or periodically on write-heavy indexes. Inspect your
indexes any time with `SHOW BM25 INDEX`.

## 7. Common errors

| Message | Cause |
| :--- | :--- |
| `BM25 index "x" does not exist` | Typo in the index name, or the index was dropped. `SHOW BM25 INDEX` lists them. |
| `BM25_SCORE() query must be a string` | The query argument evaluated to a non-string (e.g. a number or `NULL`). |
| `BM25 k1 must be a finite number >= 0.0` / `b must be ... in [0.0, 1.0]` | Out-of-domain scoring override. |
| `Invalid stemmer: "x"` / `Invalid backend: "x"` | Unknown option value; the message lists the valid set. |
| `REINDEX currently supports BM25 indexes only` | `REINDEX` on a text or other index kind. |

## Next steps

- [Search reference](../reference/search.md) — every option, yield slot, and the scoring formula.
- [Expressions reference](../reference/expressions.md) — `BM25_SCORE`, vector distance functions.
- [Server guide](server.md) — run search over HTTP, or expose it to AI agents via MCP.
