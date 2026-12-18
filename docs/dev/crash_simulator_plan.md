# Crash Simulator: Plan

Status: **P1–P4 done.** I/O is intercepted with an in-memory file layer.

## 1. Goal

Test crash consistency deterministically. A test runs a scenario, crashes it at every I/O step, "reboots", and checks the result. After reopening, the database must:

1. **Open:** recovery completes and no valid journal is left behind.
2. **Be atomic:** the logical state equals the state after the last *acknowledged* commit. If the crash happened inside a commit, it equals either the state before that commit or the state after it.
3. **Be durable:** every commit that returned `Ok` before the crash is present.
4. **Be intact:** structural checks pass (section 5).
5. **Be idempotent:** crashing again during recovery, and reopening twice, give the same result.

### Bugs it should have caught, or should catch next

| Case | What a crash point shows |
| :--- | :--- |
| S4 | Journal directory entry never synced. Under strict directory semantics, the crash image has no journal although `.db` pages were written. |
| S5 | `Database::flush` wrote stats pages without a journal. A crash between two page writes tears the catalog. |
| S10 | Commit error after the data was durable. With error injection on the journal delete, the error is returned and the reopen differs from memory. |
| STEAL eviction | With a tiny buffer pool, dirty pages are evicted mid-transaction, so before-images must be synced first. |
| Rollback / recovery | A crash during `rollback_into` or open-time recovery must be safe to repeat. |
| Tensor sidecars (suspect) | `prepare_commit` writes and syncs `.meta` frees *before* the `.db` commit, and keeps their undo only in memory. A crash between the two can leave slots marked free that `.db` still references. |

## 2. Architecture: a storage-owned file layer

Every file the storage engine touches goes through a new module, `storage::vfs`:

```rust
pub enum Vfs { Os, Sim(Arc<SimFs>) }       // carried by BufferManager, passed to journal/tensors
pub enum DbFile { Os(File), Sim(SimFile) } // replaces std::fs::File in storage

impl Vfs {
    fn open(&self, path: &Path, opts: OpenOpts) -> io::Result<DbFile>;
    fn exists / remove_file / create_dir_all / read_dir / sync_dir(&self, ...);
}
impl DbFile {
    fn read_exact_at / write_all_at / append(&self, ...);  // append: the journal's sequential writes
    fn sync_data / sync_all / set_len / len / try_lock(&self, ...);
}
```

- **Enum dispatch, not `dyn`:** the `Os` arm is a direct, inlinable call, so release builds have no measurable overhead. P1 verifies this with the existing benchmarks.
- **Sim backend compiled only under `cfg(test)`,** plus an optional `crash-sim` feature for long randomized runs or fuzzing later. Crash tests live inside the library (`src/storage/vfs/sim_tests.rs`, `src/db.rs` tests), as the S10 fault-injection tests already do. `tests/` integration tests cannot see `cfg(test)` code.
- **Selection:** a hidden `DatabaseConfig::with_vfs(Vfs)` field (`#[doc(hidden)]`); `Vfs::Os` is the default. `BufferManager::register_graph_with_options`, `ActiveJournal::create`/`recover_journal_file`, and `TensorFileStore` take the `Vfs` instead of using `std::fs` directly.
- **Scope:** about 100 call sites. Most are in `buffer_manager.rs`, `journal.rs`, `tensor_store.rs` and `file.rs`. The importer (`catalog/import/`, `disk_vector.rs`) stays on `std::fs` at first: it only builds new databases, and a crashed import leaves a folder that `existing_database_reason` already refuses to reuse.

## 3. The simulated file system (`SimFs`)

**State.** Files are inodes. Each holds:
- `durable: Vec<u8>`, the bytes that survive any crash;
- `pending: Vec<Op>`, the writes and `set_len` calls not synced yet, applied in order on top of `durable` to give the bytes readers see.

Directories map names to inodes. Each also keeps a durable copy of its entries, plus pending entry operations (create, remove, rename).

**Durability rules.** The model is strict POSIX. It is stricter than ext4 or APFS, so it also catches bugs those filesystems happen to hide.
- `sync_data` / `sync_all` on a file make its pending operations durable.
- A directory entry (create, remove) is durable only after `sync_dir` on its parent.
- A file whose creation was never directory-synced is absent from every crash image, even if its contents were synced.
- An option for lenient directory semantics (ext4-like: syncing a new file also persists its entry) can come later. Strict mode is the one to test against.

**Crash points.** Every mutating operation increments a counter. With `crash_at = Some(n)`, operation `n` fails with a `Crashed` error. Every later operation on the same `SimFs` also fails: the simulated process is dead. The code under test then unwinds through error paths, so drops and rollbacks that error out must not panic, which is itself worth asserting. The test then discards the `Database` and builds a crash image.

**Crash images**, taken from the durable state plus a chosen part of the pending state. Seeded, so every image is reproducible:

| Policy | Models | Pending operations kept |
| :--- | :--- | :--- |
| `KeepAll` | Process crash (`kill -9`); the OS flushes its cache later | All of them |
| `DropAll` | Power loss with nothing flushed | None |
| `Prefix(seed)` | Power loss, ordered writeback | A random prefix per file |
| `Subset(seed)` | Power loss, reordered writeback | A random subset |
| `Torn(seed)` | Torn sector writes | A subset, with one write applied at 512-byte sector granularity |

**Error injection without a crash.** `fail_at = Some((n, kind))` makes operation `n` return `EIO` and lets later operations proceed. This covers S10-style paths: a failed delete, a failed sync, a failed header write. The invariant: an `Err` from commit means the reopen shows the old state, and `Ok` means the new one.

## 4. Harness

```rust
crash_test(scenario, oracle, Policies::all(), seeds)
```

1. **Count:** run the scenario once without a crash to count its I/O operations, N.
2. **Crash:** for each crash point `n` in `1..=N` (sampled when N is large; `CRASH_SIM_ITERS` raises the budget), and for each policy:
   1. Run the scenario until it crashes, recording which commits returned `Ok`.
   2. Build the crash image and open a `Database` on it, on a fresh `SimFs` that shares nothing with the crashed one.
   3. Check the invariants in section 1 against the oracle: compare a deterministic dump of the graph (nodes with labels and properties, edges, sorted) with the expected states.
   4. **Nested crash:** repeat the reopen with crash points inside recovery itself, then reopen again.
3. **Oracle:** scenarios are lists of transactions with known effects. The oracle tracks the dump after each one, so "before or after the in-flight commit" is a set of two dumps.

## 5. Structural checks (`Database::check_integrity`, public; CLI `inspect --check`)

- **B+trees:** every tree's keys are sorted, leaf links are consistent, and parent separators bound their children.
- **Paired trees agree:** `node_key_value` ↔ `key_value_node` and the 5 edge trees hold the same facts.
- **Stats:** `CatalogStats` counts match full scans (node, edge, label and key counts).
- **Free list:** no page is both free and referenced, and every page below the page count is accounted for.
- **Text indexes:** each term's df equals its posting count (the invariant T2 established).
- **Tensors:** every slot `.db` references is ALIVE in `.meta`, and no free slot is referenced.

This check is also useful outside crash tests, for example after each test in `known_bugs_test` or in the CLI's `inspect` command.

## 6. Phases

| Phase | Work | Done when |
| :--- | :--- | :--- |
| **P1** ✅ | `storage::vfs` with the `Os` backend; mechanical refactor of the storage call sites | All suites green; release benchmarks (import, 400k `SET`, 500 small commits) unchanged |
| **P2** ✅ | `SimFs` with the durability model, crash points, the five crash images and error injection, plus unit tests of the model itself | Model tests: unsynced data lost under `DropAll`, an entry lost without a directory sync, torn writes at sector granularity |
| **P3** ✅ | Harness, oracle, crash-free graph dump, `check_integrity`; scenarios S4, S5 (wide schema forcing stats continuation pages), S10 (error injection), commit/rollback, STEAL with a 16-frame pool, recovery crash | Each scenario fails on the pre-fix code (checked by reverting the fix) and passes now |
| **P4** ✅ | Tensor sidecar scenarios (two-phase commit), DDL (index create/drop), long randomized runs behind `CRASH_SIM_ITERS`; optionally the import path | The tensor suspicion confirmed or ruled out; findings added to `review_findings.md` |

Rough size: P1 is mechanical but touches about 100 lines in 6 files. P2 is about 500 lines plus tests. P3 is about 600 lines. P4 depends on what it finds.

### P1 as built

- **`storage::vfs`:** `Vfs` (`open`, `exists`, `is_dir`, `file_len`, `read`, `remove_file`, `create_dir_all`, `read_dir_names`, `sync_dir`, `sync_parent_dir`) and `DbFile` (`read_exact_at`, `write_all_at`, `write_all`, `sync_data`, `sync_all`, `set_len`, `len`, `try_lock`). Both are enums with a single `Os` arm. `OpenMode` is one of `Read`, `ReadWrite`, `ReadWriteCreate`, `CreateTruncate`.
- **Threading:** `BufferManager` owns the `Vfs` (`new_with_vfs`, `with_page_count_and_vfs`, `vfs()`) and stores `DbFile`s. `ActiveJournal::create`, `recover_journal_file` and `rollback_into` take the `Vfs` or a `DbFile`. `TensorStoreManager::new` takes the `Vfs`, and `TensorFileStore::open_or_create_on` is the `Vfs`-aware constructor (`open_or_create` stays as the OS wrapper). `existing_database_reason` takes a `Vfs`.
- **`DatabaseConfig::vfs`** is a hidden field, always `Vfs::Os` for now; `Database::open`/`create`/`open_or_create` use it for every file check.
- **Still on `std::fs`:** the importer, as planned, plus `resolve_graph_paths` (path naming only; a simulated database uses a path that does not exist on disk) and the CLI's folder check.
- **Speed (release, against the previous commit):** import of 400k nodes and edges 0.22 s, 400k-node `SET` 0.59 s, cold-cache scan with a 4 MB pool 0.25 s, 500 small commits 5.5–5.9 s against 5.9–6.3 s. All within noise.

### P2 as built

- **Where:** `src/storage/vfs/sim.rs`, compiled in test builds and with the `crash-sim` Cargo feature (for long randomized runs outside `cargo test`). `Vfs::Sim(Arc<SimFs>)` and `DbFile::Sim(SimFile)` are the second arms; release builds without the feature contain neither.
- **Model:** inodes with `durable` bytes, `current` bytes and pending file operations (writes and `set_len`); a current and a durable namespace plus pending entry operations (create, remove), made durable per directory by `sync_dir`. An entry inside a directory whose own entry was lost is lost too. Open handles outlive removal, as on POSIX. `sync_data` and `sync_all` are the same.
- **Control:** `set_crash_at(n)` (operation `n` and all later ones fail; `is_crashed`), `set_fail_at(n)` (one `EIO`-style failure), `ops()` to count operations, `make_durable()` for setup, `crash_image(policy)` returning an independent `SimFs`, and `contents`/`file_paths` for inspection. Seeds feed SplitMix64, so images are reproducible. `Torn` tears one dropped write at 512-byte sector granularity.
- **Simplifications:** locks always succeed (one process); there is no rename (the engine does not use it); reads do not count as operations, so crash points fall only on mutations.
- **Tests:** 10 model tests in `storage::vfs::sim::tests`, plus `db::sim_fs_tests::committed_data_survives_power_loss_on_sim_fs`, which runs the whole engine on `SimFs` and reopens every crash image.
- **First bug found:** S11 in `docs/dev/review_findings.md`. `Database::create` never synced the directory holding a new database folder, so a power loss could remove the database with its committed data. The end-to-end test exposed it as soon as the model handled lost directories.

### P3 as built

- **Where:** `src/storage/vfs/crash_tests.rs` (`cfg(test)`). The dump is ID-free: nodes (name, sorted labels, properties), edges (endpoints' names, label, properties) and registered secondary indexes, as sorted lines.
- **Harness:** `crash_test` runs the oracle (dump after each step), counts the steps' operations on a separate run (dump queries evict pages with a tiny pool, which changes the count), then for each sampled crash point and each policy reopens, checks, and crashes again inside recovery (`DropAll`, `KeepAll`, `Torn`), requiring the same graph. `error_injection_test` fails one operation at a time and checks memory (or, after a failed rollback, that the handle refuses everything), then the reopen under `KeepAll` and `DropAll`.
- **Acknowledgement:** a step that returns `Ok` after the crash point was never acknowledged (the process is dead); only steps finished before it count.
- **Structural checks:** `Database::check_integrity` (`src/catalog/integrity.rs`), plus the stored counts against what queries see; no journal may remain after reopening. It collects every problem instead of stopping at the first:
  - **B+trees:** `BPlusTree::verify` walks each of the 14 trees: keys strictly ascending and fitting the page, every key within its ancestors' separator bounds (child `i` holds `key[i-1] <= r < key[i]`), all leaves at one depth, no page reached twice, `next_leaf` links in key order ending in 0. `BPlusTree::all_records` reads records through the directories, not the links.
  - **Paired trees:** each tree's facts, rebuilt in a canonical byte order, equal its mirror's (`node_name`/`name_node`, `node_label`/`label_node`, both key-value pairs, all five edge trees against `edge_from_to_label`).
  - **Stats:** node, edge, node-label, node-key and edge-key counts, and each label's and key's node and edge counts, match the trees; no label ID without a name.
  - **Pages:** page 0, the stats chain, the string chain (ending at the header's last string page), every tree page and every text or BM25 index page (`owned_pages`) has exactly one owner, or is on the free list. The free list has no cycle, no page past the end and no page in use. A page that is neither is reported as leaked.
  - **Text and BM25 indexes:** each term's df equals its posting count, and no posting has a term the trie does not know (`check_doc_frequencies`).
  - If a tree is broken, record-level checks are skipped (they would only add noise), but its reachable pages are still claimed and the page checks still run.
  - **Tensor sidecars:** every slot a property references is in range and ALIVE for that entity, the free chain from the stored head holds only FREE slots (no cycle, no referenced slot), and every slot is referenced or free.
  - **Tested:** `catalog::integrity::tests` breaks one thing each (a record in one tree of a pair, a stored count, a used page on the free list, a leaked page, a leaf link, a df) and requires the check to report it. Healthy databases (a varied workload, every integration dataset after import) report nothing.
- **Scenarios:** `search_indexes` (create text and BM25 indexes, update and delete indexed documents, a 9 KB string, drop an index), `commit_and_rollback` (auto-commit, explicit commit, explicit rollback, deletes, an out-of-row string), `flush_wide_schema` (S5: 300-key nodes and `flush`), `steal_small_pool` (16 frames, 300 nodes rewritten and deleted), `index_registry` (S13: 12 long-named registrations, unregistrations); crash and error-injection variants. 40 crash points and 2 nested recovery crashes per scenario by default (about 13 s in a debug build, with the full integrity check after every reopen); `CRASH_SIM_ITERS=8` passes in 37 s (release).
- **Debugging:** `SimFs::set_trace` records each mutating operation (`write /g/graph.db @4096 +4096`, `sync_dir /g`, …), which is how failures are explained.
- **Against the pre-fix code:**
  - Reverting S4 (no directory sync on the journal's first sync) fails all three crash scenarios: stats that disagree with scans, and a reopen that reads past the end of the file.
  - Reverting S11, S12 or S13 fails their tests (see `docs/dev/review_findings.md`).
  - Reverting S5 alone fails nothing: in these scenarios every stats change is saved inside a transaction, so the unjournaled flush has nothing new to write. Index registration was one path that left stats pages dirty outside a transaction (S13); no scenario yet reaches another.
  - S10's ordering is covered by the earlier fault-flag tests in `db::commit_point_tests`, not re-checked here.
- **Bugs found:** S11 (P2), S12 (failed rollback left rolled-back changes live), S13 (index registration unjournaled and not durable), and a reproduction of S10's remaining gap, at first accepted for speed and later closed with a commit record written only on the failing path (the harness's `known_commit_gap` tolerance is gone).

### P4 as built

- **Tensors:** the `tensors` scenario (new keys and files, replacements, reuse of committed free slots, a rolled-back transaction, edge tensors) found T9 at once. The fix moved the `.meta` undo into the `.db` journal (sidecar records) and the `.meta` writes between the journal sync and the commit point (`commit_write_tx_with`). See `docs/dev/review_findings.md` T9.
- **Randomized runs:** `crash_random_scenarios` generates seeded scenarios: inserts of up to 30 nodes with integers, short and 3000-byte strings, tensors and edges; sets, tensor updates, removes, deletes, edge deletes; committed and rolled-back transactions; `flush`; text index creation and drops; a 16-frame pool for every third seed. Each runs the crash loop and error injection. `CRASH_SIM_SEEDS=<n>` runs seeds `0..n` (default 2), `CRASH_SIM_SEED=<s>` reproduces one.
- **Long run:** `CRASH_SIM_SEEDS=200 CRASH_SIM_ITERS=4` passes in 153 s (release); all fixed scenarios at `CRASH_SIM_ITERS=8` pass in 38 s. No failures beyond T9.

## 7. Open questions

1. Should strict directory semantics stay the only mode, or should a lenient ext4-like mode also run, to tell real bugs from theoretical ones?
2. ~~Should `check_integrity` stay crate-private?~~ Public: `Database::check_integrity`, and `tucodb inspect --check`.
3. What runtime budget should the default `cargo test` have? Exhaustive crash points on small scenarios take seconds; long randomized runs would sit behind an environment variable.
