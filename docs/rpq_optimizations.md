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

---

## 3. Pending Optimization Ideas (Roadmap)

Ordered roughly by ROI and architectural scope:

### #5. In-Memory Epoch-Invalidated CSR Cache (**~5×–15×** on B+Tree-bound BFS)
- **Why:** Even at ~19.7 ns/edge (`ab_enum_endpoint_150k` = 14.79 ms), ~75–80% of the remaining time is B+Tree leaf decoding (`unique_positions` scatter loop + 6-byte big-endian `decode_u48` + leaf transitions).
- **Design:**
  - Add an atomic `write_epoch: AtomicU64` on `GraphCatalog` (bumped on edge `INSERT` / `DELETE` / rollback).
  - Add a lazy per-`(label_id, inverse)` CSR cache (`Arc<CsrGraph>`) stored on `GraphCatalog` (behind a `RwLock<FxHashMap<(LabelId, bool), (u64, Arc<CsrGraph>)>>`), bounded by an optional memory budget (e.g., `max_csr_bytes` or opt-in/auto-build when a label is scanned repeatedly or exceeds a threshold).
  - Compact layout per `(label_id, inverse)`:
    - `offsets: Vec<u32>` (length `node_id_upper_bound + 1`)
    - `neighbors: Vec<u64>` (or `Vec<u32>` when `node_id_upper_bound <= u32::MAX` — half the memory & L3 cache footprint!)
    - `edges: Option<Vec<u64>>` (only needed when `MATERIALIZE_PATH` or `TRAILS` / `ALL SHORTEST` needs `edge_id`; or stored alongside).
    - A 1M-edge label with `u32` node IDs is only ~4 MB (`neighbors`) + ~0.8 MB (`offsets`).
  - Build in a single sequential `BptIter` pinned-leaf pass over `[label_id | 0..0]..=[label_id | FF..FF]`.
  - Invalidate cleanly whenever `entry.epoch != catalog.write_epoch.load(Ordering::Acquire)`.
- **Expected impact:** Turns `ab_enum_endpoint_150k` from **14.79 ms → ~1.5–3 ms** (raw `&[u32]`/`&[u64]` slice scanning, matching MillenniumDB's `IN_MEMORY` index provider) and cuts `ab_check_1600_join_probes` from **73 ms → ~5–10 ms**.
- **Files to touch:** `src/catalog/mod.rs`, `src/storage/journal.rs` / `src/query/executor/update.rs` (epoch bump), `src/query/executor/binding_id_iter/paths/index_provider.rs`, `any_walks.rs`, `all_shortest_walks.rs`.

### #6. Bit-Parallel Multi-Source BFS (MS-BFS) for `UnfixedComposite` & Multi-Source Joins (**10×–40×**)
- **Why:** Queries like `MATCH (?a)=[ANY SHORTEST :Knows+]=>(?b)` or `MATCH (?a :ProbeSrc)=[ANY SHORTEST :Knows+]=>(?b)` currently execute `|A|` independent full BFSes, re-scanning the exact same graph edges `|A|` times.
- **Design:**
  - Pack **64 starting nodes** into one `u64` bitmask per `(node, dfa_state)`:
    - `visited[v]`: bit `i` = source `i` has visited `v`
    - `cur[u]`: bit `i` = source `i` is on current frontier at `u`
    - `next[v] |= cur[u] & !visited[v]`
  - Maintain an active frontier list of `(node, mask)` (only nodes with `cur[u] != 0`), sorted by `node_id` so every level sweeps the B+Tree (or CSR) **once for 64 sources simultaneously**.
  - Works seamlessly for endpoint-only `ANY` / `ANY SHORTEST WALKS` (`!MATERIALIZE_PATH`); for `MATERIALIZE_PATH`, can still reconstruct per-source parent pointers or fall back when `|sources| < 4`.
- **Files to touch:** `src/query/executor/binding_id_iter/paths/unfixed.rs`, new `ms_bfs.rs`, `src/query/optimizer/plans/path_plan.rs`.

### #7. Backward Co-Reachability Pruning for `TRAILS` / `SIMPLE` / `ACYCLIC` `Check` (**100×–10,000×** on dead-end/cyclic graphs)
- **Why:** `RestrictedBfsCheck` (`TRAILS`, `SIMPLE`, `ACYCLIC`) in `src/query/executor/binding_id_iter/paths/restricted_bfs.rs` can blow up exponentially exploring dead-end subgraphs or disconnected components that can never reach `end_id`.
- **Design:**
  - Before starting the restricted path search when both `start_id` and `end_id` are bound:
    1. Run one cheap backward walk BFS from `(end_id, accepting_states)` into a `ProductVisitedSet` (`can_reach_end`) in $O(|V| + |E|)$ using `SortedLabelCursor::scan_all_sorted::<true>`.
    2. If `!can_reach_end.contains((start_id, start_state))`, return `Ok(false)` immediately without exploring a single restricted path!
    3. Optionally also record exact walk-distance-to-end `bwd_dist[(v, s)]`: during restricted search, immediately prune any neighbor `(v, t.to)` not in `can_reach_end`, and for `SHORTEST` modes prune any state where `cur_len + 1 + bwd_dist[(v, t.to)] > best_found_len` (admissible A* lower bound!).
- **Correctness note:** Every valid trail / simple path / acyclic path is also a valid walk, so `can_reach_end` is a 100% sound over-approximation (never prunes a valid solution).
- **Files to touch:** `src/query/executor/binding_id_iter/paths/restricted_bfs.rs`.

### #8. Avoid Unnecessary `Value::Path` Materialization in `COUNT(?p)` / Non-Content Path Consumers (**~2.5×** on `e2e_any_shortest_enum_path_150k`)
- **Why (discovered in #4 benchmarks!):**
  - `ab_enum_with_path_150k` (pure RPQ engine building `ChainNode` arena for 150k paths) takes **17.26 ms**.
  - `e2e_any_shortest_enum_path_150k` (`MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(?t) RETURN COUNT(?p)`) takes **45.81 ms** — **~28 ms** is spent inside `BGPIter` eagerly materializing 150,007 full `Value::Path(GraphPath { steps: Vec<PathStep> })` heap allocations solely so `HashGroupBy` can check `val != Value::Null` and increment an integer counter!
- **Design:**
  - Track in the planner/executor which path variables actually require full `GraphPath` materialization (referenced in `RETURN ?p`, `STR(?p)`, path functions, `GROUP BY ?p`, `ORDER BY ?p`, `DISTINCT`, or equality comparisons) vs existence/nullness-only consumers (`COUNT(?p)` without `DISTINCT`, `IS NOT NULL`, unused path var).
  - For existence-only path variables:
    - Skip building `ChainNode` arena (`MATERIALIZE_PATH = false`) when `PathRestrictor::Walks` + `ANY`/`ANY SHORTEST` (every emitted row has a non-null path), OR
    - Skip `PathStore::materialize()` in `BGPIter` and bind a lightweight sentinel / non-null marker when only nullness is checked!
- **Expected impact:** Drops `e2e_any_shortest_enum_path_150k` from **45.81 ms → ~18 ms** (~2.5× speedup).
- **Files to touch:** `src/query/optimizer/plans/bgp_plan.rs`, `src/query/executor/binding_id_iter/bgp_iter.rs`, `src/query/optimizer/logical_to_physical.rs`.

### #9. Pinned-Leaf Batching for `PathNeighborIter` & `ShortestK` / `RestrictedBfs` / `Unfixed`
- **Why:** Optimization #4 accelerated `SortedLabelCursor` (`AnyWalks*` and `AllShortest*`), while `PathNeighborIter` (used by `RestrictedBfs`, `ShortestK`, `ShortestKGroups`, `Unfixed`, and `StartNodeIter`) still calls `BptIter::next()` (`RwLock::read` per edge).
- **Design:**
  - Add `PathNeighborIter::for_each_edge(...)` / `for_each_distinct_node(...)` backed by `BptIter::scan_pinned_leaf`, or give `PathNeighborIter` a small inline leaf buffer refilled via `scan_pinned_leaf`.
  - Also add `SortedLabelCursor::scan_all_sorted` to `ShortestKWalksCheck` / `ShortestKGroupsWalksCheck` (which are already level-oriented / BFS-based!).
- **Files to touch:** `src/query/executor/binding_id_iter/paths/index_provider.rs`, `shortest_k_walks.rs`, `restricted_bfs.rs`, `unfixed.rs`.

### #10. Targeted Structural & Heuristic Wins
- **Wide alternations (`(:A | :B | :C | :D | ...)+`):** When a DFA state has $k \ge 3$ outgoing transitions with the same direction (`inverse`), scan `from_to_label_edge` (keyed by `[Node | ...]`) or `to_from_label_edge` **once** per node and dispatch on `label_id` via a small sorted array / lookup table instead of $k$ separate `label_from_to_edge` B+Tree scans.
- **Direct 1-hop short-circuit in `Check`:** Before expanding a high-degree hub `u` in `Check` mode, do a single $O(\log N)$ point-range probe `[u | end_id | label]` in `from_to_label_edge` to catch 1-hop matches instantly without scanning `u`'s adjacency list.
- **Degree-aware start direction for unidirectional `Check` (`ShortestK`, `Trails`, `Simple`, `Acyclic`):** Currently `PathPlan::prefer_forward_direction()` compares global `catalog.edges_with_label_count(label_id)` of `dfa` vs `dfa_inv`. When both endpoints are bound, probing actual incident edge count (or first-leaf fanout) of `start` vs `end` avoids expanding out of a 25k-edge hub when the opposite endpoint has degree 1.
- **Bidirectional `ShortestK` / `ShortestKGroups`:** Extending #2's bidirectional DAG idea (or Yen/Eppstein on a bidirectional search window) for `SHORTEST k` / `SHORTEST k GROUPS` `Check`.

---

## 4. How to Resume & Verify

### Verification Commands (Windows)
```powershell
# 1. Lint & compile check (fast, sandbox-safe)
cargo clippy --all-targets -- -D warnings

# 2. Targeted Rust tests (B+Tree + exhaustive RPQ oracle matrix + optimizer)
cargo test -q --test bplus_tree_test --test path_query_test --test explain_test --test join_test --test phase2_optimizer_test

# 3. Full E2E MQL integration suite (319 tests, including 49 in integration_tests/paths/db.qm)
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
