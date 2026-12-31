# Multi-Graph MQL — Implementation Plan

> **Companion specification:** [`../guides/multi-graph.md`](../guides/multi-graph.md)
> **Branch:** `multi-graph`

This document breaks down the implementation of multi-graph MQL (`1 .db = 1 graph`, coexisting `USE <g>`, `GRAPH <g> { ... }`, `CALL { [USE <g>] [WITH ...] ... }`, `@graph` qualification, `$param` graph names, and `COALESCE`) into six incremental milestones. Every milestone lands green with targeted tests and preserves zero-overhead single-graph execution.

---

## Core Architectural Strategy

Inside a single-graph `BGPIter`, `BindingId` and `Value::Node(NodeId)` use 6-byte `.db`-local integer IDs for fast B+Tree seeks and Leapfrog Triejoin. Rather than paying an ID-remapping cost on single-graph queries, multi-graph queries introduce an explicit **`GraphScope` boundary**:

- **Inside `GraphScope(slot)`:** `LeapfrogOptimizer`, `GreedyOptimizer`, RPQs, and all 14 B+Trees run **unchanged** against `catalog(slot)`'s local `NodeId`s.
- **Crossing a `GraphScope` boundary (multi-graph queries only):** `GraphScopeIter` converts exported nodes `NodeId ↔ Value::NodeName` (portable across `.db` files, cached per iterator) and tags exported edges/paths with `GraphSlot(u16)`.
- **Single-graph queries:** Emit no `GraphScope`, keep `ExecutionContext::graphs = None`, keep `Value::Node(NodeId)` / `Value::Edge(EdgeId)`, keep `EXPLAIN` unchanged, and keep `_e0` + TIPC v1 byte-identical.

---

## Milestones

### Milestone 0 — `COALESCE` Expression *(Standalone)*
- [x] **Parser & Logical AST** (`src/query/parser/expr_parser.rs`, `src/query/logical/expr.rs`):
  - Parse case-insensitive `COALESCE(expr_1[, expr_2, ...])` (1+ arguments; 0 args is a parse error).
  - Add `LogicalExpr::Coalesce(Vec<LogicalExpr>)` with variable/property collection, `Display`, and `GroupBy` validation support.
- [x] **Physical Expression & Optimizer** (`src/query/expr/mod.rs`, `src/query/optimizer/mod.rs`, `src/query/optimizer/rewriter.rs`):
  - Add short-circuiting `CoalesceExpr(Vec<Box<dyn BindingExpr>>)`: returns the first argument `!= Value::Null` (preserving falsy non-null values `0`, `0.0`, `false`, `""`, `[]`, `{}`), or `Value::Null` if all are `Null`.
  - Support `COALESCE` in `RETURN`, `LET`, `WHERE`, `GROUP BY`, `HAVING`, `ORDER BY`, `INSERT`, and `SET`.
- [x] **Docs & Tests:**
  - Document `COALESCE` in `docs/reference/expressions.md` and `docs/reference/mql.md`.
  - Add unit tests in `src/query/parser/expr_parser.rs` & `src/query/expr/mod.rs` and E2E cases in `integration_tests/expressions/`.

### Milestone 1 — `GraphWorkspace`, `GraphSlot`, & Portable Multi-Graph `Value`s
- [x] **Workspace & Locking** (`src/db.rs`, `src/workspace.rs`):
  - Introduce `GraphSlot(u16)` and a `GraphWorkspace` / `GraphResolver` registry mapping logical graph names (plain or namespaced `org/team/name`) to open `Database` handles plus an optional default graph.
  - Implement canonical sorted lock acquisition (shared read locks for read-only graphs, exclusive write lock for at most 1 write target, deduplicated when two references resolve to the same graph).
- [x] **Execution Context** (`src/query/context.rs`):
  - Add `pub graphs: Option<Arc<Vec<GraphContextEntry>>>` (`None` in single-graph mode; slot `0` = ambient/default in multi-graph mode).
- [x] **Portable Multi-Graph Runtime Values** (`src/catalog/value.rs`, `src/catalog/resolved.rs`):
  - Add `Value::NodeName(Arc<NodeName>)`, `Value::ScopedEdge(GraphSlot, EdgeId)`, and `Value::ScopedPath(GraphSlot, Arc<GraphPath>)`.
  - Define `Eq`/`Ord` for portable values: canonical `NodeName` ordering for nodes, `(slot, edge_id)` equality for scoped edges.
  - Update `ResolvedValue` (`ScopedEdge`) and `ResolvedPath` (`graph: Option<Arc<str>>`) (`None` for single-graph queries, `Some(canonical_name)` for multi-graph queries) and update `ValueResolver` for multi-catalog resolution.

### Milestone 2 — Parser, Logical AST, & Static Scope Analyzer (`USE`, `GRAPH { }`, `@graph`, `$param`)
- [x] **Lexer** (`src/query/parser/lexer.rs`):
  - Add `TokenKind::At` (`@`). Keep `USE`, `GRAPH`, and `WITH` as contextual `TokenKind::Ident` so existing node names `(USE)`, `(GRAPH)`, `(WITH)`, labels `:GRAPH`, and properties `?p.use` remain valid.
- [x] **Parser & AST** (`src/query/parser/mod.rs`, `src/query/parser/expr_parser.rs`, `src/query/logical/graph.rs`, `src/query/logical/op.rs`, `src/query/logical/expr.rs`):
  - Parse `USE <GraphRef> [AS <alias>]` and `GRAPH <GraphRef> [AS <alias>] { <EmbeddedPatternBlock> }` where `GraphRef ::= Ident | StringLiteral | Parameter` (`?var` rejected).
  - Resolve `$param` in `GraphRef` against `Params` (must be bound and `Value::String`, validated with graph path rules).
  - Parse `@<GraphRef>` tightly bound before `.key` (`?p@social.name`, `LABELS(?p@social)`, `PROPERTIES(?p@social)`, `BM25_SCORE(?p@social, ...)`, `DESCRIBE ?p@social`, `Ada@social.name`, `_e0@finance`).
  - Add `Op::GraphScope` and `LogicalExpr::Qualified` / `LogicalExpr::QualifiedProperty` / `DerivedExpr::Qualified*` / `DescribeTarget::Qualified`.
- [x] **Static Scope Analyzer** (`src/query/logical/graph.rs`):
  - Enforce single-graph vs. multi-graph scope rules (`|G_scope| == 1` vs `>= 2`, treating distinct `$g1`/`$g2` as multi-graph statically even when bound to the same string).
  - Enforce mandatory `@graph` on graph-dependent ops in multi-graph outer scopes, edge graph-locality (no cross-graph edge variable reuse, no wrong-graph edge qualifier, no unqualified `_e0`), alias uniqueness, single-writer rule, and foreign-edge mutation rejection.
- [x] **Tests:** Exhaustive parser & negative error-case tests in `tests/parser_test.rs`.

### Milestone 3 — Physical Multi-Graph Execution, Cross-Graph Joins, & ETL Writes
- [x] **`GraphScopeIter`** (`src/query/executor/binding_iter/graph_scope.rs`):
  - On `begin()`: resolves any incoming outer-bound `Value::NodeName` variables into `slot`-local `NodeId` via `catalog(slot)`'s `NameNode` B+Tree (short-circuiting to 0 rows if absent).
  - On `next()`: converts exported `NodeId` → cached `Value::NodeName`, tags exported edges/paths with `GraphSlot`.
- [x] **Optimizer, Scoped Expressions, & Workspace API** (`src/query/optimizer/mod.rs`, `src/query/expr/scoped.rs`, `src/query/expr/bm25_score.rs`, `src/query/expr/str_fn.rs`, `src/query/executor/binding_iter/describe.rs`, `src/workspace.rs`):
  - Switch active `self.catalog` when lowering `Op::GraphScope(slot, child)` so `LeapfrogOptimizer`, `GreedyOptimizer`, RPQs, and range scans run natively on each `.db`.
  - Plan cross-graph joins between sibling `GraphScope` blocks via `HashJoin` (`Value`-based) and correlated `IndexNestedLoopJoin`/`IndexLeftOuterJoin`/`SemiAntiJoin` probing `GraphScopeIter`'s `NameNode` B+Tree.
  - Lower `@graph`-qualified property, `LABELS`, `PROPERTIES`, `BM25_SCORE`, `DESCRIBE`, and edge literal expressions against `ctx.catalog_for(slot)`.
  - Support multi-graph `OPTIONAL`, `EXISTS`/`NOT EXISTS`, `UNION [ALL]`, `GROUP BY`/`HAVING`, `DESCRIBE ?p@g`, direct `@other` enrichment, `EXPLAIN [ANALYZE]` (`GraphScope(<name>)` omitted on single-graph queries), and `GraphWorkspace::query`/`execute`/`explain`.
- [x] **Cross-Graph ETL Updates** (`src/query/executor/update.rs`):
  - Allow reading from $N$ graphs in `MATCH`/`OPTIONAL`/`WHERE` while applying mutations atomically to the single write target's `WriteTransaction` (eager Halloween-safe read materialization).
- [x] **Tests:** Comprehensive Rust integration suite `tests/multi_graph_test.rs` covering all examples and border cases in `multi_graph_guide.md`.

### Milestone 4 — Correlated `CALL { [USE <g>] [WITH ...] ... }` Subqueries
- [x] **Parser & Logical AST** (`src/query/var.rs`, `src/query/parser/mod.rs`, `src/query/logical/op.rs`, `src/query/logical/graph.rs`):
  - Upgrade `VarManager` to nested lexical scopes so `CALL { ... }` inner variables never collide with or leak into outer scopes.
  - Parse `[OPTIONAL] CALL { [USE <GraphRef> [AS <alias>]] [WITH ?v1, ...] <QueryBody> }` (LL(1)-disambiguated from `CALL proc(...)` by `{`), plus `OPTIONAL { ... }` chaining after `CALL { ... }`.
  - Add `Op::CallSubquery { input, subquery, imported_vars, exported_vars, optional }`.
- [x] **Physical Operator & Optimizer** (`src/query/executor/binding_iter/correlated_apply.rs`, `src/query/optimizer/mod.rs`, `src/query/optimizer/rewriter.rs`):
  - Implement `CorrelatedApplyIter` (inner & left-outer semantics, isolated `inner_binding`/`inner_binding_id` buffer swapping so `HashGroupBy`/`OrderBy`/`TopK`/`UnionIter` never clobber outer bindings).
  - Preserve outer single-graph context when a `CALL` only returns plain scalar outputs (e.g., `SUM`, `COUNT`, `BM25_SEARCH` scores) while keeping global `GroupBy` above `GraphScopeIter` so missing nodes still yield `(0, null)`.
- [x] **Tests:** Single-graph and multi-graph `CALL { ... }` tests (per-group Top-K, correlated aggregation, `OPTIONAL CALL`, `CALL BM25_SEARCH` enrichment, `UNION` inside `CALL`, nested `CALL`, and cross-graph ETL writes) in `tests/parser_test.rs` & `tests/multi_graph_test.rs`.

### Milestone 5 — Output Formatting, `TIPC`, Server, CLI, & Bindings
- [x] **Formatting & HTTP JSON** (`src/catalog/resolved.rs`, `src/server/codec.rs`, `src/query/expr/str_fn.rs`, `src/cli/remote.rs`):
  - Keep `_e0`, `(Ada)-[_e0 :Paid]->(Alan)`, and `{"$t": "edge", "id": 0}` when the query touches 1 graph.
  - Format `_e0@finance` (or `_e0@"org/team/finance"` using canonical graph name), `(Ada)-[_e0@finance :Paid]->(Alan)`, `{"$t": "edge", "id": 0, "graph": "finance"}`, and `"graph"` on multi-graph `Path` envelopes when the query touches 2+ graphs.
- [x] **TIPC Wire Protocol** (`src/query/ipc.rs`, `bindings/{python,node,client-ts,wasm}/`, `ui/vendor/tipc/`, `docs/reference/ipc-protocol.md`):
  - Single-graph streams remain byte-identical TIPC v1 (verified by `ipc_golden.tipc`).
  - Multi-graph streams set `COL_FLAG_HAS_GRAPH = 0x02` on `ColumnEncoding::Edge` (`buf1` = graph dictionary, `buf2` = `u16[n]` indices or empty when 1 graph) and emit `val_tag::QUALIFIED_EDGE` (`15`) / `val_tag::QUALIFIED_PATH` (`16`) in `Mixed`.
- [x] **Server, CLI, & Bindings** (`src/server/routes.rs`, `src/server/stream.rs`, `src/cli/query.rs`, `bindings/{python,node,wasm}/`):
  - Server multi-graph execution, NDJSON/CSV/TIPC streaming, & pre-execution RBAC checks on every referenced graph + canonical sorted locking.
  - CLI `--graph name=path.db`, `--dir <folder>`, and `--default <name>` on `tucodb query`.
  - Embedded `Workspace` bindings in Python, Node.js, and WASM.
- [x] **Docs & Tests:**
  - Promoted `docs/dev/multi_graph_guide.md` to `docs/guides/multi-graph.md`, updated `docs/README.md`, `docs/reference/mql.md`, `docs/reference/ipc-protocol.md`, `docs/reference/http-api.md`, and `docs/guides/cli.md`.
  - Added multi-graph HTTP/TIPC/RBAC tests in `tests/http_api_test.rs`, CLI `--graph`/`--dir` tests in `tests/cli_test.rs`, and TIPC round-trip tests in `src/query/ipc.rs`.
