# RPQ Engine Optimizations: Implemented & Pending Roadmap

This document tracks all Regular Path Query (RPQ) performance optimizations already implemented in HupaluDB—along with their measured release benchmark results—and documents the pending optimization roadmap so work can resume seamlessly in future sessions.

---

## 1. Benchmark Baseline (`benches/path_bench.rs`)

All measurements below were collected in release mode (`--bench path_bench`) on the persistent synthetic 200k-node / ~1.3M-edge graph (`target/bench_data/path_bench_200k`, 256 MB buffer pool):

- **Main component:** 150,000 nodes (`N0..N149999`), ~750k `:Knows` edges (avg out-degree 5) + ~250k alternating `:A`/`:B` edges across `N0..N99999`.
- **Disconnected component:** 50,000 nodes (`U0..U49999`), ~200k `:Knows` edges + ~80k `:A`/`:B` edges.
- **Hub-to-far skew subgraph:** Hub `H0` (25,000 outgoing `:Knows` edges) connected via a narrow 7-hop chain to `T_far` (backward degree 1).
- **Join probes:** 40 `:ProbeSrc` × 40 `:ProbeDst` = 1,600 endpoint pairs.

### Part A — End-to-End MQL Queries

| Benchmark | Pre-Opt Baseline | After Bundle 1+2 | After #1 | After #2 | After #3 | Current (After #4) | Result |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `e2e_any_shortest_enum_endpoint_150k` | ~120 ms | 74.65 ms | 74.65 ms | 74.65 ms | 32.38 ms | **17.72 ms** | `150007` |
| `e2e_any_shortest_enum_path_150k` | ~130 ms | 96.89 ms | 96.89 ms | 96.89 ms | 64.58 ms | **45.81 ms** | `150007` |
| `e2e_any_shortest_enum_multistate_100k` | ~75 ms | 49.77 ms | 49.77 ms | 49.77 ms | 31.47 ms | **22.51 ms** | `50000` |
| `e2e_any_shortest_check_hub_to_far` | ~2.9 ms | 0.90 ms | 0.90 ms | 0.93 ms | 0.90 ms | **0.85 ms** | `len=131` |
| `e2e_any_shortest_check_unreachable_50k` | ~94 ms | 27.44 ms | 27.44 ms | 27.44 ms | 30.07 ms | **16.96 ms** | `0` |
| `e2e_any_shortest_check_join_1600_probes` | 4,555.26 ms | 4,555.26 ms | 89.17 ms | 91.86 ms | 94.47 ms | **74.37 ms** | `1600` |
| `e2e_all_shortest_check_hub_to_far` | 161.23 ms | 161.23 ms | 161.23 ms | 1.78 ms | 2.72 ms | **1.74 ms** | `1` |
| `e2e_acyclic_check_self_abort` | — | 0.02 ms | 0.02 ms | 0.02 ms | 0.02 ms | **0.02 ms** | `0` |

### Part B — Pure RPQ Engine A/B (Pre-Bundle-1+2 Baseline vs Current)

| Workload | Baseline | After #3 | Current (After #4) | Total Speedup |
| :--- | ---: | ---: | ---: | ---: |
| `ab_enum_endpoint_150k` | 118.27 ms | 27.52 ms | **14.79 ms** | **7.99×** |
| `ab_enum_with_path_150k` | 107.65 ms | 30.24 ms | **17.26 ms** | **6.24×** |
| `ab_check_hub_skew_far` | 2.37 ms | 0.85 ms | **0.71 ms** | **3.33×** |
| `ab_check_unreachable_50k` | 86.28 ms | 27.06 ms | **16.57 ms** | **5.21×** |
| `ab_check_multistate_unreachable_40k` | 56.74 ms | 18.22 ms | **11.59 ms** | **4.89×** |
| `ab_check_1600_join_probes` | 266.37 ms | 88.65 ms | **73.35 ms** | **3.63×** |

---

## 2. Already Implemented Optimizations

### Foundation Fixes
- **Zero-dependency `FxHashMap` / `FxHashSet`** (`src/query/executor/binding_id_iter/paths/mod.rs`): Replaced SipHash with fast integer hashing for all RPQ visited tables and DAG maps.
- **Restricted BFS `Check`-mode pruning** (`src/query/executor/binding_id_iter/paths/restricted_bfs.rs`):
  - Instant abort on `ACYCLIC` when `start == end`.
  - Never expand past `end_node_id` for `SIMPLE` / `ACYCLIC`.
  - `should_enqueue` distance cutoff for `ANY SHORTEST` / `ALL SHORTEST` / `SHORTEST k` / `SHORTEST k GROUPS`.
  - Hoisted arena borrows out of inner loops.

### Bundle 1 — Compact Memory & Hot-Loop Overhead
- **Packed arena nodes** (`src/query/executor/binding_id_iter/paths/path_store.rs`):
  - `ChainNode` packed from 40 bytes to 24 bytes (bit-packed `label_id` + `inverse` + `dfa_state`).
  - `PredEdge` packed from 32 bytes to 20 bytes.
- **Contiguous parallel-edge deduplication** (`src/query/executor/binding_id_iter/paths/index_provider.rs`): `PathNeighborIter::next_distinct_node()` skips duplicate parallel edges in a single register compare for `ANY` / `ANY SHORTEST WALKS`.
- **Skip `node_exists` on non-nullable DFAs**: Non-nullable DFAs naturally produce zero neighbors for nonexistent nodes without an extra `node_name` B+Tree lookup.
- **Reusable scratch buffers** across `begin()` calls in `AnyWalksBfsCheck`, eliminating per-probe heap churn inside joins.

### Bundle 2 — Dense Bitsets, Leapfrog Seeking & Single-Label Fast Path
- **Node ID upper bound** (`GraphCatalog::node_id_upper_bound()` in `src/catalog/`): Exposes dense node ID range for bitset sizing.
- **Adaptive dense bitsets** (`src/query/executor/binding_id_iter/paths/visited_set.rs`): `NodeVisitedSet` and `ProductVisitedSet` start as small `FxHashSet`s and promote to `DirtyBitSet` at 256 entries, with $O(\text{dirty words})$ reset across join probes.
- **Single-label transitive closure specialization** (`src/query/executor/binding_id_iter/paths/automaton.rs`, `any_walks.rs`): `SingleLabelClosure` detects `:L+`, `:L*`, `^:L+`, `^:L*` and routes to state-free `SingleLabelAnyWalksEnum` and single-label `AnyWalksBfsCheck`.
- **Work-balanced bidirectional BFS** (`AnyWalksBfsCheck` in `any_walks.rs`): Chooses the cheaper frontier using `edges_scanned + frontier_len` to resist power-law hubs.
- **Sorted-frontier leapfrog cursor** (`SortedLabelCursor` in `index_provider.rs`): Uses `BptIter::seek_and_peek` over sorted frontiers.

### Optimization #1 — BGP Join Ordering for RPQ `Check` vs `Enum` (**51× speedup** on join benchmark)
- **Files:** `src/query/executor/binding_id_iter/paths/automaton.rs`, `src/query/optimizer/plans/path_plan.rs`, `src/query/optimizer/greedy_optimizer.rs`.
- Added `RpqDfa::distinct_labels()` and `RpqDfa::max_finite_hops()`.
- Gave `PathPlan` realistic catalog-backed `estimate_output_size()` and `estimate_cost()` reflecting the difference between $O(|E|)$ `Enum` and $O(\sqrt{|E|})$ bidirectional `Check`.
- Added 2-step RPQ endpoint-binding lookahead in `GreedyOptimizer`: when a `PathPlan` has one bound endpoint and one unbound endpoint `?other`, evaluate taking a selective plan binding `?other` first (small Cartesian product) if `|A| × |B| × check_cost < |A| × enum_cost`.
- **Measured impact:** `e2e_any_shortest_check_join_1600_probes` dropped from **4,555.26 ms → 89.17 ms** (now **74.37 ms** after #4).

### Optimization #2 — Bidirectional `AllShortestWalksCheck` (**90×+ speedup**)
- **Files:** `src/query/executor/binding_id_iter/paths/path_store.rs`, `src/query/executor/binding_id_iter/paths/all_shortest_walks.rs`, `src/query/optimizer/plans/path_plan.rs`.
- Added `PathArena::BidirectionalDag` and `PathStore::reset_bidirectional_dag(...)` for lazy `(fwd_prefix, bridge_edge, bwd_suffix)` materialization (including 0-hop and `reversed`).
- Replaced unidirectional `AllShortestWalksCheck` with work-balanced bidirectional level-synchronous DAG search that stops immediately after finishing the first level where forward and backward DAGs intersect ($O(b^{d/2})$ instead of $O(b^d)$), skips non-meeting insertions once the first bridge is recorded, and lazily enumerates every `(fwd_dag_path × bridge × bwd_dag_path)` via 3-level Cartesian DFS.
- Updated `PathPlan::estimate_cost()` to give `ALL SHORTEST WALKS` `Check` bidirectional $O(\sqrt{|E|})$ cost.
- **Measured impact:** `e2e_all_shortest_check_hub_to_far` dropped from **161.23 ms → 1.74 ms**.

### Optimization #3 — Sorted-Level `SortedLabelCursor` Inside `Enum` (**1.5×–2.3× speedup**)
- **Files:** `src/query/executor/binding_id_iter/paths/any_walks.rs`, `src/query/executor/binding_id_iter/paths/all_shortest_walks.rs`.
- Replaced `VecDeque` random-order FIFO expansion in `SingleLabelAnyWalksEnum`, `AnyWalksBfsEnum`, and `AllShortestWalksEnum` with two reusable level buffers (`cur`/`next`).
- Sorts each BFS depth by `node_id` (or `(dfa_state, node_id)`) and sweeps each `(dfa_state, transition)` run through a single `SortedLabelCursor` while staying 100% lazy for `LIMIT k` and preserving exact shortest-path order.
- **Measured impact:** `e2e_any_shortest_enum_endpoint_150k` dropped from **74.65 ms → 32.38 ms**; `ab_enum_endpoint_150k` went from **1.5× → 4.65×** vs baseline.

### Optimization #4 — Pinned-Leaf Batched Edge Reads in `BptIter` (**1.4×–1.86× speedup across all RPQs**)
- **Files:** `src/storage/bplus_tree/iter.rs`, `src/storage/bplus_tree/mod.rs`, `src/query/executor/binding_id_iter/paths/index_provider.rs`, `any_walks.rs`, `all_shortest_walks.rs`.
- Added `PinnedLeafScanner<'a, N>`, `BptIter::scan_pinned_leaf()`, and `BptIter::can_seek_in_current_leaf()` so `leaf.page.read()` (`std::sync::RwLock::read` / Windows SRWLOCK) is acquired **once per 4 KB leaf page** instead of once per edge, decoding records in-place with zero `Record<22>` copies.
- Upgraded `SortedLabelCursor` with `scan_one_leaf<DISTINCT_NODE>()` and `scan_all_sorted<DISTINCT_NODE>()` handling cross-leaf node continuations, cross-leaf parallel-edge dedup, and multi-label leaf boundaries (`last_rec[0..4] != label_b`).
- Wired into `SingleLabelAnyWalksEnum` & `AnyWalksBfsEnum` (via a leaf-sized pending buffer, still lazy for `LIMIT k`), `AnyWalksBfsCheck`, `AllShortestWalksEnum`, and `AllShortestWalksCheck`, switching frontier buffers to contiguous `(dfa_state, idx, node_id)` structs to eliminate random arena pointer chasing during sort/scan.
- **Measured impact:** `ab_enum_endpoint_150k` dropped from **27.52 ms → 14.79 ms** (**7.99×** vs baseline, ~19.7 ns/edge straight out of B+Tree pages); `e2e_any_shortest_enum_endpoint_150k` dropped from **32.38 ms → 17.72 ms**; `e2e_any_shortest_check_unreachable_50k` dropped from **30.07 ms → 16.96 ms**.

### Bidirectional Layered `SHORTEST k` / `SHORTEST k GROUPS` & `SortedLabelCursor` (`09e1791`)
- **Files:** `src/query/executor/binding_id_iter/paths/shortest_k_check.rs`, `shortest_k_walks.rs`, `all_shortest_walks.rs`.
- Replaced unidirectional `SHORTEST k WALKS` / `SHORTEST k GROUPS WALKS` `Check` with a work-balanced bidirectional layered predecessor DAG (`ShortestKWalksCheck`, `ShortestKGroupsWalksCheck`) and migrated `ShortestK*` `Enum` and `Check` onto `SortedLabelCursor`.

### Optimization #8 — Path Materialization Elision for Unused / Nullness-Only Consumers (**1.8×–3.0× speedup**)
- **Files:** `src/query/optimizer/mod.rs`, `src/query/optimizer/plans/path_plan.rs`, `src/query/executor/binding_iter/bgp_iter.rs`, `src/query/executor/binding_iter/group_by.rs`.
- Added static `PathVarUsage` (`Unused` / `ExistenceOnly` / `Full`) analysis over rewritten logical plans with explicit output boundaries (`Op::Return` / `Op::Union`), conservatively falling back to `Full` for `Op::Update`, `COUNT(DISTINCT ?p)`, `COUNT(DISTINCT *)`, `STR(?p)`, `LEN(?p)`, `GROUP BY ?p`, `ORDER BY ?p`, or direct `RETURN ?p`.
- When a path variable is `Unused` or `ExistenceOnly` (`COUNT(?p)` non-distinct, `?p IS NULL`, `?p IS NOT NULL`):
  - `PathPlan::with_materialize_path(false)` passes `path_var = None` into the physical path iterator (routing `AnyWalks` `Enum`/`Check` into endpoint-only / reachability-only bitset paths without `ChainNode` arenas) while keeping `path_var` in `PathPlan::get_vars()` for `BGPIter::assign_nulls()`.
  - `BGPIter` skips `PathStore::materialize()` and binds `ExistenceOnly` path variables to a zero-allocation `Value::Bool(true)` sentinel on match (`Value::Null` on `assign_nulls()` for unmatched `OPTIONAL`s), and also prunes unreferenced anonymous variables in the `GreedyOptimizer` path.
  - `HashGroupBy` avoids cloning `Value` via `into_owned()` for non-distinct `COUNT(expr)`.
- **Measured impact (schema v2 `path_bench`, `--compare` against pre-#8 baseline):**
  - `e2e_any_shortest_enum_path_150k` (`COUNT(?p)`): **46.76 ms → 19.82 ms (2.36×)** (now matches endpoint-only `19.58 ms`)
  - `e2e_any_shortest_enum_multistate_100k` (`COUNT(?p)`): **22.69 ms → 9.53 ms (2.38×)**
  - `e2e_any_shortest_enum_path_notnull_150k` (`WHERE ?p IS NOT NULL`): **48.28 ms → 21.50 ms (2.25×)**
  - `e2e_all_trails_enum_bounded_6` / `bounded_7`: **4.89 ms → 2.71 ms (1.81×)** / **25.52 ms → 14.36 ms (1.78×)**
  - `e2e_all_acyclic_enum_bounded_6`: **4.92 ms → 2.69 ms (1.83×)**
  - `e2e_shortest_2_groups_enum_multistate` / `e2e_shortest_3_walks_enum_150k`: **187.74 ms → 145.44 ms (1.29×)** / **209.23 ms → 174.68 ms (1.20×)**
  - `e2e_hub_to_hub_1hop_check` (`COUNT(?p)`): **0.85 ms → 0.29 ms (2.99×)**
  - Controls unchanged: `e2e_any_shortest_enum_path_str_b5` (**3.33 ms → 3.31 ms**), `e2e_any_shortest_enum_path_distinct_b5` (**2.83 ms → 2.85 ms**), `e2e_optional_path_count_unreachable` (`0`, **578.97 ms → 524.66 ms**).

### Optimization #7 — Bidirectional Walk Pre-Check & Backward Co-Reachability Pruning for `RestrictedBfsCheck` (**26×–309× speedup**)
- **Files:** `src/query/executor/binding_id_iter/paths/restricted_bfs.rs`, `tests/path_query_test.rs`.
- Added a lazy, work-balanced bidirectional walk pre-check (`SortedLabelCursor::scan_all_sorted`) to `RestrictedBfsCheck` (`TRAILS`, `SIMPLE`, `ACYCLIC`) with reusable per-iterator scratch buffers:
  1. **Fast unreachability & finite-hop cutoff:** Immediately rejects unreachable pairs (and bounded DFAs once `fwd_depth + bwd_depth >= max_finite_hops`) in $O(b^{d/2})$ without exploring any restricted paths.
  2. **Shortest-walk short-circuit for `ANY` / `ANY SHORTEST`:** Since $\text{Restricted} \subseteq \text{Walks}$, whenever the shortest walk already satisfies `RESTRICTOR`, emits it directly via `PathArena::Bidirectional` and stops.
  3. **Exact `bwd_dist` + admissible A* lower bound in Stage 3:** Supplies exact backward walk distances (`bwd_map`) with bounded backward continuation (`expand_bwd_bounded`) and tight `known_best_len` (for `ALL SHORTEST`) so Stage 3 prunes any dead-end state not in `bwd_map` (when `bwd_complete`) or whose lower bound `next_dist + h(v, s) > max_len` exceeds the finite-hop or optimal-length budget.
- **Measured impact (schema v2 `path_bench`, `--compare` against post-#8 baseline):**
  - `e2e_any_simple_check_dead_target_b7`: **10.96 ms → 0.04 ms (309.5×)**
  - `e2e_any_trails_check_far`: **25.41 ms → 0.12 ms (205.3×)**
  - `e2e_all_trails_check_unreachable_b7`: **10.86 ms → 0.07 ms (152.0×)**
  - `e2e_any_simple_check_unreachable_b7`: **11.13 ms → 0.08 ms (135.1×)**
  - `e2e_all_simple_check_bounded_6`: **2.06 ms → 0.08 ms (26.7×)**
  - `e2e_any_acyclic_check_hub_to_b2`: **53.15 ms → 2.01 ms (26.5×)**
  - Overhead guard `e2e_any_trails_check_short_2hop_guard`: **0.02 ms → 0.02 ms** (zero overhead).

### Optimization #5 — Epoch-Invalidated In-Memory CSR Cache (**2.1×–7.7× speedup across RPQs; 27.3× vs baseline**)
- **Files:** `src/catalog/csr_cache.rs`, `src/catalog/mod.rs`, `src/catalog/graph_catalog.rs`, `src/query/executor/binding_id_iter/paths/index_provider.rs`, `tests/path_query_test.rs`.
- Added `CsrCache` on `GraphCatalog` (default 64 MiB LRU-bounded budget, 26.41 MiB for all 16 `(label, dir)` slices on the 200k-node / 1.35M-edge benchmark DB):
  - **Compact SoA layout (`CsrAdj`):** `offsets: Vec<u32>`, `neighbors: Vec<u32>`, and separate `edges: CsrEdges` (`Vec<u32>` with automatic promotion to `Vec<u64>` if any 48-bit edge ID exceeds `u32::MAX`), built in a single sequential `BptIter::scan_pinned_leaf` pass without holding the cache write lock. Because `edges` is separate from `neighbors`, reachability/endpoint-only scans never pull edge IDs into cache.
  - **O(1) ACID epoch invalidation:** Atomic `epoch: AtomicU64` bumped on `insert_edge`, `delete_edge`, and `reload_in_memory_state` (rollback clears cached memory immediately). Builds re-check the epoch before publishing so concurrent mutations never publish stale slices.
  - **Proportional lazy heat trigger (`(edge_count / 3).max(512)`):** Keeps cold one-shot point/check queries and write-heavy interleaved workloads on B+Tree (zero cold penalty or write-thrashing) while promoting full traversals and multi-probe joins mid-flight.
  - **Lock-free local cache on `PathIndexProvider`:** Caches up to 16 `(label_id, inverse)` `Arc<CsrAdj>` handles guarded by a single `AtomicU64::load(Acquire)` epoch check, wired transparently behind `SortedLabelCursor`, `PathNeighborIter`, and `StartNodeIter`.
- **Measured impact (schema v2 `path_bench`, `--compare` against post-#7 baseline):**
  - `ab_enum_endpoint_150k`: **14.39 ms → 4.60 ms (3.13×; 27.30× vs pre-Bundle-1+2 baseline, ~6.1 ns/edge)**
  - `ab_check_1600_join_probes`: **72.16 ms → 12.77 ms (5.65×; 20.11× vs baseline)**
  - `e2e_any_shortest_check_join_1600_probes`: **69.16 ms → 9.00 ms (7.69×; 506× vs pre-opt 4,555 ms)**
  - `e2e_wide_alt_8labels_enum_20k`: **6.69 ms → 1.57 ms (4.26×)**
  - `e2e_any_shortest_unfixed_multistate`: **83.77 ms → 23.93 ms (3.50×)**
  - `e2e_optional_path_count_unreachable`: **647.74 ms → 191.51 ms (3.38×)**
  - `e2e_shortest_3_check_join_1600_probes`: **373.41 ms → 151.13 ms (2.47×)**
  - `e2e_any_shortest_enum_endpoint_150k` / `path_150k`: **17.81 ms → 7.76 ms (2.29×)** / **18.43 ms → 8.17 ms (2.25×)**
  - `e2e_any_shortest_join_enum_40_closure`: **747.28 ms → 331.73 ms (2.25×)**
  - `e2e_all_shortest_enum_endpoint_150k`: **130.14 ms → 75.92 ms (1.71×)**
  - Lifecycle guards: `lc_cold_open_check_hub_to_far` (**0.94 ms → 0.91 ms**, zero cold penalty), `lc_warm_after_cold_enum_150k` (**17.66 ms → 7.67 ms**, 2.30×), `lc_write_invalidate_check` (**25.10 ms → 27.15 ms**, `0->1->0` exact, zero write thrashing).

### Optimization #6 — Bit-Parallel Multi-Source BFS (MS-BFS) (**2.5×–6.1× speedup**)
- **Files:** `src/query/executor/binding_id_iter/paths/ms_bfs.rs`, `src/query/executor/binding_id_iter/paths/mod.rs`, `src/query/optimizer/plan.rs`, `src/query/optimizer/plans/path_plan.rs`, `src/query/optimizer/plans/index_nested_loop_plan.rs`, `src/query/executor/binding_iter/group_by.rs`, `tests/path_query_test.rs`.
- Added 64-wide bit-parallel MS-BFS (`MsBfsKernel`, `MsBfsJoinId`, `UnfixedMsBfs`) backed by an adaptive `DirtyMaskTable` (`Small(FxHashMap)` → `Dense(Vec<u64>)` with sparse dirty-index clearing and combined drain+clear, skipping frontier sorts on dense levels) and hoisted dense `SingleLabel` inner loop:
  - Packs up to 64 sources (from `UnfixedComposite` seeds or `IndexNestedLoopPlan` `lhs` rows, preserving exact `lhs` row multiplicity and outer bindings) into one `u64` bitmask per vertex / `(node, dfa_state)`.
  - Streams matches lazily level-by-level so `LIMIT k` stops early.
  - Gated to cyclic endpoint-only / existence-only `ANY` / `ANY SHORTEST WALKS` DFAs (`max_finite_hops.is_none()`), keeping short disjoint finite-hop DFAs (`:A / :B`, `:Knows{1,4}`) on single-source BFS.
  - Added a fast global-aggregation path in `HashGroupBy` (when `GROUP BY` is empty) to eliminate per-row empty-`Vec` hashing across multi-million-row closures.
- **Measured impact (schema v2 `path_bench`, `--compare` against post-#5 baseline):**
  - `ab_ms_bfs_40_closure` *(pure engine, CSR vs CSR, 6M pairs)*: **194.52 ms → 31.93 ms (6.09×)**
  - `e2e_any_shortest_join_enum_40_closure` *(6,000,280 pairs)*: **331.73 ms → 134.00 ms (2.48×; 5.31× vs pre-#5)**
  - `e2e_any_shortest_unfixed_closure_256` *(65,536 pairs)*: **3.33 ms → 1.30 ms (2.57×; 5.63× vs pre-#5)**
  - Finite-hop guards (no regression, faster from `HashGroupBy` fast path): `e2e_any_shortest_join_enum_40_starts` (**2.35 ms → 1.26 ms**, 1.86×), `e2e_any_shortest_unfixed_multistate` (**23.93 ms → 15.38 ms**, 1.56×).

### Optimization #9 — Pinned-Leaf Batching for `PathNeighborIter`, `StartNodeIter` & `AllNodesIter` (**1.74×–2.79× on cold B+Tree**)
- **Files:** `src/query/executor/binding_id_iter/paths/index_provider.rs`, `src/query/executor/binding_id_iter/paths/restricted_bfs.rs`, `benches/path_bench.rs`.
- Upgraded `PathNeighborIter`, `StartNodeIter`, and `AllNodesIter` B+Tree backends to drain one pinned leaf page per `RwLock::read()` guard via `BptIter::scan_pinned_leaf` (deduplicating consecutive `start_node`s in-place inside the leaf lock for `StartNodeIter`).
- Added `PathIndexProvider::neighbors_first_batch` + `PathNeighborIter::fill_next_batch` and wired them into `RestrictedBfsEnum` and `RestrictedBfsCheck` with a reusable per-iterator `edge_buf: Vec<(u64, u64)>` (eliminating per-node `Box` allocations for all vertices fitting on one leaf page while staying lazy on multi-leaf hubs).
- **Measured impact (cold B+Tree microbenchmarks, `--filter ab_bpt_ --warmup 2 --iters 7`):**
  - `ab_bpt_start_and_all_nodes` (`StartNodeIter` + `AllNodesIter`, 400k nodes): **16.06 ms → 5.76 ms (2.79×)**
  - `ab_bpt_neighbors_hub_25k` (`PathNeighborIter` on 25,200-edge hub `H0`): **0.37 ms → 0.21 ms (1.74×)**
  - `ab_bpt_neighbors_trails_b7` (19.5k low-degree random `RestrictedBfsEnum` probes): **11.86 ms → 11.91 ms (1.00×, zero regression)**.

### #10. Targeted Structural & Heuristic Wins (Degree Hints, Dynamic Flip, 1-Hop Short-Circuit & Cold Wide-Alternation Fusion)
- **Files:** `src/query/executor/binding_id_iter/paths/index_provider.rs`, `src/query/executor/binding_id_iter/paths/any_walks.rs`, `src/query/executor/binding_id_iter/paths/all_shortest_walks.rs`, `src/query/executor/binding_id_iter/paths/shortest_k_check.rs`, `src/query/executor/binding_id_iter/paths/restricted_bfs.rs`, `src/query/optimizer/plans/path_plan.rs`, `tests/path_query_test.rs`
- **What it does:**
  1. **Degree-aware initial frontier work seeding (`PathIndexProvider::degree_hint`):** Probes $O(1)$ CSR slice length (or $\le 64$ records on the first B+Tree leaf, returning `10_000` for multi-leaf hubs) at `start` and `end` before loop 0 in `AnyWalksBfsCheck`, `AllShortestWalksCheck`, `BidirShortestKCheck`, and `RestrictedBfsCheck::run_walk_precheck`. Immediately aborts on `0`-degree endpoints and seeds `fwd_work = fwd_deg`, `bwd_work = bwd_deg` so bidirectional BFS expands the low-degree side on hop 0 instead of scanning a 25k-edge hub first.
  2. **Dynamic direction flip for `RestrictedBfsCheck` (`Trails`, `Simple`, `Acyclic`):** `PathPlan::build_check` attaches the opposite-direction DFA via `RestrictedBfsCheck::with_inv_dfa`. On each `begin()` with `start != end`, if `fwd_deg >= 32 && bwd_deg * 4 < fwd_deg`, `RestrictedBfsCheck` flips Stage 2 & Stage 3 to search from the low-degree endpoint along `dfa_inv` with `reversed ^ flipped` (preserving exact canonical forward path orientation), and skips backward hub expansion in `expand_bwd_bounded` when `bwd_deg` dwarfs `fwd_work`.
  3. **Direct 1-hop short-circuit (`PathIndexProvider::find_direct_edge`):** When both endpoints are high-degree hubs (`fwd_deg >= 64 && bwd_deg >= 64`), `AnyWalksBfsCheck` and `RestrictedBfsCheck` (`ANY` / `ANY SHORTEST`) probe `[start | end | label]` directly via $O(\log \deg)$ CSR binary search or $O(\log N)$ `from_to_label_edge` prefix lookup before expanding either hub.
  4. **Cold B+Tree wide-alternation fusion (`WideAltBptCursor`):** When a DFA state in `AnyWalksBfsEnum` has $k \ge 3$ same-direction transitions and none are cached in CSR (and average node degree is small relative to $k$ or the alternation covers $\ge \frac{1}{3}$ of graph edges), scans `from_to_label_edge` / `to_label_from_edge` lazily one pinned leaf at a time instead of opening $k$ separate `label_from_to_edge` cursors, while still recording per-label scan heat for CSR promotion on warm runs.
- **Measured Impact (vs pre-#10 baseline):**
  - `e2e_all_shortest_acyclic_hub_to_b2`: **1.95 ms → 0.02 ms (94.6× speedup)**
  - `e2e_all_shortest_check_hub_to_far`: **1.68 ms → 0.03 ms (61.6× speedup)**
  - `e2e_any_acyclic_check_hub_to_b2`: **1.07 ms → 0.02 ms (56.5× speedup)**
  - `e2e_any_shortest_check_hub_to_far`: **0.69 ms → 0.03 ms (25.9× speedup)**
  - `e2e_hub_to_hub_1hop_check`: **0.10 ms → 0.02 ms (5.7× speedup)**
  - `ab_bpt_hub_to_hub_1hop` (cold B+Tree hub-to-hub 1-hop): **0.25 ms → 0.002 ms (117.8× speedup)**
  - `ab_check_hub_skew_far`: **0.55 ms → 0.01 ms (86.2× vs pre-#10; 361.7× vs pre-Bundle-1+2)**
  - `ab_bpt_wide_alt_8labels` (cold B+Tree 8-label alternation, 20k nodes): **5.76 ms → 3.74 ms (1.54× speedup)**; warm CSR `e2e_wide_alt_8labels_enum_20k`: **1.44 ms → 1.34 ms (1.08×)**
  - `lc_cold_open_check_hub_to_far`: **0.68 ms → 0.44 ms (1.54× speedup; 0 CSR entries built)**

---

## 3. Cumulative Roadmap Summary (`#5`–`#10` Complete)

All 10 items in the RPQ optimization roadmap are now implemented, verified, and benchmarked. Highlights from the full release suite (`rpq_before.tsv` → `rpq_after_opt10_full.tsv`, 200k nodes / ~1.3M edges):

| Workload | Pre-#5..#10 (`rpq_before.tsv`) | Current (After #10) | Total Speedup |
| :--- | ---: | ---: | ---: |
| `e2e_any_acyclic_check_hub_to_b2` | 53.30 ms | **0.02 ms** | **2,850×** |
| `e2e_any_trails_check_far` | 25.40 ms | **0.05 ms** | **485.8×** |
| `e2e_any_simple_check_dead_target_b7` | 10.80 ms | **0.03 ms** | **315.3×** |
| `e2e_all_trails_check_unreachable_b7` | 10.60 ms | **0.05 ms** | **225.4×** |
| `e2e_all_shortest_check_hub_to_far` | 1.90 ms | **0.02 ms** | **104.1×** |
| `e2e_any_simple_check_unreachable_b7` | 11.00 ms | **0.12 ms** | **92.4×** |
| `e2e_all_simple_check_bounded_6` | 2.10 ms | **0.05 ms** | **45.0×** |
| `e2e_hub_to_hub_1hop_check` | 0.90 ms | **0.02 ms** | **43.9×** |
| `e2e_any_shortest_check_hub_to_far` | 0.60 ms | **0.03 ms** | **24.8×** |
| `e2e_any_shortest_check_join_1600_probes` | 74.60 ms | **8.92 ms** | **8.36×** |
| `e2e_all_acyclic_enum_bounded_6` | 4.90 ms | **0.68 ms** | **7.20×** |
| `e2e_any_shortest_enum_path_150k` | 46.80 ms | **7.00 ms** | **6.68×** |
| `e2e_any_shortest_enum_multistate_100k` | 22.70 ms | **3.87 ms** | **5.87×** |
| `e2e_any_shortest_unfixed_closure_256` | 7.30 ms | **1.36 ms** | **5.37×** |
| `e2e_any_shortest_join_enum_40_closure` | 711.80 ms | **147.68 ms** | **4.82×** |
| `e2e_any_shortest_unfixed_multistate` | 82.90 ms | **17.80 ms** | **4.66×** |
| `e2e_wide_alt_8labels_enum_20k` | 6.70 ms | **1.52 ms** | **4.40×** |
| `e2e_any_shortest_check_unreachable_50k` | 16.60 ms | **4.12 ms** | **4.03×** |
| `lc_cold_open_check_hub_to_far` | 1.60 ms | **0.46 ms** | **3.41×** |
| `lc_warm_after_cold_enum_150k` | 17.70 ms | **6.56 ms** | **2.71×** |

---

## 4. How to Resume & Verify

### Verification Commands (Windows)
```powershell
# 1. Lint & compile check (fast, sandbox-safe)
cargo clippy --all-targets -- -D warnings

# 2. Targeted Rust tests (B+Tree + exhaustive RPQ oracle matrix + optimizer)
cargo test -q --test bplus_tree_test --test path_query_test --test explain_test --test join_test --test phase2_optimizer_test

# 3. Full E2E MQL integration suite (348 tests, including 65 in integration_tests/paths/db.qm)
scripts\run-tests.cmd --no-color --failures-only
```

### Benchmark Commands (Windows)
> Note: Use `--target-dir target/bench-build` if `target\release\hupaludb.exe` is locked by another process. The 200k-node database at `target/bench_data/path_bench_200k` is automatically reused across runs.

```powershell
# Run full E2E + A/B RPQ benchmark suite
cargo bench --bench path_bench --target-dir target/bench-build

# Filter to specific workloads and inspect physical plans
cargo bench --bench path_bench --target-dir target/bench-build -- --filter e2e_ --explain

# Save & compare baselines across optimization passes
cargo bench --bench path_bench --target-dir target/bench-build -- --save target/bench_data/before.tsv
cargo bench --bench path_bench --target-dir target/bench-build -- --compare target/bench_data/before.tsv
```
