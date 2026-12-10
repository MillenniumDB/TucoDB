# Leapfrog Triejoin in `rust-db`: Architecture & Correctness Proof

This document explains how Worst-Case Optimal Join (**Leapfrog Triejoin**, Veldhuizen 2014) is implemented in `rust-db`, proves why the implementation is sound and complete (including under multigraph parallel edges and correlated outer scopes), and compares its design choices directly against **MillenniumDB**'s Leapfrog implementation.

**Source files to read alongside this doc:**
- Storage seeking iterator: [`src/storage/bplus_tree/iter.rs`](../src/storage/bplus_tree/iter.rs) (`BptIter::peek`, `BptIter::seek`)
- Trie adapter & join executor: [`src/query/executor/binding_id_iter/leapfrog.rs`](../src/query/executor/binding_id_iter/leapfrog.rs) (`TrieIter`, `BptTrieIter<N>`, `LeapfrogJoin`)
- Planner & index-permutation selector: [`src/query/optimizer/join_order/leapfrog_optimizer.rs`](../src/query/optimizer/join_order/leapfrog_optimizer.rs) (`LeapfrogOptimizer::try_build`, `try_layout`)
- Optimizer hook: [`src/query/optimizer/mod.rs`](../src/query/optimizer/mod.rs) (`Op::BasicGraphPattern` arm)

---

## 1. High-Level Mapping vs. MillenniumDB

If you have implemented Leapfrog in MillenniumDB, almost every concept maps 1-to-1, with three intentional structural differences chosen for simplicity and correctness in `rust-db`:

| Aspect | MillenniumDB | `rust-db` |
| :--- | :--- | :--- |
| **Trie cursor state** | `LeapfrogBptIter` maintains a stack of leaf/directory frames (`down()` / `up()`), reusing the parent leaf when descending | `BptTrieIter<N>` keeps one reusable `Option<BptIter<N>>` per free column (`iters[0..depth]`) plus a shared `prefix_bytes: [u8; N]` buffer, reusing pinned leaves across ascending `open_level()` calls via `BptIter::reposition()` |
| **Variable phases** | Explicit split into **fixed/assigned** → **intersection vars** → **enumeration vars** (last phase runs a nested enumeration loop) | Unified DFS over `levels[0..num_levels]`: join vars come first (`m >= 2` participants), enumeration vars come last (`m == 1` participant, which short-circuits `leapfrog_search` in $O(1)$) |
| **Seek primitive** | `BptIter::seek` / leaf binary search + optional galloping / parent-stack ascent | `BptIter::seek(&Record<N>)`: zero-I/O same-leaf **galloping search** from `current_pos` ($O(\log d)$) → 1-hop adjacent sibling leaf fast path → $O(\log_B N)$ root descent (`BPlusTreeDir::search_leaf`) on multi-leaf skips |
| **Edge permutations** | Up to 6–16 quad permutations | 5 sorted 22-byte edge B+Trees (`label_from_to_edge`, `label_to_from_edge`, `from_to_label_edge`, `to_label_from_edge`, `edge_from_to_label`) + 2 node-label trees + 4 property trees |
| **Fallback policy** | Cost-based choice + mixed plans | Prefer Leapfrog whenever `LeapfrogOptimizer::try_build` finds a valid variable order covering every relation in the BGP; fall back cleanly to `GreedyOptimizer` (`IndexNestedLoopJoin`) otherwise |

---

## 2. Layer 1 — Storage Primitive: `BptIter::peek()` and `BptIter::seek()`

In [`src/storage/bplus_tree/iter.rs`](../src/storage/bplus_tree/iter.rs), every `BPlusTree<N>` stores sorted fixed-width `Record<N>` keys (big-endian unsigned byte arrays) with leaf-level prefix compression (`redundant_bytes`).

A `BptIter<N>` represents a bounded forward cursor over `[current, max]` storing:
- `root_page_id: PageId`
- `current_leaf: Option<BPlusTreeLeaf<N>>` (holds a pinned `PageGuard`, preserved across `exhausted` boundaries for `reposition()`)
- `current_pos: usize` (slot index within `current_leaf`)
- `current_record: Record<N>` (cached prefix bytes + reconstructed record)
- `max: Record<N>` (inclusive upper bound for this trie level)
- `exhausted: bool` (marks the current `[min, max]` slice finished without dropping the pinned leaf)

### How `peek()` works
1. If `exhausted` is `true`, return `Ok(None)`.
2. If `current_pos < leaf.value_count`, reconstruct `current_record` from `leaf` at `current_pos`.
   - If `current_record <= max`, return `Ok(Some(current_record))`.
   - Else set `exhausted = true` (retaining `current_leaf` / `current_pos` for `reposition()`) and return `Ok(None)`.
3. If `current_pos >= leaf.value_count`:
   - If `leaf.has_next()`, advance `current_leaf` to the sibling leaf via `update_to_next_leaf`, reset `current_pos = 0`, refresh `redundant_bytes`, and loop.
   - Else set `current_leaf = None; exhausted = true` and return `Ok(None)`.

**Key invariant after any `peek()` returning `Ok(Some(rec))`:** `current_leaf` is `Some(leaf)`, `current_pos < leaf.value_count`, and `rec == leaf[current_pos] <= max`.

### How `seek(target)` & `reposition(min, max)` work
`seek(target)` positions the iterator at the **smallest record $r \ge \text{target}$** within `[current, max]` (or exhausts it if none exists):

```text
seek(target):
  1. If exhausted or target > max or current_leaf is None:
       exhausted = true; return Ok(())              // out of range
  2. Same-leaf galloping fast path (zero buffer-pool lookups, O(log d)):
       Read last_rec = leaf[value_count - 1].
       If target <= last_rec:
         current_pos = leaf.gallop_index(current_pos, target)
         return Ok(())
  3. Adjacent sibling leaf fast path (avoids root descent on 1-leaf crossings):
       If !leaf.has_next(): current_leaf = None; exhausted = true; return Ok(())
       Advance leaf via update_to_next_leaf, reset current_pos = 0.
       If target <= next_leaf[value_count - 1]:
         current_pos = next_leaf.gallop_index(0, target)
         return Ok(())
  4. Multi-leaf fallback (O(log_B N)):
       Descend from root_page_id via BPlusTreeDir::search_leaf(target).
       Replace current_leaf, current_pos = result_index, refresh redundant_bytes.
```

`reposition(min, max)` updates `max`, clears `exhausted`, and reuses `current_leaf` (or its immediate sibling) whenever `min >= current_leaf[0]`, falling back to `search_leaf` only on backward cross-leaf jumps or multi-leaf skips. `BptTrieIter::open_level(level)` uses `reposition()` so ascending Leapfrog prefixes reuse pinned leaves with zero root descents.

> **Why `seek()` is safe even when `search_leaf` lands at `result_index == leaf.value_count`:**
> `seek()` is always immediately followed by `peek()` inside `BptTrieIter::seek_level()`. If `search_leaf` lands at the end of a leaf (because `target` lies strictly between the last key of leaf $L$ and the first key of leaf $L+1$), `peek()` automatically hops once to `L.next_leaf` at slot `0` and checks `<= max`.

---

## 3. Layer 2 — Trie Adapter: `BptTrieIter<N>`

In [`src/query/executor/binding_id_iter/leapfrog.rs`](../src/query/executor/binding_id_iter/leapfrog.rs), `BptTrieIter<N>` turns any `BPlusTree<N>` into a multi-level trie cursor over `u64` integer IDs (4-byte `LabelId`/`KeyId` or 6-byte `NodeId`/`EdgeId`, decoded big-endian).

### Memory Layout of a `BptTrieIter<N>`
A relation's `Record<N>` is partitioned **contiguously with zero gaps** into:

```text
|<-------- prefix_bindings -------->|<-- col[0] -->|<-- col[1] -->|<-- ... -->|<-- col[k-1] -->|
[ Fixed constants & outer InputVars ][   lvl 0    ][    lvl 1    ][   ...    ][   lvl k-1     ]
0                                   p0             p1             p2                          N
```

- `prefix_bytes: [u8; N]`: holds the currently bound prefix bytes.
- `iters: Vec<Option<BptIter<N>>>`: one independent `BptIter<N>` per trie column `0..k`.
- `keys: Vec<u64>`: the current decoded unsigned key at each column `0..k`.

### Trie Operations & Byte-Range Semantics
1. **`reset(ctx)`** (called once per `LeapfrogJoin::begin(ctx)`):
   - Zeroes `prefix_bytes`, copies all `PrefixBinding::Fixed` constants and all `PrefixBinding::InputVar` bytes from `ctx.binding_id` (correlated variables bound by an enclosing `OPTIONAL` / `EXISTS` / outer scope), and clears `iters`.
2. **`open_level(level)`**:
   - Let `col = columns[level]` starting at byte offset `p = col.record_pos`.
   - Constructs:
     - `min = prefix_bytes` with `min[p..]` filled with `0x00`
     - `max = prefix_bytes` with `max[p..]` filled with `0xFF`
   - Opens `bpt.get_range(&min, &max)`, calls `peek()`. If `Some(rec)`, stores `keys[level] = read_key(rec, col)` and `iters[level] = Some(iter)`.
3. **`seek_level(level, target_key)`**:
   - Guards against width overflow (`target_key > max_key_for_width(col.width)`).
   - Builds `target_buf = prefix_bytes`, fills `target_buf[p..]` with `0x00`, writes big-endian `target_key` into `target_buf[p..p+width]`.
   - Calls `iters[level].seek(&target_buf)` then `peek()`.
   - Because `target_buf[p+width..]` is all `0x00`, `seek` lands on the **first record** matching `prefix[0..p]` whose column `level` is $\ge \text{target\_key}$ (with minimal trailing columns).
4. **`next_level(level)`**:
   - Let `cur = keys[level]`. If `cur == max_key_for_width(col.width)`, exhausts the level.
   - Otherwise calls **`seek_level(level, cur + 1)`**!
   - **Crucial consequence:** `next_level(level)` skips **all** records sharing `(prefix[0..p], cur)` in a single `seek` (even if thousands of deeper-level records share `cur`), landing directly on the next **strictly larger distinct key** at `level`.
5. **`fix_level(level, key)`**:
   - Writes `key` into `prefix_bytes[p..p+width]` before `LeapfrogJoin` descends to `level + 1`.

### Why Backtracking Never Corrupts `prefix_bytes` or `iters`
Suppose `BptTrieIter` descends from `level = 0` (`p0`) to `level = 1` (`p1 >= p0 + w0`), fixes `key1` into `prefix_bytes[p1..p1+w1]`, exhausts `level = 1`, and backtracks to `level = 0`:
1. `iters[0]` was **never mutated** while `level = 1` was active — it still points at `(prefix[0..p0], key0, ...)` with upper bound `max = [prefix[0..p0], 0xFF, ...]`.
2. At `level = 0`, `leapfrog_next` calls `next_level(0)` → `seek_level(0, key0 + 1)`.
3. `seek_level(0, ...)` copies `prefix_bytes` into `target_buf` and immediately executes **`target_buf[p0..].fill(0x00)`**, completely erasing the stale `key1` at `p1 >= p0 + w0`! Only `prefix_bytes[0..p0]` (which is invariant for the entire `begin()` call) is preserved.
4. When a new `key0'` matches, `fix_level(0, key0')` overwrites `prefix_bytes[p0..p0+w0]`, and descending to `level = 1` calls `open_level(1)`, which executes `min[p1..].fill(0x00)` and `max[p1..].fill(0xFF)`, again erasing any stale deeper bytes.

Thus, at every call to `open_level(l)` or `seek_level(l, _)`, the prefix slice `prefix_bytes[0..columns[l].record_pos]` is **guaranteed** to equal the exact fixed bindings of levels `0..l` (plus `prefix_bindings`), with zero bleed-through from backtracked subtrees.

---

## 4. Layer 3 — The Leapfrog Algorithm & Correctness Proof

`LeapfrogJoin` performs an iterative depth-first search over `levels[0..num_levels]`, where each `LeapfrogLevel` corresponds to one variable $x_d$ in the global variable elimination order $x_0, x_1, \dots, x_{L-1}$ and lists its `participants: Vec<(iter_idx, iter_lvl)>`.

Per level $d$, `LeapfrogJoin` maintains:
- `order[d]: Vec<usize>` — a permutation of `0..m` (where `m = participants.len()`)
- `cursor[d]: usize` — index $p \in [0, m)$ in `order[d]`
- `max_key[d]: u64` — the current largest key among the $m$ participants

### 4.1 Single-Level Intersection Invariant

Let $S_i \subseteq \mathbb{N}$ be the finite sorted set of distinct keys available from participant $i$ at level $d$ under the currently fixed prefix $(x_0, \dots, x_{d-1})$. We want to enumerate $\bigcap_{i=0}^{m-1} S_i$ in strictly ascending order.

For any $m \ge 2$, define the **Circular Sorted Invariant** $\mathcal{I}(d, \text{low})$:
1. Every participant $i$ is active and positioned at a key $k_i \in S_i$.
2. Reading `order[d]` circularly starting at `p = cursor[d]`:
   $$k_{\text{order}[p]} \le k_{\text{order}[(p+1) \bmod m]} \le \dots \le k_{\text{order}[(p+m-1) \bmod m]} = \text{max\_key}[d]$$
   so `order[d][p]` holds the **minimum** key and `order[d][(p + m - 1) % m]` holds the **maximum** key `max_key[d]`.
3. **No-skip invariant:** For every $y \in \bigcap_{i=0}^{m-1} S_i$ with $y \ge \text{low}$, we have $y \ge k_{\text{order}[p]}$ (and in fact $y \ge \text{max\_key}[d]$ because no participant has skipped past any key in $\bigcap S_i$ that is $\ge \text{low}$ — specifically, participant $i$'s set $S_i$ contains no element in $[\text{low}, k_i)$).

#### Base Case (`open_at_depth(d)`, with $\text{low} = 0$)
- Each participant $i$ executes `open_level`, positioning at $\min(S_i)$ (so $S_i \cap [0, k_i) = \emptyset$). If any $S_i = \emptyset$, $\bigcap S_i = \emptyset$ and `open_at_depth` immediately returns `Ok(false)`.
- `order[d]` is sorted by initial key $k_i$, `cursor[d] = 0`, and `max_key[d]` is set to the key of `order[d][m-1]`.
- $\mathcal{I}(d, 0)$ holds trivially.

#### Inductive Step (`leapfrog_search(d)`)
At each loop iteration with `p = cursor[d]` and `k = key(order[d][p])`:
- **Case 1 (`k == max_k`):**
  By invariant (2), $\min_i k_i = k = \text{max\_k} = \max_i k_i$, hence $k_i = k$ for **all** $i \in \{0, \dots, m-1\}$.
  - **Soundness:** $k \in S_i$ for every $i$, so $k \in \bigcap S_i$.
  - **Completeness (smallest match $\ge \text{low}$):** By invariant (3), no common key $\ge \text{low}$ exists $< k$, so $k$ is the exact next element of $\bigcap S_i$.
- **Case 2 (`k < max_k`):**
  We call `seek_level(max_k)` on `order[d][p]`.
  - **Subcase 2a (exhausted):** `order[d][p]` has no key $\ge \text{max\_k}$. Since participant `order[d][(p-1) % m]` has no key in $[\text{low}, \text{max\_k})$ and `order[d][p]` has no key in $[\text{max\_k}, \infty)$, no element of $\bigcap S_i$ can exist $\ge \text{low}$. Returning `Ok(None)` is both sound and complete.
  - **Subcase 2b (lands on $k' \ge \text{max\_k}$):**
    - Because `seek_level(max_k)` returns the smallest key $\ge \text{max\_k}$ in $S_{\text{order}[p]}$, we know $S_{\text{order}[p]} \cap [\text{max\_k}, k') = \emptyset$. Combined with invariant (3) for the other iterators (which already rules out $[\text{low}, \text{max\_k})$), **no common key exists in $[\text{low}, k')$**!
    - Since $k' \ge \text{max\_k} \ge$ all other current keys, advancing `p <- (p + 1) % m` and setting `max_k <- k'` puts the previous second-smallest key at `order[d][p]` and the new maximum $k'$ at `order[d][(p - 1) % m]`.
    - Therefore $\mathcal{I}(d, \text{low})$ is preserved!

#### Advancement (`leapfrog_next(d)` after yielding match $k^*$)
When `leapfrog_search` returned $k^*$, all $m$ iterators were positioned at $k^*$ (`k_0 = ... = k_{m-1} = k^*`).
- `leapfrog_next` calls `next_level` on `order[d][p]`, advancing it to the smallest key $k_{\text{next}} \in S_{\text{order}[p]}$ with $k_{\text{next}} \ge k^* + 1$.
  - If exhausted, no common key $\ge k^* + 1$ exists → returns `Ok(None)`.
  - Otherwise, `order[d][p]` is at $k_{\text{next}} > k^*$ while the remaining $m - 1$ iterators are still at $k^*$.
  - Setting `max_key[d] = k_next` and `cursor[d] = (p + 1) % m` puts the $m - 1$ iterators at $k^*$ first and `order[d][p]` at $k_{\text{next}}$ last, establishing $\mathcal{I}(d, k^* + 1)$!
- Then `leapfrog_search(d)` finds the exact smallest element of $\bigcap S_i$ strictly greater than $k^*$.

#### Termination
Every non-returning iteration of `leapfrog_search` calls `seek_level(max_k)` with `max_k > k`, strictly advancing at least one participant forward through a finite B+Tree range. Thus `leapfrog_search` always terminates in finitely many steps, and `leapfrog_next` enumerates $\bigcap S_i$ in strictly ascending order with zero duplicates and zero misses.

#### Single-Participant Degenerate Level ($m = 1$)
When `participants.len() == 1` (an enumeration variable):
- `open_at_depth` opens `parts[0]` at $\min(S_0)$.
- `leapfrog_search` immediately returns `Ok(Some(current_key))`.
- `leapfrog_next` calls `next_level` on `parts[0]` (moving to the next distinct key) and returns it.
This cleanly enumerates $S_0$ in strictly ascending order.

### 4.2 Multi-Level Correctness & Multigraph (Parallel Edge) Multiplicity

Let the BGP consist of relations $R_1, \dots, R_r$ over free variables $V = (x_0, \dots, x_{L-1})$. By induction on DFS depth $d$:
- Suppose `prefix_bytes` fixes $(x_0, \dots, x_{d-1}) = (v_0, \dots, v_{d-1})$ across all relations containing those variables.
- **Crucial requirement enforced by `LeapfrogOptimizer::try_layout`:** For every relation $R_j$, its free variables appear in `BptTrieIter`'s columns in a **subsequence of the global order $(x_0, \dots, x_{L-1})$**. Therefore, when `LeapfrogJoin` reaches depth $d$, **every variable of $R_j$ that precedes $x_d$ in $R_j$'s B+Tree key layout has ALREADY been fixed in `prefix_bytes`**, and **no variable of $R_j$ that follows $x_d$ has been fixed yet**.
- Consequently, at depth $d$, each participating `BptTrieIter` projects the exact set:
  $$S_j = \pi_{x_d}\!\left(\sigma_{\text{prefix}(R_j) = \vec{v}}(R_j)\right)$$
- Intersecting all $S_j$ yields every valid assignment $v_d$ that extends $(v_0, \dots, v_{d-1})$ consistently across all relations mentioning $x_d$ simultaneously (no wasted intermediate tuples for dead-end prefixes).
- **What about multigraph parallel edges (two distinct `:Knows` edges `e1`, `e2` between the same `(N1, N2)`)?**
  - In `rust-db`, every edge pattern in a BGP has an edge variable (explicit `?e` or anonymous `?.0`) which is a column of the 22-byte edge B+Tree (`EdgeId`).
  - Because each anonymous edge variable appears in only 1 relation, `LeapfrogOptimizer` places it in `enum_vars` (at the deepest levels of `var_order`, after all node/label join variables).
  - At the node join levels (`?a`, `?b`), `BptTrieIter::next_level` seeks to `cur + 1`, so parallel edges `(N1, N2, e1)` and `(N1, N2, e2)` collapse to a single distinct `N2` during intersection!
  - Then, once `(N1, N2, ...)` is fixed, the DFS descends to the edge enumeration level (`?.0`), where `open_level` scans `[Label, N1, N2, 0] .. [Label, N1, N2, FF]` and yields **both** `e1` and `e2`!
  - Result: **zero duplicate intersection work** on parallel edges AND **exact bag multiplicity** matching `IndexNestedLoopJoin`!

### 4.3 Worst-Case Optimality (AGM Bound)
Because `BptIter::seek()` runs in $O(\log N)$ time (and $O(\log B)$ zero-I/O binary search within a leaf), each Leapfrog step charges $O(\log N)$ per step across the smallest participating set (and skips over arbitrarily large gaps in larger sets), matching the classic Veldhuizen Leapfrog Triejoin complexity $\tilde{O}(\text{AGM}(Q))$ for cyclic queries such as triangles and $k$-cliques with **zero intermediate tuple materialization**.

---

## 5. Layer 4 — Planner Integration (`LeapfrogOptimizer`)

In [`src/query/optimizer/join_order/leapfrog_optimizer.rs`](../src/query/optimizer/join_order/leapfrog_optimizer.rs), `LeapfrogOptimizer::try_build(catalog, bgp, safe_assigned_vars)` validates eligibility and constructs `(LeapfrogJoin, Vec<Var>)`:

1. **Variable ordering:**
   - Collect all free variables (excluding `safe_assigned_vars` from outer scopes, which become `PrefixBinding::InputVar`).
   - Partition into `join_vars` (occurring in $\ge 2$ relations, sorted by descending occurrence count, tie-broken by `Var::id`) and `enum_vars` (occurring in 1 relation, sorted by `Var::id`).
   - Build candidate orders: `[join_vars..., enum_vars...]` plus cyclic rotations of `join_vars` (for `2 <= join_vars.len() <= 8`) so queries whose default rotation doesn't align with the 5 edge B+Tree permutations can still find a covering order.
2. **Permutation matching (`try_layout`):**
   - For each relation and candidate B+Tree layout, `try_layout` verifies two invariants:
     1. Every bound slot (`Fixed` constant or `safe_assigned_vars` input) precedes the first free variable (`if seen_free { return None; }`).
     2. Free variables appear in strictly increasing `pos_map` order (`prev < p`).
   - **Checked index layouts:**
     - `NodeLabel`: `label_node` (`L, N`), `node_label` (`N, L`)
     - `NodeProperty`: `key_value_node` (`K, V, N`)
     - `EdgeProperty`: `key_value_edge` (`K, V, E`)
     - `Edge`: `label_from_to_edge` (`L, F, T, E`), `label_to_from_edge` (`L, T, F, E`), `from_to_label_edge` (`F, T, L, E`), `to_label_from_edge` (`T, L, F, E`), `edge_from_to_label` (`E, F, T, L`)
3. **Intentional fallbacks to `GreedyOptimizer` (`IndexNestedLoopJoin`):**
   `try_build` returns `Ok(None)` (never an unsound plan) whenever:
   - Fewer than 2 relations, or no shared join variable (`var_counts.values().all(|&c| c < 2)`).
   - BGP contains `NodePropertyRange` / `EdgePropertyRange` scans, RPQ `PathPattern`s, or `DateTime` inline property lookups (which use timeline range scans).
   - A single edge relation repeats a variable (e.g., self-loop `(?a)-[:E]->(?a)` — would require two columns of the same `BptTrieIter` to participate in the same level!).
   - An unknown label/key/value occurs (so `GreedyOptimizer` short-circuits to `EmptyBindingIdIter`).
   - A relation has 0 free variables (pure existence probe, e.g., `(N1 :Person)` with fixed `N1`).
   - Disjoint variables exist outside relations, or no candidate ordering is covered by the 5 edge B+Trees (e.g., an edge with free `(From, Label, To)` in that exact order, since `from_label_to_edge` is not one of the 5 stored edge trees).

---

## 6. Known Performance Opportunities (Future Optimizer Work)

Since Phase 2 prioritized **correctness first**, here are the exact places where `rust-db`'s Leapfrog can be tuned closer to MillenniumDB's peak throughput when we revisit the optimizer:

1. **Cardinality-aware variable elimination ordering:**
   `LeapfrogOptimizer` currently orders `join_vars` by degree (`var_counts`) and tries simple rotations. Using `CatalogStats` (smallest estimated relation / most selective fixed-prefix constraints first, similar to MillenniumDB's Leapfrog planner) will significantly cut search space on skewed graphs.
2. **Hybrid / Mixed BGP plans:**
   Instead of falling back to `GreedyOptimizer` for the entire BGP when a single range predicate, RPQ, self-loop, or existence check is present, run `LeapfrogJoin` on the eligible multi-way core and attach the remaining plans via `IndexNestedLoopJoinId` (or handle self-loops via an equality check on a single `BptTrieIter`!).
3. **Dedicated enumeration-variable phase:**
   Splitting `enum_vars` out of the DFS state machine avoids `fix_level` byte writes and `order`/`cursor`/`max_key` bookkeeping for single-participant tail variables (especially anonymous edge IDs).
