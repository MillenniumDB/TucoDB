# Path Subsystem Audit Findings: Correctness, Severity & Realism

_Review date: 2026-12-14 · Baseline commit: `d4be31d`_

This document records the findings from an end-to-end correctness audit of TucoDB's Regular Path Query (RPQ) and path subsystem—covering RPQ parsing, variable typing/validation, Thompson NFA & minimized DFA compilation, arena bit-packing, traversal iterators, logical rewrites, optimizer/executor scoping (`OPTIONAL`, `EXISTS`, `UNION`, `LET`, `HashJoin`), and `Value::Path` serialization/formatting.

Confidence levels follow [`docs/dev/review_findings.md`](review_findings.md):

- **Reproduced:** confirmed by running the engine and failing a regression test in [`tests/known_bugs_paths_test.rs`](../../tests/known_bugs_paths_test.rs).
- **Read:** confirmed directly by reading the implementation and its callers.

---

## Regression Tests

All 10 tests in [`tests/known_bugs_paths_test.rs`](../../tests/known_bugs_paths_test.rs) assert the **expected correct behavior** and fail on `d4be31d` to prove reproduction. No existing `src/` or test files were modified.

| Kind | Location | How to run | Status on `d4be31d` |
| :--- | :--- | :--- | :--- |
| Rust integration suite | `tests/known_bugs_paths_test.rs` | `cargo test -q --test known_bugs_paths_test` | 0 passed, 10 failed (all 10 bugs reproduce) |

---

## 1. Priority & Triage Matrix (Severity × Realism)

Ordered by practical priority for real-world users and embedded deployments:

| Priority | ID | Issue | Severity | Realism | Failure Mode | Regression Test(s) |
| :---: | :---: | :--- | :--- | :--- | :--- | :--- |
| 1 | **P5** | Sibling `OPTIONAL` / `WHERE EXISTS` after `OPTIONAL` loses correlation on shared path endpoints | **High** | **High** | **Silent wrong answers** (fabricated cross-products, overwritten `?y`, wiped `?y` on miss, false-positive `EXISTS`) | `p5a_*`, `p5b_*`, `p5c_*` |
| 2 | **P3** | `UNION` / `UNION ALL` sharing a variable name `?x` between `VarType::Path` and `VarType::Node` | **High** | **Medium** | **Silent data corruption** (`Value::Null` / stale path) in path-first order; asymmetric parse failure in node-first order | `p3_*` |
| 3 | **P4** | Edge variable reused as a path endpoint aliases raw `NodeId` | **Medium–High** | **Low–Medium** | **Silent type confusion** & fabricated paths starting from an unrelated node | `p4a_*`, `p4b_*`, `p4c_*` |
| 4 | **P6** | `Value::Path` nested inside `Value::List` / `Value::Dict` degrades to raw internal `TAG_STRING` | **Medium** | **Low** | **Silent type mutation** & internal ID leak (`(_n0)-[:Label(1)]->(_n1)`), bypassing `Value::to_record`'s property restriction | `p6_*` |
| 5 | **P1** | `ChainNode` 16-bit `dfa_state` overflow / truncation (`> 65,535` minimal DFA states) | **High** *(when hit)* | **Very Low** | Debug panic (`debug_assert!`); release silent state truncation / `.expect()` panic in `AnyWalksBfsCheck` (DoS / untrusted-query hazard) | `p1_*` |
| 6 | **P2** | Unbounded recursion in `RpqDfa::max_finite_hops` (+ quadratic Moore minimization on uniform chains) | **High** *(when hit)* | **Very Low** | Hard process abort (`STATUS_STACK_OVERFLOW` / `SIGSEGV`) on valid deep acyclic RPQs (DoS / untrusted-query hazard) | `p2_*` |
| 7 | **P7** | `NodeVisitedSet::try_promote` & `ProductVisitedSet::try_promote` stall on out-of-bounds IDs | **Low** | **Very Low** | `O(n^2)` performance stall only; never produces wrong answers or crashes | *(internal `pub(crate)`)* |

---

## 2. Detailed Findings

### P1. `ChainNode` 16-bit `dfa_state` overflow / truncation

- **Locations:**
  - `src/query/executor/binding_id_iter/paths/path_store.rs:36-65` (`ChainNode::new`, `ChainNode::root`)
  - `src/query/executor/binding_id_iter/paths/automaton.rs:225-440` (`RpqDfa::compile_with`)
  - `src/query/executor/binding_id_iter/paths/any_walks.rs:1168-1173`, `:1237-1242` (`AnyWalksBfsCheck`)
- **Severity:** **High** *(when triggered)* · **Realism:** **Very Low** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - `ChainNode` packs `node_id` (48 bits) and `dfa_state` (16 bits) into a single `u64` (`node_and_state`), guarded only by `debug_assert!(dfa_state <= u16::MAX as u32)`.
  - Meanwhile, the parser allows quantifier bounds up to `u16::MAX` (65,535) and `RpqDfa::compile_with` represents `dfa_state` as `u32` with no state-count cap.
  - A compact regex such as `:C / ((:A | :B)* / :A / (:A | :B){15})` compiles in milliseconds to a minimal DFA with `2^16 + 1 = 65,537` states. In debug builds, `ChainNode::new` panics on the assertion; in release builds, `(dfa_state as u64) << 48` silently truncates `dfa_state` (dropping upper bits and breaking `d.dfa_state() == state` lookups or panicking in `AnyWalksBfsCheck::run_bidirectional_with_path` on `.expect("fwd_visited/bwd_visited state must exist in arena")`).
- **Observed Failure (`p1_large_dfa_exceeding_u16_states_does_not_panic_or_truncate`):**
  ```text
  thread 'p1_large_dfa_exceeding_u16_states_does_not_panic_or_truncate' panicked at
  src\query\executor\binding_id_iter\paths\path_store.rs:58:9:
  assertion failed: dfa_state <= u16::MAX as u32
  ```
- **Severity & Realism Assessment:**
  - **Realism is very low** in everyday hand-written graph queries: typical RPQs (`:Knows+`, `(:A | :B){1,5}`, `:Follows* / :Likes`) have 1–20 minimal DFA states, nowhere near 65,536.
  - **Severity is high when hit**, because a short 45-character query string can trigger either a panic (debug) or silent DFA state corruption / panic (release), making it a real hazard if untrusted/user-supplied MQL queries are executed in an embedded host process.
- **Suggested Fix:** Enforce an explicit compile-time DFA state ceiling (`MAX_DFA_STATES <= u16::MAX as usize + 1`, returning a clean `QueryExecution` / parse error if exceeded) or widen `ChainNode`'s state storage / overflow handling. Enforcing an explicit DFA state cap also bounds subset-construction memory/CPU against regex blowup (`(:A|:B)*/:A/(:A|:B){k}`).
- **Regression Test:** `p1_large_dfa_exceeding_u16_states_does_not_panic_or_truncate`

---

### P2. Unbounded recursion in `RpqDfa::max_finite_hops` causes stack overflow

- **Location:** `src/query/executor/binding_id_iter/paths/automaton.rs:498-527` (`RpqDfa::max_finite_hops`)
- **Related note:** `src/query/executor/binding_id_iter/paths/automaton.rs:348-373` (Moore minimization loop is `O(states^2)` on long uniform chains such as `:E{10000}`)
- **Severity:** **High** *(when triggered)* · **Realism:** **Very Low** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - `RpqDfa::max_finite_hops` calls a recursive inner helper `dfs(t.to as usize, ...)` once per hop along the longest acyclic path in the minimized DFA.
  - A valid acyclic RPQ with ~15,000 sequential `:A` / `:B` steps passes parsing (`MAX_PARSE_DEPTH` only guards parenthesized nesting, not flat `Seq` length), Thompson NFA construction, subset construction, co-reachability pruning, and Moore minimization (all iterative), and then overflows the OS thread stack inside `max_finite_hops`.
- **Observed Failure (`p2_deep_acyclic_rpq_max_finite_hops_does_not_stack_overflow`):**
  ```text
  valid acyclic RPQ crashed or failed with status ExitStatus(ExitStatus(3221225725)):
  thread 'main' has overflowed its stack
  ```
  (`3221225725` = `0xC00000FD` `STATUS_STACK_OVERFLOW` on Windows.)
- **Severity & Realism Assessment:**
  - **Realism is very low** for interactive queries—humans rarely write 15,000-hop flat sequences (`:A / :B / ...`) or `:E{15000}`. The most plausible non-malicious source would be a machine-generated query (though Moore minimization would already become slow before stack overflow on uniform chains like `:E{15000}`).
  - **Severity is high when hit** because a stack overflow cannot be caught with `catch_unwind` or `Result` in Rust: it **aborts the entire host process** (CLI, Python, or Node runtime).
- **Suggested Fix:** Replace recursive `dfs` in `max_finite_hops` with an iterative topological sort (Kahn's algorithm) or explicit stack three-color DFS, and pair with an explicit `MAX_DFA_STATES` cap in `RpqDfa::compile_with` (see P1).
- **Regression Test:** `p2_deep_acyclic_rpq_max_finite_hops_does_not_stack_overflow`

---

### P3. `UNION` / `UNION ALL` sharing `?x` between `VarType::Path` and `VarType::Node`

- **Locations:**
  - `src/query/parser/mod.rs:210-310` (`Parser::parse_union_or_query`), `:4125-4135` (`validate_path_vars`)
  - `src/query/var.rs:95-112` (`VarManager::get_or_create_var`)
  - `src/query/executor/binding_iter/bgp_iter.rs:133-137` (`BGPIter::next`)
- **Severity:** **High** · **Realism:** **Medium** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - Every `UNION` / `UNION ALL` branch is parsed with the same `VarManager`, so identically named variables across branches share a single `Var` ID and `VarType`.
  - When Branch 1 binds `?x` as `VarType::Path` and Branch 2 binds `?x` as `VarType::Node`, `VarManager::get_or_create_var("x", VarType::Node)` keeps `v.var_type = VarType::Path` while allocating a 6-byte `binding_id_pos`.
  - `validate_path_vars` validates each `UNION` branch independently, so it misses the cross-branch type clash.
  - At runtime in Branch 2, `NodeLabelPlan` writes a 6-byte `NodeId` into `ctx.binding_id`, and `BGPIter::next` switches on `var.var_type` (`VarType::Path`), reading the top 4 big-endian bytes of that `NodeId` as a `path_id` (`0` for small node IDs = `NO_PATH_ID`), silently returning `Value::Null` (or an unrelated active path from `path_store`) instead of `Value::Node`.
  - Reversing the branch order (`Node` in Branch 1, `Path` in Branch 2) rejects the query with `"Variable ?x cannot be used as both a path variable and a non-path variable"`—meaning `UNION` isn't even symmetric under branch reordering.
- **Observed Failure (`p3_union_reusing_path_var_name_as_node_preserves_types`):**
  ```text
  expected 1 Path and 2 Nodes in path-first UNION ALL, got
  [Some(Path(GraphPath { start: NodeId(g0:0), steps: [...] })), Some(Null), Some(Null)]
  ```
- **Severity & Realism Assessment:**
  - **Realism is medium.** Returning a single named column `?res` or `?x` from two `UNION` branches (`RETURN ?x UNION ALL ... RETURN ?x`) is idiomatic in MQL because column headers of `UNION` branches must match or users naturally write `RETURN ?x` on both sides (though users combining heterogeneous results often alias `RETURN ?p AS ?x UNION ... RETURN ?n AS ?x`, which avoids the bug when `?p` and `?n` are distinct underlying vars). Anyone binding `?x` directly as a path in one branch and a node in another hits this immediately.
  - **Severity is high** because path-first order **silently corrupts query results** (`Null` or wrong `Path` values with no error).
- **Suggested Fix:** Either scope `VarManager` (or branch variable namespaces) per `UNION` branch so branches cannot collide on `VarType` / `binding_id_pos`, or explicitly reject cross-branch type clashes while keeping column aliasing working cleanly.
- **Regression Test:** `p3_union_reusing_path_var_name_as_node_preserves_types`

---

### P4. Edge variable reused as a path endpoint aliases `NodeId`

- **Locations:**
  - `src/query/parser/mod.rs:2201-2205` (`Parser::parse_node`), `:2710` (`parse_edge_inside`), `:4125-4220` (`validate_path_vars`)
  - `src/query/var.rs:95-112` (`VarManager::get_or_create_var`)
  - `src/query/executor/binding_iter/bgp_iter.rs:72-95` (`BGPIter::begin`)
  - `src/query/executor/binding_id_iter/paths/{any_walks,all_shortest_walks,shortest_k_walks,restricted_bfs}.rs` (`resolve_endpoint`)
- **Severity:** **Medium–High** · **Realism:** **Low–Medium** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - `validate_path_vars` prevents `Path` vs non-`Path` collisions, but nothing checks `Edge` vs `Node` (or `Label` vs `Node`) variable collisions.
  - Because `VarType::Node` and `VarType::Edge` are both 6 bytes, `VarManager::get_or_create_var("e", VarType::Node)` keeps `Edge` and reuses its 6-byte `binding_id_pos`.
  - When `?e` is bound to `EdgeId(0)` and then consumed as the start/end of a path pattern `(?e)=[...]=>(?t)`—whether in the same BGP (`p4a`), across `LET ?x = ?e MATCH (?x)=...` (`p4b`), or inside `OPTIONAL { (?e)=... }` (`p4c`)—`BGPIter::begin` / `EdgePlan` copies the 6-byte `EdgeId(0)` into `BindingId`, and the path operator reads those 6 bytes as `NodeId(0)` and traverses paths starting from node `_n0` (`A`)!
  - (The same mechanism applies if a `Label` variable `?l` is passed to `(?l)=[...]=>(?t)`: `VarManager` widens `binding_id_pos` to 6 bytes, `EdgePlan` writes 4 bytes of `LabelId`, and `PathPlan` reads 6 bytes as a `NodeId`.)
- **Observed Failures (`p4a`, `p4b`, `p4c`):**
  - `p4a`: Returned `[Edge(EdgeId(g0:0)), Node(NodeId(g0:1)), Path(NodeId(g0:0)->NodeId(g0:1))]`.
  - `p4b`: Returned `[Edge(EdgeId(g0:0)), Node(NodeId(g0:1)), Path(NodeId(g0:0)->NodeId(g0:1))]`.
  - `p4c`: Returned `?t = Some(Node(NodeId(g0:1)))` instead of `Null`.
- **Severity & Realism Assessment:**
  - **Realism is low–medium.** Users rarely intentionally pass an edge variable into a node slot, *except* via variable-name typos in multi-pattern / `OPTIONAL` queries (e.g., accidentally writing `(?e)=[...]=>(?t)` instead of `(?b)=[...]=>(?t)` after `(A)-[?e]->(?b)`). With dynamic bindings like `LET ?x = ...`, type confusion can also occur silently without any parser check.
  - **Severity is medium–high** because when a typo happens, instead of failing with a type error or matching zero nodes, the engine **silently fabricates valid-looking paths** from whichever node happens to share the edge's integer ID (`0` with `0`, `1` with `1`, etc.).
- **Suggested Fix:** Reject static `Node`/`Edge`/`Label`/`Key` variable reuse across incompatible pattern positions at parse time (with a clear type error), and in `BGPIter::begin` / `PathPlan` verify that runtime values in `input_vars` are `Value::Node(_)` (treating non-`Node` dynamic values like `Value::Edge` as non-matching via `empty_due_to_null = true` instead of writing `EdgeId` bytes into a `Node` slot).
- **Regression Tests:** `p4a_same_bgp_edge_var_as_path_endpoint_does_not_alias_node_id`, `p4b_let_bound_edge_var_as_path_endpoint_does_not_alias_node_id`, `p4c_optional_edge_var_as_path_endpoint_does_not_alias_node_id`

---

### P5. Sibling `OPTIONAL` / `WHERE EXISTS` after `OPTIONAL` loses correlation on shared path endpoints

- **Locations:**
  - `src/query/optimizer/mod.rs:480-501` (`Optimizer::optimize_scoped_subplan`), `:994-1012` (`Op::Optional`)
  - `src/query/executor/binding_iter/left_outer_join.rs:51-88` (`IndexLeftOuterJoin::next`)
  - `src/query/executor/binding_iter/bgp_iter.rs:147-152` (`BGPIter::assign_nulls`)
- **Severity:** **High** · **Realism:** **High** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - In a chain of sibling `OPTIONAL` blocks—or `OPTIONAL` followed by `WHERE EXISTS`—sharing a variable `?y` introduced in the first `OPTIONAL`:
    ```mql
    MATCH (?x :Person)
    OPTIONAL { (?x)=[ANY SHORTEST ?p :Knows+]=>(?y) }
    OPTIONAL { (?y)=[ANY SHORTEST ?q :Follows+]=>(?z) }
    ```
    `Op::Optional` optimizes the first `OPTIONAL`'s RHS via `optimize_scoped_subplan`, which **restores `safe_assigned_vars` back to `{?x}`**.
  - Consequently, the second `OPTIONAL` (or `WHERE EXISTS { (?y)=... }`) does **not** see `?y` in `safe_assigned_vars` or `input_vars`:
    1. **Overwrites & fabricated joins (`p5a`):** `PathPlan` plans `(?y)=[:Follows+]=>(?z)` as an **unfixed** `UnfixedComposite` over all nodes in the graph instead of checking from `?y`. `IndexLeftOuterJoin` never checks compatibility on shared optional variables (`?y`), so it **overwrites** `?y`—even turning `Null` into `P5`, or overwriting `P2 -> P4` with `?y = P5` (producing a row where `?p` ends at `P4`, `?y` says `P5`, and `?q` starts at `P5`).
    2. **Wipes prior optional bindings on miss (`p5b`):** When the second `OPTIONAL` produces 0 rows (e.g. `:Follows` has no matches), `IndexLeftOuterJoin::next` calls `self.right.assign_nulls(ctx)` before returning. `BGPIter::assign_nulls` sets every variable in its BGP (`?y`, `?z`, `?q`) to `Value::Null`, **erasing `?y = "P4"`** bound by the first `OPTIONAL`.
    3. **Uncorrelated `WHERE EXISTS` (`p5c`):** `WHERE EXISTS { (?y)=[:Follows+]=>(?z) }` does not correlate on `?y`, evaluates to `true` whenever *any* `:Follows+` path exists anywhere in the graph, and lets all 5 `Person` rows pass.
- **Observed Failures (`p5a`, `p5b`, `p5c`):**
  - `p5a`: Row for `P2` returned `?y = String("P5")` instead of `String("P4")`.
  - `p5b`: Row for `P2` returned `?y = Null` instead of `String("P4")`.
  - `p5c`: Query returned all 5 rows (`P1..P6`) instead of 0 rows.
- **Severity & Realism Assessment:**
  - **Realism is high.** Chaining two `OPTIONAL` clauses (e.g., "optionally find path to `?y`, then optionally find `?y`'s next hop or attribute `?y.email`") or filtering after an `OPTIONAL` with `WHERE EXISTS { (?y) ... }` is a completely standard multi-hop graph query pattern. Notably, this planner/join bug affects sibling `OPTIONAL`s in general, and with path queries its failure is especially striking because `?p` still visibly terminates at `P4` while `?y` silently becomes `P5` or `Null`.
  - **Severity is high** because it produces **silent wrong answers** (wrong bindings, lost non-null bindings, and bogus join rows) on completely normal queries with no warning or error.
- **Suggested Fix:** Track optional/nullable variables bound by left-hand `OPTIONAL` clauses across sibling `OPTIONAL` / `Where` / `SemiJoin` scopes, enforce equi-join compatibility on shared previously-bound variables (preserving `Null` semantics when the left optional binding is `Null`, i.e., a `Null` left `?y` must not join a non-null right `?y` unless compatible under MQL optional semantics, and must never trigger `right.assign_nulls` to overwrite variables already bound on `left`), and pass `left_only` / preserve pre-bound slots in `IndexLeftOuterJoin` instead of calling `right.assign_nulls` over shared variables.
- **Regression Tests:** `p5a_sibling_optional_sharing_path_endpoint_preserves_join_and_bindings`, `p5b_sibling_optional_miss_does_not_wipe_prior_optional_path_endpoint`, `p5c_exists_after_optional_correlates_on_optional_path_endpoint`

---

### P6. `Value::Path` nested inside `Value::List` / `Value::Dict` degrades to raw internal `TAG_STRING`

- **Locations:**
  - `src/catalog/value.rs:602-606` (`Value::to_record`)
  - `src/catalog/value.rs:886-891` (`encode_nested_value`)
- **Severity:** **Medium** · **Realism:** **Low** · **Confidence:** **Reproduced**
- **Defect & Mechanism:**
  - `Value::to_record` explicitly rejects storing `Value::Path` as a property (`"Path values cannot be stored as graph properties"`).
  - However, `encode_nested_value` (used when persisting `Value::List` or `Value::Dict` properties to the external store) handles `Value::Path(p)` by encoding `p.to_string()` with `TAG_STRING`.
  - On readback, the list/dict element comes back as `Value::String("(_n0)-[:Label(1)]->(_n1)")`—both mutating its runtime type and exposing raw internal `NodeId`/`LabelId` numbers rather than catalog names.
- **Observed Failure (`p6_nested_path_value_in_list_property_is_rejected_or_preserved`):**
  ```text
  left: Some(List([String("(_n0)-[:Label(1)]->(_n1)")]))
  right: Some(List([Path(GraphPath { start: NodeId(g0:0), steps: [...] })]))
  ```
- **Severity & Realism Assessment:**
  - **Realism is low.** MQL syntax itself has no list/dict literal expressions for path values, so this requires passing a `Value::List` or `Value::Dict` containing a `Value::Path` via `$params` (`execute_with_params`) or the Rust embedded `Catalog`/`Database` API.
  - **Severity is medium** because when someone uses parameterized updates or the Rust API to store an edge/path summary, it succeeds silently while corrupting the value's type and persisting meaningless internal IDs (`_n0`, `Label(1)`).
- **Suggested Fix:** Make nested encoding consistent with `Value::to_record`: make `encode_list_bytes` / `encode_dict_bytes` / `encode_nested_value` return `Result` and reject `Value::Path` (and `Value::TensorF32`/`TensorF64`? — worth checking) consistently, or add a dedicated `TAG_PATH` binary encoding.
- **Regression Test:** `p6_nested_path_value_in_list_property_is_rejected_or_preserved`

---

### P7. `NodeVisitedSet::try_promote` & `ProductVisitedSet::try_promote` stall on out-of-bounds IDs *(Internal)*

- **Locations:**
  - `src/query/executor/binding_id_iter/paths/visited_set.rs:177-200` (`NodeVisitedSet::try_promote`)
  - `src/query/executor/binding_id_iter/paths/visited_set.rs:309-332` (`ProductVisitedSet::try_promote`)
- **Severity:** **Low** · **Realism:** **Very Low** · **Confidence:** **Read**
- **Defect & Mechanism:**
  - Both `try_promote` helpers check:
    ```rust
    if set.iter().any(|&id| id >= self.upper_bound) {
        return;
    }
    ```
    When an out-of-range ID exists in `Small` at `len() >= PROMOTE_THRESHOLD` (256), `try_promote` returns **without** transitioning `Small` → `LargeHash`.
  - Consequently, `set.len() >= PROMOTE_THRESHOLD` stays true on every subsequent `insert()`, repeatedly entering `#[cold] fn try_promote` and scanning the entire hash set on every insertion (`O(n^2)`).
- **Severity & Realism Assessment:**
  - **Realism is very low**: `upper_bound` comes from `catalog.node_id_upper_bound()`, which during normal read-committed queries strictly bounds every valid `NodeId` (a newly created node during an open `WriteTransaction` could only exceed a stale cached `upper_bound` if an iterator was constructed and cached across mutations, which `PathPlan::get_iter` never does).
  - **Severity is low**: it is a pure performance cliff (no wrong answers, no panics, no aborts).
- **Suggested Fix:** Call `self.switch_small_to_large()` (moving `Small`'s `FxHashSet` into `LargeHash`) before returning when an out-of-range ID/state is found.

---

## 3. Assumptions in the Regression Tests

Where two reasonable fixes exist, [`tests/known_bugs_paths_test.rs`](../../tests/known_bugs_paths_test.rs) allows either clean behavior:

1. **`p1_large_dfa_exceeding_u16_states_does_not_panic_or_truncate`**: Passes if `db.query(...)` returns a clean `Err(...)` (enforcing a DFA state-count limit) **or** returns `Ok(qr)` with the exact 17-hop `Value::Path` (if `dfa_state` is widened past 16 bits). Only panicking or returning wrong paths fails.
2. **`p4a`, `p4b`, `p4c`**: Pass either if the engine rejects reusing an `Edge` variable as a path endpoint with `Err(...)`, or if runtime type checking treats the `Edge` value as non-matching (`0` rows / `Null` optional binding). Only fabricating node traversals from `EdgeId` fails.
3. **`p6_nested_path_value_in_list_property_is_rejected_or_preserved`**: Passes either if `SET` rejects nested `Value::Path` (consistent with direct `SET ?a.direct = $p`) or preserves it losslessly as `Value::Path` on round-trip.

---

## 4. Components Audited & Verified Sound

No correctness defects were found in the core traversal algorithms or expression/operator integrations:

- **Walk & Shortest-Walk Algorithms**: `SingleLabelAnyWalksEnum`, `AnyWalksBfsEnum`, bidirectional `AnyWalksBfsCheck`, `AllShortestWalksEnum`, bidirectional DAG `AllShortestWalksCheck`, and `LevelDagCore`-backed `ShortestKWalksEnum`/`Check` & `ShortestKGroupsWalksEnum`/`Check` (verified handling of cycles, parallel edges, 0-hop nullable start/end existence checks, and reverse traversal).
- **Restricted Semantics**: `RestrictedBfsEnum` and `RestrictedBfsCheck` for `TRAILS`, `SIMPLE` (including closing cycles at `start == end` without extending past `start`), and `ACYCLIC`, across `ANY`, `ANY SHORTEST`, `ALL`, `ALL SHORTEST`, `SHORTEST k`, and `SHORTEST k GROUPS`.
- **Execution Plumbing & Cursors**: `UnfixedComposite` (all-nodes vs start-transition seeding), `SortedLabelCursor` + `PinnedLeafScanner` (monotonic leapfrog across B+Tree leaves with split-leaf parallel-edge deduplication), `EmptyPathIter`, `PathArena::materialize`, `PathExpr::invert`, and `GraphPath::reverse`.
- **Relational Operators & Formatting**: `try_split_into_hash_join`, `HashJoin`, `SemiAntiJoin`, `DistinctHash`, `OrderBy`, `TopK`, `HashGroupBy`, `value_to_str` (`STR`), CLI `format_result_value` / `format_nested_value`, and Python/Node `Value::Path` bindings.
