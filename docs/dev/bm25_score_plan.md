# BM25_SCORE & BM25 Improvement Plan

_Status: proposal · Written 2026-12-23 · Baseline commit: `8945e81` (master)_

This document has two parts. **Part I** explains the design the way a lecture would: from the
BM25 formula, through how TucoDB stores and retrieves it today, to the semantics and execution
design of a declarative `BM25_SCORE(...)` expression and the improvements around it. **Part II**
is the phased roadmap to implement it.

Scope: BM25 functionality, speed, documentation and user-friendliness. The companion roadmap
items (ANN vector indexes, learned sparse vectors) are referenced where they share machinery but
are tracked in [`roadmap_pending.md`](roadmap_pending.md).

---

# Part I — Design

## 1. What BM25 computes

BM25 (Okapi BM25) scores a document $d$ against a query $q$ as a sum over query terms:

$$\text{score}(d, q) = \sum_{t \in q} \text{IDF}(t) \cdot \text{qtf}(t) \cdot \frac{tf(t,d) \cdot (k_1 + 1)}{tf(t,d) + k_1 \left(1 - b + b \cdot \frac{|d|}{\text{avgdl}}\right)}$$

Each factor answers one question:

| Factor | Question | Intuition |
| :--- | :--- | :--- |
| $\text{IDF}(t)$ | How informative is this term? | A term in 2 of 10 documents discriminates; a term in 9 of 10 barely does. |
| $\text{qtf}(t)$ | How often does the user ask for it? | Repeating a query term scales its contribution linearly. |
| TF saturation ($k_1$) | Does repetition keep helping? | The 10th occurrence of "graph" adds much less than the 2nd. $k_1$ caps the curve: as $tf \to \infty$ the fraction approaches $k_1 + 1$. |
| Length normalization ($b$) | Is the match dense or diluted? | One "graph" in a 10-token title beats one in a 10,000-token body. $b=0$ ignores length; $b=1$ fully normalizes. |

TucoDB uses the Lucene-style non-negative IDF ([`cursor.rs`](../../src/storage/sparse_search/cursor.rs), `bm25_idf`):

$$\text{IDF}(t) = \ln\!\left(1 + \frac{\max(0,\; N - df(t) + 0.5)}{df(t) + 0.5}\right)$$

so scores are always $\ge 0$ and a term in more than half the documents still contributes a
little instead of going negative.

**Worked example.** Three documents of 10 tokens each ($N = 3$, $\text{avgdl} = 10$), defaults
$k_1 = 1.2$, $b = 0.75$. Query: `"graph"`, with $df = 2$ and $tf = 2$ in document A:

- $\text{IDF} = \ln(1 + \frac{3 - 2 + 0.5}{2 + 0.5}) = \ln(1.6) \approx 0.4700$
- TF factor $= \frac{2 \cdot 2.2}{2 + 1.2 \cdot (0.25 + 0.75 \cdot 1)} = \frac{4.4}{3.2} = 1.375$
- $\text{score}(A) \approx 0.4700 \cdot 1.375 \approx 0.6463$

A document that matches no query term scores exactly **0** (empty sum). This distinction —
*not in the index* vs *in the index with score 0* — becomes the NULL-vs-0.0 rule in §4.

## 2. How TucoDB stores and retrieves BM25 today

Recap of [`search_architecture.md` §4](../internals/search_architecture.md); the new design must
preserve every invariant listed there.

**Storage** (all inside the `.db`, journaled like any other pages):

1. **Vocabulary** — `PagedTrie`: normalized token → `(term_id, df)`.
2. **Postings** — `BPlusTree<14>`, doc-ID ordered:
   `[term_id 4B | entity_id 6B | tf u16 | doc_len u16]`. Inline `doc_len` means scoring never
   needs a second lookup, and deletes are reconstructible from `old_value`.
3. **Term stats** — `BPlusTree<8>`: `[term_id | max_tf | min_doc_len]`, the ingredients of a
   per-term score upper bound.
4. **Header** — corpus counters $N$, `total_tokens` (→ `avgdl`), and `backend_kind`
   (`1 = BPlusTree`, `2` reserved for block-compressed postings).

**Retrieval** — exact MaxScore over the `PostingCursor` trait:

- Each term cursor carries a **guaranteed upper bound**
  $\text{UB}(t) = \text{IDF}(t) \cdot \text{qtf} \cdot f(\text{max\_tf}, \text{min\_doc\_len})$.
  Because $f$ increases in $tf$ and decreases in $|d|$, the bound stays exact even as `avgdl`
  drifts or the user overrides `k1`/`b` at query time.
- Cursors are sorted by UB; once the heap holds $k$ hits with threshold $\theta$, cursors whose
  cumulative UB prefix is $< \theta$ become *non-essential*: they are only probed (with monotonic
  `seek`) when a candidate's essential score plus their prefix could still beat $\theta$.
- A selective label filter (`SortedIds` with < 256 IDs) switches to direct seeking through the
  candidate IDs.
- Result order is always `(score DESC, entity_id ASC)`; the strict `<` in the essential test is
  what makes tie-breaking exact.

**Two existing entry points matter for this plan:**

- `Bm25Index::search_top_k[_with_cancel]` — the retrieval above; backs `CALL BM25_SEARCH` and
  the sparse branch of `HYBRID_SEARCH`.
- `Bm25Index::score_entities(query, entity_ids, k1, b)` — the **exact score of specific
  entities**, one B+Tree point probe per (term, entity) pair. Built for hybrid backfill (T6).
  This is precisely the primitive a per-row `BM25_SCORE` expression needs; it already exists.

**The gap.** Search is only reachable through `CALL`, which *produces* rows. You cannot:

```mql
-- re-score a graph join with lexical relevance
MATCH (?a :Author)-[:Wrote]->(?p :Paper)
WHERE ?a.name == "Ada"
RETURN ?p.title, BM25_SCORE(?p, "paper_bm25", "graph joins") AS ?s
ORDER BY ?s DESC

-- fuse lexical and vector evidence with your own weights
LET ?s = 0.7 * BM25_SCORE(p, "paper_bm25", $q) + 0.3 * COSINE_SIMILARITY($v, p.emb)
```

`CALL BM25_SEARCH` can be joined downstream, but it always runs a full retrieval first, cannot
be weighted against other evidence inside an expression, and cannot score a *given* entity
without retrieving it. The vector side already solved the analogous problem:
`COSINE_DISTANCE(...)` is an ordinary expression with a zero-materialization lowering and an
optimizer rewrite to `TensorTopKScan`. **BM25_SCORE should follow that precedent exactly.**

## 3. Syntax

```mql
BM25_SCORE(object, index_name, query [, k1 [, b]])
```

- `object` — a node/edge expression, usually a pattern variable (`?p`) or fixed reference.
- `index_name` — string naming a BM25 index (literal, `$param`, or expression).
- `query` — the text query, analyzed with the index's own normalization/tokenization/stopwords.
- `k1`, `b` — optional per-call overrides, validated exactly as in `CALL BM25_SEARCH`.

Positional arguments match every existing built-in function (`COSINE_DISTANCE`, `EDIT_DISTANCE`,
`NORMALIZE`); named arguments stay a `CALL`-procedure feature. The function is case-insensitive
like the rest of MQL. It is usable anywhere an expression is: `LET`, `WHERE`, `ORDER BY`,
`RETURN`, `HAVING`, arithmetic.

Deliberately **not** in scope: a dict-literal argument form (`BM25_SCORE(?p, {index: ..., ...})`).
Dict literals are a separate language workstream (roadmap Track C); nothing here depends on them.

## 4. Semantics

The contract, in the same style as the vector-distance rules in [`search.md` §4](../reference/search.md):

| Situation | Result |
| :--- | :--- |
| `object` is `NULL` or unbound | `NULL` |
| `object` is a node but the index targets edges, or vice versa | `NULL` |
| `object` has no indexed value for the property (missing key, non-string value, or a value the index holds no postings for) | `NULL` |
| `object` is indexed but matches no query term (incl. empty or all-stopword query) | `0.0` |
| Otherwise | Exact BM25 score, `Double`, $\ge 0$, higher is better |
| `index_name` does not name a BM25 index | **Error** (at plan time when the name is a literal; otherwise at execution) |
| `query` is not a string | Type error |
| `k1`/`b` outside their domains | Error, same messages as `CALL BM25_SEARCH` |

Rationale:

- **NULL vs 0.0** mirrors the tensor functions ("no comparable value → NULL") and the hybrid
  backfill convention (`score_entities` omits non-matches, i.e. score 0). `NULL` means *the
  question is undefined for this entity*; `0.0` means *defined, and the answer is zero*.
  `ORDER BY` puts NULL last in both directions, so unscored entities never displace real hits.
- **Wrong target kind is NULL, not an error**, so one query can score mixed node/edge streams
  without branching, exactly like comparing tensors of different dimensions.
- **Unknown index is an error**, consistent with `CALL BM25_SEARCH`; a typo should not silently
  turn every score into NULL.

**Determinism invariant (new, applies to all BM25 paths).** Floating-point addition is not
associative, so the summation order over query terms must be canonical for the per-row
expression, `score_entities`, and MaxScore to agree bit-for-bit. Today `analyze_text` returns a
`HashMap`, whose iteration order is unspecified. The design fixes this:

> All BM25 scoring sums term contributions in **ascending `term_id` order**, with `avgdl`, `N`
> and the IDF weights snapshotted once per query execution.

A query execution holds a read permit for its whole lifetime (`RowStream`, S3 fix), so the
corpus cannot change mid-query: one snapshot per execution is both stable and consistent across
operators. The shared vehicle is a `PreparedQuery` value (sorted terms, IDF weights, `k1`, `b`,
`avgdl`) built once and consumed by `search_top_k`, `score_entities` and `Bm25ScoreExpr`.
Existing MaxScore results may shift in the last ulp when the order is canonicalized; expected
CSVs are checked and updated in the same phase, and the change is noted in the CHANGELOG.

## 5. Execution design: three tiers

The lesson from the tensor side: *an expression is a semantic contract; the optimizer is free to
satisfy it with any operator that produces the same rows.* We apply the same tiering.

### Tier 1 — Per-row exact scoring (always available)

`LogicalExpr::Bm25Score` lowers in `Optimizer::lower_expr` to a `Bm25ScoreExpr`
(`src/query/expr/`), the analogue of `TensorPropDistanceExpr`:

- With a **literal index name**, resolve `Arc<Bm25Index>` + metadata at plan time (the catalog
  already caches live handles in `bm25_indexes`; `get_bm25_index` is a cheap map lookup).
- Build the `PreparedQuery` once per execution when the query text is constant (literal or
  `$param`); otherwise memoize the last query string and re-prepare only when it changes.
- Per row: resolve `object` → `Value::Node`/`Edge` → entity id; check target kind; probe postings
  once per query term (point range probe, as `score_entities` does today) and sum in canonical
  order. No `HashMap` allocation per row — a single-entity variant of `score_entities` returning
  `f64` directly.

Cost model: $O(|q| \cdot \log_B \text{postings})$ per row, with the vocabulary walk and IDF
computation amortized over the whole execution. This is the right plan when the row stream is
already small — after a selective `MATCH`, a label filter, or a join. It is the *wrong* plan for
`MATCH (?p :Paper) ... ORDER BY score LIMIT 10` over a million papers, which motivates Tier 2.

### Tier 2 — Top-K rewrite (the fast path)

Hook `try_build_bm25_top_k_scan` into the `Op::TopK` dispatch in
[`optimizer/mod.rs`](../../src/query/optimizer/mod.rs), right next to
`try_build_tensor_top_k_scan` and `try_build_ordered_property_scan`. It rewrites

```mql
MATCH (?p :Paper)
LET ?s = BM25_SCORE(?p, "paper_bm25", "graph joins")
ORDER BY ?s DESC
LIMIT 10
```

into the existing `Bm25SearchScan` (MaxScore, `limit = 10`, labels from the BGP), binding `?p`
and `?s` through its yield slots. Preconditions mirror the tensor rewrite:

1. Top-level scope (`safe_assigned_vars.is_empty()`), no `DISTINCT`, single sort item, **DESC**.
2. Sort expression is `BM25_SCORE` directly or via a single-binding `Op::Let`.
3. Child is a single-node BGP with 0+ fixed labels (no edges, properties, ranges, or paths),
   optionally preceded by `Op::Let` on `UnitTable` whose bindings don't reference the target.
4. `object` is the bare target variable; `index_name` is a string literal; `query`, `k1`, `b`
   are literals, params, or pre-`LET` variables not referencing the target.
5. The index targets **nodes** (a single-node BGP cannot bind edges).

`OFFSET` follows the tensor scan: fetch `offset + limit`, skip the first `offset` rows.
`Bm25SearchScan` gains the offset handling (it currently has none).

Correctness argument (what makes the rewrite semantics-preserving):

- MaxScore returns *all* entities with score > 0, ordered `(score DESC, entity_id ASC)`,
  truncated to `limit + offset`. Entities with score 0 or NULL sort after every positive score
  under `ORDER BY ... DESC` (NULL last), so they can only appear past the positive hits — the
  scan emits exactly the prefix the naive plan would, **provided** the naive plan's tie order
  matches. The naive `TopK` breaks score ties by its own stable order, not by entity id; the
  rewrite must therefore only fire when ties cannot change the visible prefix, or the naive
  path's tie-break must be aligned. Decision: align `TopK` tie-breaking for this expression to
  `(score DESC, entity_id ASC)` is *not* generally possible, so instead the rewrite is allowed
  to reorder equal-score rows at the LIMIT boundary — document this as the one observable
  difference (same set of scores, possibly different entities among exact ties), matching the
  freedom `CALL BM25_SEARCH` already has. Tests assert score-prefix equality, not row identity,
  across the tie boundary.
- Labels: the BGP's fixed labels become the scan's `labels` argument; `resolve_entity_filter`
  already implements "has all labels" with the same semantics as the BGP scan.
- Corpus snapshot: both paths run under the same read permit (§4), so IDF/avgdl agree.

`EXPLAIN` shows the rewrite, as the tensor scan does:
`Bm25SearchScan(index="paper_bm25", limit=10, offset=0) [rewritten from ORDER BY BM25_SCORE]`.
When the rewrite does not fire, `EXPLAIN ANALYZE` shows the per-row `Bm25Score` evaluation inside
the normal plan, so users can see why a query is slow.

### Tier 3 — Threshold pushdown (later phase)

`WHERE BM25_SCORE(?p, "idx", $q) > 2.5` can be answered by MaxScore with the heap threshold
$\theta$ pinned to 2.5 instead of "the k-th best so far": the same UB machinery prunes, and every
surviving candidate is verified exactly. This needs a `search_above_threshold` variant of
`search_top_k` (unbounded result collection, fixed floor) and a rewriter rule for a `Filter`
directly over a single-node BGP. Combined `WHERE score > t ORDER BY score DESC LIMIT k` uses the
floor as the initial heap threshold. Same exactness argument as MaxScore; no false negatives
because UBs are guaranteed upper bounds.

## 6. Speed: where the time goes, and what to do

Ordered by effort/impact, all measurable with [`benches/engine_bench.rs`](../../benches/engine_bench.rs)
(`bm25_top10_search` exists; new benches listed in the roadmap):

1. **Scoring arithmetic** ([`cursor.rs`](../../src/storage/sparse_search/cursor.rs) `bm25_tf_norm`,
   `BptBm25Cursor::score_current`): `k1 * (1 - b)` and `k1 * b / avgdl` are recomputed per
   posting. Precompute both once per cursor. Pure win, no format change. (Review §4.3.)
2. **Query preparation**: `analyze_text` allocates a `Vec<String>` + `HashMap` and re-walks the
   trie per call; with `PreparedQuery` (§4) this happens once per execution, shared by all rows
   and both branches of hybrid search.
3. **Index build** ([`bm25.rs`](../../src/storage/sparse_search/bm25.rs) `bulk_build`): the trie
   is touched once per *(document, term)* pair. Count `df` in memory during the posting sort,
   then insert each term once. Several-times-faster `CREATE BM25 INDEX`. (Review §4.1.)
4. **Analyzer allocations** (`analyze_text`, `tokenize.rs`): per-document `Vec<String>` +
   `HashMap` on the update path; reuse buffers and count terms in a scratch map. (Review §4.2.)
5. **Bound decay**: `(max_tf, min_doc_len)` only ever loosen on updates, so MaxScore pruning
   decays on frequently updated indexes (review §4.2). Exact per-term tracking would need a
   per-term heap of all `(tf, len)` pairs — too much storage. Instead: a maintenance operation
   that rebuilds the term-stats tree from one postings pass inside a write transaction
   (`BPlusTree::bulk_load_into_buffer_manager` already exists), exposed as a `CALL` procedure
   (working name `REINDEX`, final name at implementation). Optionally auto-trigger when a
   looseness counter crosses a threshold.
6. **Block-Max WAND postings** (`backend_kind = 2`, reserved in the header): 128-doc
   VarInt/PForDelta blocks with per-block `max_impact`, behind the existing `PostingCursor`
   trait (plus optional `block_max_bound()` / `block_end_doc_id()`). Fewer page reads per seek,
   better cache locality, and block-level skipping on top of term-level MaxScore. `Bm25Index`,
   `Bm25SearchScan` and `HybridSearchScan` stay unchanged; the format addition is additive
   (backend 1 databases keep working). This is the big large-corpus win and the main format
   change in this plan.
7. **Per-row probe cost** (Tier 1): after a join, rows arrive in arbitrary entity order, so
   cursors cannot seek monotonically; point probes are the honest cost. The mitigation is
   structural: Tier 2 removes the per-row path entirely for the common top-k shape, and the
   docs teach the idiom.

## 7. Functionality extensions

- **Stemming.** Optional `stemmer: "none" | "en" | "es"` in `CREATE BM25 INDEX`, applied in
  `analyze_text` right after stopword filtering (the reserved hook). Config grows by one byte
  and bumps `version` to 2; version-1 indexes keep working unchanged. Applying a stemmer to an
  existing index requires drop + recreate (same rule as the normalization-table change); the
  error/docs say so. Implementation: a compact Porter-style stemmer in pure Rust, no new
  dependency, with golden tests against published vocabularies.
- **Multi-field scoring (BM25F), composition first.** True BM25F needs per-field tf/lengths in
  the postings and field weights in the config — a real format change. But `BM25_SCORE` makes
  the useful 80% expressible today, with one index per field:

  ```mql
  LET ?s = 2.0 * BM25_SCORE(?p, "title_bm25", $q) + BM25_SCORE(?p, "body_bm25", $q)
  ```

  Document this recipe; revisit native BM25F only if users hit its limits (it cannot reproduce
  BM25F's per-field length normalization exactly — say so in the docs).
- **Learned sparse vectors (SPLADE / BGE-M3 / miniCOIL).** `PostingPayload::Weight(f32)` and the
  `PostingCursor`/MaxScore machinery were built for this. It is a *new index kind* (integer
  dimension IDs, no trie needed), not a BM25 mode; it gets its own DDL/procedure and later a
  `SPARSE_SCORE` expression mirroring this design. Tracked as a follow-on track in
  [`roadmap_pending.md`](roadmap_pending.md) Track B; the `PreparedQuery`/cursor work here is
  shared groundwork.
- **Non-goals (for now):** phrase/proximity queries, required/excluded term operators (`+`/`-`),
  wildcard index names for BM25 (scores across indexes are not comparable), snippets/highlights,
  native multi-field BM25F. Each can be layered on later without breaking this design.

## 8. Documentation & user-friendliness

The feature is only done when a user can discover it and predict its behavior:

1. **[`docs/reference/search.md`](../reference/search.md)** — new §3.3 "Scoring with
   `BM25_SCORE`": syntax, the NULL/0.0/error table from §4, and four recipes: re-scoring a graph
   join, the top-k idiom (with a note on when the fast path fires), manual lexical+vector fusion,
   weighted multi-field scoring. A short "how BM25 scores" box linking the formula intuition.
2. **[`docs/reference/expressions.md`](../reference/expressions.md)** — `BM25_SCORE` entry in
   §4.4 Built-in Functions, with its null rules, next to the tensor functions.
3. **[`docs/internals/search_architecture.md`](../internals/search_architecture.md)** — new §4.5
   "Declarative scoring & rewrites": `PreparedQuery`, the canonical summation-order invariant,
   `Bm25ScoreExpr`, rewrite preconditions, EXPLAIN shapes. Update §7 extension points as items
   land (stemming hook consumed, BMW backend, etc.).
4. **Guide** — a task-oriented `docs/guides/full-text-search.md` (import → create index → query →
   tune `k1`/`b` → score & fuse → hybrid), linked from `docs/README.md` and the README table.
   The reference stays the contract; the guide teaches the workflow.
5. **Errors & EXPLAIN** — plan-time validation of literal index names with the same message as
   `CALL`; EXPLAIN visibility of both execution tiers (§5) so performance is never a mystery.
6. **CHANGELOG + README** — Unreleased entries per phase; README feature bullet when the MVP
   ships ("declarative BM25 scoring composable with graph patterns and vector similarity").

---

# Part II — Roadmap

Phases are ordered so that each one ships independently and keeps `cargo test`, clippy and the
integration suite green. **Format policy:** Phases 0–4 change no on-disk format. Phase 5 adds
`backend_kind = 2` (additive); Phase 6 bumps the BM25 config version (additive). Batch 5 and 6
into one minor release so users rebuild indexes at most once before the 1.0 format freeze.

| Phase | Scope | Complexity | Done when |
| :--- | :--- | :---: | :--- |
| **0. Baseline & invariants** ✅ | Record `engine_bench` BM25 baselines (search, build). Introduce `PreparedQuery` with canonical `term_id`-ascending summation; route `search_top_k` and `score_entities` through it. Golden tests: per-entity scores bit-identical across paths. | S | Baselines recorded; `bm25_hybrid_test` green (expected CSVs updated only if last-ulp shifts); determinism test added. |
| **1. BM25_SCORE MVP (Tier 1)** ✅ | Parser arm + `LogicalExpr::Bm25Score`; `Bm25ScoreExpr` lowering with plan-time index resolution and per-execution query preparation; single-entity scoring primitive (no per-row `HashMap`); full §4 semantics incl. plan-time unknown-index error. | M | New integration dataset `integration_tests/bm25_score/` (semantics table covered: NULL cases, 0.0, edge indexes, overrides, params); `parser_test` + `bm25_hybrid_test` cases; search.md §3.3 + expressions.md entry landed. |
| **2. Top-K rewrite (Tier 2)** ✅ | `try_build_bm25_top_k_scan` in the `Op::TopK` dispatch; `Bm25SearchScan` offset support; EXPLAIN annotation; tie-boundary test policy from §5. | M | Correctness tests: rewritten vs non-rewritten plans agree on score prefixes (incl. OFFSET, labels, pre-LET, params); `explain_test` plan-shape cases; bench shows top-k parity with `CALL BM25_SEARCH`; docs note the fast path. |
| **3. Scoring & build speed** ✅ | Per-cursor precomputed constants; `bulk_build` df-counting (one trie insert per term); analyzer buffer reuse on the update path. | S–M | Benches: build time and top-10 search improve measurably at `--scale 20000`+; no result changes (checksums); review §4 items closed. |
| **4. Threshold & maintenance (Tier 3)** ✅ | `search_above_threshold` (fixed-floor MaxScore); `WHERE BM25_SCORE(...) > t` rewrite; term-stats rebuild procedure (`REINDEX` working name) in a write transaction; optional auto-trigger on looseness. | M | Threshold results equal the naive filter exactly; decay bench (heavy updates → rebuild → pruning restored); procedure tests incl. rollback. |
| **5. Block-Max WAND backend** ✅ | `backend_kind = 2`: block layout spec (128-doc VarInt/PForDelta + `max_impact`), build path, `PostingCursor` impl with block bounds, backend selection at CREATE time; backend-1 compatibility. | L | Same hits/scores as backend 1 on randomized corpora (model test); large-corpus bench win; crash/rollback tests cover the new pages; format spec in internals doc. |
| **6. Stemming & multi-field docs** ✅ | `stemmer` option (config v2), pure-Rust EN/ES stemmers with golden tests; rebuild semantics + errors; BM25F composition recipe documented. | M | Stemmed indexes retrieve morphological variants; v1 indexes unchanged; docs updated. |
| **7. Docs & UX polish** ✅ | `docs/guides/full-text-search.md`; README bullet; CHANGELOG; error-message audit; Admin UI search box uses `BM25_SCORE` (optional). | S | Guide linked from docs/README.md and README; a new user can go from `.qm` file to fused search using only the guide. |

Follow-on (separate track, shared machinery): learned sparse index kind + `SPARSE_SCORE`;
native BM25F if composition proves insufficient; ANN indexes per `roadmap_pending.md` Track B.

### Phase 0 log (2026-12-23)

- Baseline `bm25_top10_search` (`--scale 20000`, fresh machine state): min 0.450 ms, median
  0.455 ms. Later same-session runs drifted slower overall (setup 0.35 s → 0.53 s), so A/B
  comparisons use interleaved runs: pristine HEAD min 0.634 ms vs Phase 0 min 0.671 ms
  (**+6%**), the cost of recording per-term contributions for the canonical re-sum.
  Phase 3's precomputed scoring constants are expected to recover more than this.
- `PreparedQuery`/`PreparedTerm` landed in `bm25.rs`; `search_top_k` and `score_entities`
  route through `prepare_query`; `score_entity_prepared` and `has_indexable_content` added
  for Phase 1. `PostingCursor` gained `term_id()`.
- Canonicalization is deferred to heap-admitted candidates (generation-stamped contributions);
  pruning and heap admission still use the traversal-order partial sum, as before.
- Tests: `phase0_canonical_summation_is_bit_identical_across_paths` (all five scoring paths,
  with k1/b overrides); `bm25_hybrid_test`, `known_bugs_test`, lib `sparse_search` and the
  `hybrid_search` E2E suite all green with **no expected-CSV changes**.
- Addendum (2026-12-24): `bulk_build` and `index_str` now insert tokens in sorted order, so
  term-id assignment — and thus the canonical summation order and the last ulp of multi-term
  scores — is reproducible across builds of the same corpus (previously it depended on
  `HashMap` iteration order). No format change; needed for exact-score E2E fixtures.

### Phase 1 log (2026-12-24)

- `BM25_SCORE(object, index_name, query [, k1 [, b]])` landed: `LogicalExpr::Bm25Score`
  (all traversal/rewrite sites), parser arm + arg helper, `Bm25ScoreExpr`
  (`src/query/expr/bm25_score.rs`) with plan-time literal-index resolution, per-execution
  `PreparedQuery` memoization, and the full §4 semantics including the lazy zero-score
  membership check (`has_indexable_content`).
- Tests: `phase1_bm25_score_semantics_and_parity` (bit-parity with CALL incl. overrides and
  params, NULL/0.0 cases, WHERE/ORDER BY/LIMIT, RETURN aliases, arithmetic, edge indexes,
  error cases); parser unit tests (`test_parse_bm25_score_function`, `..._errors`);
  `parser_test` suite green.
- E2E: new `integration_tests/bm25_score/` dataset (20 nodes / 20 edges; 8 positive queries,
  4 error cases), expected CSVs generated from an **independent Python oracle** implementing
  the documented formula with the engine's f64 operation order — 12/12 pass, multi-term
  scores bit-exact.
- Docs: `search.md` §3.3 (+ §1 table), `expressions.md` §4.4 entry,
  `search_architecture.md` §4.4–4.5 (+ §7 update), CHANGELOG Unreleased, README feature bullet.
- Superseded by Phase 2 (below): the top-k rewrite landed the same day.

### Phase 2 log (2026-12-24)

- `Optimizer::try_build_bm25_top_k_scan` hooked into the `Op::TopK` dispatch beside the tensor
  rewrite; preconditions exactly as §5 (top-level, no DISTINCT, single DESC key, single-node
  BGP with fixed labels, literal node-target index, query/k1/b as literals/params/pre-LET vars;
  property-read arguments keep the per-row path). Builds `BM25_SEARCH` `CallArgs` with
  `limit = offset + limit`.
- `Bm25SearchScan` gained `with_order_by_rewrite(pre_lets, offset)`: pre-LETs evaluated in
  `begin`, `offset` rows skipped; EXPLAIN shows the args, offset and
  `[rewritten from ORDER BY BM25_SCORE]`.
- Tests: `phase2_bm25_top_k_rewrite_matches_naive_and_call` (score-prefix parity vs the naive
  two-key plan, OFFSET window, label/override/pre-LET/param parity with CALL, ASC fallback,
  RETURN re-evaluation); `test_explain_bm25_score_top_k_rewrite` (rewrite fires + annotation,
  ANALYZE stats, five non-rewriting shapes); 3 new E2E fixtures (`topk_rewrite`, `topk_offset`,
  `topk_label` with a `:Featured` label) — dataset 15/15.
- Bench (`--scale 20000`): `bm25_score_top10_rewrite` min 0.500 ms vs `bm25_top10_search`
  min 0.488 ms — parity. Note: a labeled `MATCH (?d :Doc)` builds a full-corpus EntityFilter
  the unlabeled CALL does not; the bench uses `MATCH (?d)` for a fair comparison.
- Docs updated: search.md §3.3 performance note, internals §4.5 + §7, CHANGELOG,
  roadmap_pending.md.

### Phase 3 log (2026-12-24)

- **`Bm25Scoring`** (cursor.rs): precomputed `k1+1`, `k1*(1-b)`, `k1*b/avgdl`; denominator
  reassociated to `tf + (k1*(1-b) + (k1*b/avgdl)*dl)` — one multiply-add per posting instead
  of a division. `bm25_tf_norm` delegates to it; `PreparedQuery.scoring` carries it; cursors,
  `score_entities`, `score_entity_prepared` and upper bounds all use the same form, so the
  bit-identical invariant holds (determinism test green). The reassociation shifts scores in
  the last ulp vs the naive formula: one E2E fixture value changed
  (`overrides_top3`: …0992 → …0988); all fixtures regenerated from the updated independent
  oracle and bit-exact again (15/15).
- **`bulk_build` restructure**: tokens interned to provisional ids during the scan; df and
  bounds counted in `Vec`s; final trie ids assigned once per term in sorted token order via
  new `PagedTrie::insert_string_with_df`; postings remapped, sorted, deduped (T2 df decrement
  preserved). Per-doc token sort dropped (determinism now comes from the global sorted
  insertion).
- **Analyzer reuse**: `TokenizeType::tokenize_into` reuses the token vector and its string
  buffers (`tokenize` delegates; old per-call variants removed); `AnalyzeScratch` reuses the
  counts map across documents in `bulk_build`.
- **Bench A/B** (interleaved with pristine HEAD, `--scale 20000`, same machine state):
  `bm25_top10_search` min 0.448 → 0.435 ms (**−3%** vs HEAD — the Phase 0 canonicalization
  overhead is fully recovered); new `bm25_build` workload (drop+create, 5 iters) min
  101.7 → 42.2 ms (**2.4× faster**). Review §4.1–4.3 build/scoring items closed.
- Docs: internals §4.2 + §4.4, CHANGELOG Changed entry (incl. last-ulp note).

### Phase 4 log (2026-12-24)

- **Fixed-floor MaxScore**: `maxscore_above_threshold_with_cancel` + selective-seek variant
  (cursor.rs); static essential partition (the floor never rises), same guaranteed UBs and
  canonical summation; `Bm25Index::search_above_threshold[_with_cancel]`; shared
  `build_cursors` helper. `Bm25SearchScan::with_threshold` collects above the floor and
  truncates to the limit arg.
- **Rewrites**: `try_build_bm25_threshold_scan` hooked into `Op::Where`; the TopK path peels
  an `Op::Where` below it (floor + top-k combined). Shared bottom half extracted into
  `bm25_scan_from_parts` + `Bm25ScoreParts`. `bm25_threshold` recognizes `>`, `>=` and flipped
  `<`/`<=` with finite numeric literals; fire rule: strict `t >= 0`, inclusive `t > 0`
  (at/below zero the naive filter admits indexed 0.0 rows the scan cannot emit).
- **REINDEX shipped as an update statement, not a CALL** (open decision 1 resolved): writes
  must run under a write permit, and CREATE/DROP INDEX already set the precedent.
  `UpdateAction::Reindex` → `GraphCatalog::refresh_bm25_stats` →
  `Bm25Index::rebuild_term_stats` (postings pass → bulk-loaded stats tree → header root
  pointer rewrite), then catalog reopens the handle, swaps map + hook, reclaims old pages.
  Rollback-safe via `reload_in_memory_state`. Auto-tighten trigger (open decision 2) deferred:
  manual/periodic REINDEX first; no write-amplification surprise.
- Tests: `phase4_threshold_rewrite_matches_naive_filter` (set + bit parity across ops,
  flipped form, WHERE+TopK combo, labels/overrides, inclusive-zero fallback),
  `phase4_reindex_restores_tight_bounds` (bounds loosen on updates → exact after REINDEX,
  results bit-identical, errors, rollback + commit), `test_explain_bm25_threshold_rewrite`
  (annotations + three non-firing shapes); 3 new E2E fixtures incl. an exact-boundary `>=`
  case and a `pre/03_reindex.mql` — dataset 18/18. New bench `bm25_threshold_search`.
- Bench (`--scale 20000`): top-k parity holds (CALL 0.440 ms vs rewrite 0.442 ms min);
  `bm25_threshold_search` (floor 1.0) returns 15374/20000 hits in 3.06 ms min — the floor
  prunes ~23% of the corpus and avoids per-row scoring of the rest; build still ~42 ms.
- Full verification: `cargo test` all suites, clippy `-D warnings`, E2E **393/393**.
- Docs: search.md §3.3 note + new §3.4, mql.md Search section, internals §4.5, CHANGELOG.

### Phase 5 log (2026-12-24)

- **Format** (`backend_kind = 2`, additive): block directory `BPlusTree<26>` keyed
  `(term_id, first_doc)` → `(page, num_docs, max_tf, min_doc_len, last_doc)`; one 4 KB page
  per ≤128-doc block, varint `(doc_delta, tf, doc_len)` interleaved. Per-block bounds are
  `(max_tf, min_doc_len)` — not a float impact — so they stay exact under query-time k1/b
  overrides and avgdl drift. Config v2 adds the backend byte; v1 payloads decode as Bpt.
- **Implementation**: `blocks.rs` (BlockStore, BmwBm25Cursor, PageReclaim); `PostingsStore`
  + `Bm25Cursor` enums dispatch all posting ops/cursors; `PostingCursor` gained
  `block_max_bound()`/`block_end_doc_id()` defaults. Updates rewrite blocks in place
  (split past 128, page freed via catalog allocator when emptied); `compute_term_bounds`
  serves REINDEX on both backends. `WITH { backend: "bpt" | "blocks" }` flows through
  config → action → executor.
- **Bug caught by the model test**: predecessor probe key must maximize payload bytes, or a
  block starting exactly at the target doc is excluded from the reverse range (point scores
  returned 0). Fixed in `dir_key`.
- **Tests**: `phase5_blocks_backend_matches_bpt_under_updates` (two live indexes on one
  property; bit-parity of top-k/threshold/overrides/point scores after each of 60 seeded
  random SET/INSERT/DELETE steps, deterministic block emptying, REINDEX, rollback);
  crash + error-injection scenario `bm25_blocks` (multi-block terms, rewrites, reclamation,
  rolled-back batch, drop); new E2E dataset `bm25_blocks` (5/5, same corpus/values as
  `bm25_score`).
- **Bench** (`--scale 20000`, same run): blocks top-10 min **0.383 ms vs 0.634 ms Bpt
  (1.66×)**; declarative rewrite on blocks identical to CALL (0.383 ms). Whole-block
  skipping inside MaxScore left as a tuning follow-up (bounds already exposed).
- Docs: internals §4.6 format spec, search.md backend option + guidance, CHANGELOG.
- Open decision 3 resolved: 128-doc VarInt first; PForDelta only if future benches justify.

### Phase 6 log (2026-12-25)

- **Stemmers** (`stem.rs`, pure Rust, no deps): English = classic Porter (1980), golden-tested
  against Porter's sample vocabulary (~75 pairs) — implementation verified correct on first
  run; Spanish = simplified Snowball-inspired (pronoun stripping, iterative guarded suffix
  removal, accent folding, `ñ` preserved), documented as simplified rather than full Snowball.
  Porter is not idempotent in general (expected; matches reference).
- **Config v3** adds the stemmer byte; decode accepts v1/v2/v3 with missing fields defaulted
  (unit-tested with hand-crafted v1/v2 payloads). Stemmer fixed at CREATE; change = drop +
  recreate (same rule as normalization). Applied in `analyze_text` after stopword filtering,
  symmetric index/query, both backends — all scoring paths stay bit-identical.
- **DDL**: `WITH { stemmer: "none" | "en" | "es" }` (aliases english/spanish/español) flows
  config → action → executor like `backend`; invalid values error with the valid set.
- **Tests**: 7 stemmer unit tests; `phase6_stemming_retrieves_variants` (EN/ES variant recall,
  query-side stemming, stopword interaction, BM25_SCORE parity, invalid option, v1/v2/v3
  decode, reopen persistence); new E2E dataset `bm25_stem` (6/6: EN variants via CALL and via
  BM25_SCORE rewrite, ES casa/gato/niño, invalid-stemmer error).
- **Docs**: search.md stemmer option + guidance + multi-field note, internals §4.7 (pipeline +
  config versioning), CHANGELOG. BM25F composition recipe was already documented in Phase 1.
- Note: the plan table said "config v2" for stemming; Phase 5 took v2, so stemming is v3.

### Phase 7 log (2026-12-25)

- **Guide**: `docs/guides/full-text-search.md` — import → create index → CALL search →
  BM25_SCORE (join re-scoring, top-k + EXPLAIN, NULL vs 0.0) → k1/b tuning + stemming →
  manual fusion + HYBRID_SEARCH + weighted multi-field → blocks backend + REINDEX + SHOW →
  common-errors table. Linked from docs/README.md and README; README Search bullet extended.
- **Every guide step executed against the real binary** on the guide's own corpus (import,
  CALL, join, top-k, EXPLAIN rewrite, overrides, stemming recall, manual fusion, hybrid,
  blocks, REINDEX, SHOW) — all work. This caught a real doc bug: the join example used
  `a`/`p` without `?` (fixed node names, not variables); fixed in the guide, search.md §3.3
  and this plan's Part I example.
- **Error-message audit**: all BM25 error paths reviewed — arity errors carry line/col,
  invalid backend/stemmer list the valid set, k1/b state domain + received value, unknown
  index is consistent across CALL/BM25_SCORE/REINDEX, type errors name the argument. Every
  message is covered by a unit/integration/E2E test. No changes needed.
- **Admin UI search box (optional item): deferred.** The UI's MQL Studio already runs
  BM25_SCORE/hybrid queries; a dedicated search box is a new UI feature, out of scope for a
  docs/UX polish phase. Recorded as a future UX candidate.
- CHANGELOG was maintained per phase; Unreleased section reviewed for coherence.
- Docs-only phase: no Rust changes, so no test re-run required (full suite was green at the
  end of Phase 6: 404/404 E2E).

### Verification commands

```bash
# Subsystem tests (search)
cargo test -q --lib sparse_search
cargo test -q --test bm25_hybrid_test --test parser_test --test explain_test

# E2E (Bash / Git Bash on Windows)
./scripts/run-tests.sh --no-color --failures-only bm25
./scripts/run-tests.sh --no-color --failures-only hybrid_search

# Benchmarks (baseline in Phase 0, deltas in 2/3/4/5)
cargo bench --bench engine_bench -- --scale 20000

# Hygiene before finishing any phase
cargo fmt --all
cargo clippy --all-targets -- -D warnings
```

### Open decisions (resolve at implementation time)

1. ~~Maintenance procedure name~~ **Resolved (Phase 4):** shipped as the `REINDEX "name"`
   update statement (write-transaction semantics like CREATE/DROP INDEX), BM25-only for now.
2. ~~Auto-tighten trigger~~ **Resolved (Phase 4):** deferred — manual/periodic `REINDEX`
   first; revisit if users report decay without a maintenance habit.
3. ~~BMW block size / compression~~ **Resolved (Phase 5):** 128-doc VarInt blocks shipped;
   PForDelta only if future benches justify the complexity. Whole-block skipping inside
   MaxScore remains a tuning follow-up (per-block bounds are already exposed on the cursor).
4. Whether the tensor-style rewrite should later generalize to a shared "scored top-k"
   framework once `SPARSE_SCORE` exists (avoid premature abstraction; decide when the third
   score function lands).
