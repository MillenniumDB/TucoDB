# Code Review Findings: Logic Errors & Optimization Opportunities

_Review date: 2026-12-11 · Baseline commit: `dfc6fc1` (master)_

This report covers the whole engine, split into six areas: storage & transactions, catalog & values, bulk import, parser & optimizer, query executor, and search & tensors. Each finding has an ID (e.g. `Q4`), a severity, and a confidence level:

- **Reproduced:** confirmed by running the binary or a test.
- **Read:** confirmed by reading the code and its callers.
- **Possible:** plausible, but not demonstrated.

Each finding also lists its failing regression test, where one exists.

## Regression tests

Every test listed below **fails on `dfc6fc1`** and should pass once its bug is fixed. No fixes are included.

| Kind | Location | How to run |
| :--- | :--- | :--- |
| E2E MQL datasets | `integration_tests/known_bugs_query/`, `known_bugs_import/`, `known_bugs_updates/` | `./scripts/run-tests.sh --no-color --failures-only known_bugs` (Windows: `scripts\run-tests.cmd --no-color --failures-only known_bugs`) |
| Rust tests | `tests/known_bugs_test.rs` | `cargo test -q --test known_bugs_test` |
| Rust test (aborts process) | `tests/known_bugs_leaf_split_test.rs` | `cargo test -q --test known_bugs_leaf_split_test` |

Status when the tests were written: 18/18 integration queries FAIL, 14/14 `known_bugs_test` FAIL, and `known_bugs_leaf_split_test` aborts with SIGABRT.

> ⚠️ These tests make `cargo test` and the full integration suite red until the bugs are fixed. On Windows, the `Stop` hook only triggers on `src/` changes, so these files alone do not trigger it. If you need a green baseline, mark the Rust tests `#[ignore]` or move the datasets aside temporarily.

Where the correct behaviour was a judgement call, the expected output records the assumption in a `//` comment in the query file (see [Assumptions in the tests](#assumptions-in-the-tests)).

---

## 1. Highest-priority issues

| # | ID | Issue | Impact | Test |
| :- | :- | :--- | :--- | :--- |
| 1 | C1 ✅ | String store's append cursor lands inside live data after a reopen or rollback (**fixed**) | **Silent data corruption** | `known_bugs_updates/multipage_blob_survives_reopen` |
| 2 | T1 ✅ | Tensor store rollback leaves a reused free slot marked ALIVE (**fixed**) | Phantom search hits; a later insert can overwrite another entity's vector | `t1_tensor_rollback_restores_reused_free_slot` |
| 3 | I1 ✅ | Import keeps every value of a repeated property (**fixed**) | Index and reads disagree; stats are double-counted | `known_bugs_import/dup_*` (4 queries) |
| 4 | I6 ✅ | Re-import leaves a stale `graph.db-journal`, which is replayed over the fresh import (**fixed**: importing into an existing database is rejected) | Corrupted fresh import | `i6_reimport_into_existing_database_is_rejected` |
| 5 | E1/E2 | Updates write to entities deleted earlier in the same statement | Ghost nodes, orphan index entries | `e1_…`, `e2_…` |
| 6 | S3 ✅ | Lazy `RowStream` holds no read permit (**fixed**) | A concurrent write mutates pages under an open stream (reachable from the Python and Node bindings) | `s3_row_stream_is_isolated_from_concurrent_writer` |
| 7 | S1 | `BPlusTreeDir<8>` directory page overflows | Panic in BM25 `term_stats` trees | `s1_dir_page_layout_*` |
| 8 | S2 | Leaf split after deletes panics, then the process aborts | Process abort | `known_bugs_leaf_split_test` |
| 9 | Q4 ✅ | `RETURN DISTINCT … ORDER BY … LIMIT <huge>` aborts the process (new in `dfc6fc1`) (**fixed**) | Kills the host process, including the bindings | `known_bugs_query/distinct_order_huge_limit` |
| 10 | Q1/Q2 ✅ | Rewriter produces wrong results (correlated hash join; mixed-type range pushdown) (**both fixed**) | Wrong query results | `known_bugs_query/*` |

---

## 2. Logic errors by area

### 2.1 Storage & transactions (`src/storage/`, `src/db.rs`)

**S1. Directory page layout overflows for N = 8** · `bplus_tree/dir.rs:22` · High · Reproduced (arithmetic)
- **Defect:** `MAX_RECORDS = (PAGE_SIZE - 4) / (N + 4)` ignores child slot `MAX_RECORDS + 1`. The layout actually needs `8 + MAX*(N+4) <= 4096`.
- **Effect for N = 8:** MAX = 341 and `KEYS_OFFSET` = 1372, so the last key ends at byte 4100. A BM25 `term_stats` tree (`BPlusTree<8>`) with about 341 leaves under one directory panics at `dir.rs:63`, on both the bulk-load path and the incremental insert path.
- **Other widths:** all other N in use happen to fit.
- **Fix:** `(PAGE_SIZE - 8) / (N + 4)`. This changes the on-disk layout for N = 8.
- **Test:** `s1_dir_page_layout_fits_in_page_for_n8`, `s1_dir_page_layout_fits_in_page_for_all_used_widths`.
- **Status: ✅ FIXED** with `MAX_RECORDS = (PAGE_SIZE - 8) / (N + 4)`.
  - **Verified:** the old code panics at `dir.rs:63` while creating a BM25 index over 3M distinct terms; the fixed code builds and queries it.
  - **⚠️ Format change for N = 8:** `KEYS_OFFSET` moves from 1372 to 1368, so directory keys of BM25 `term_stats` trees in databases written before this fix are misread. This happens silently: `check()` passes, but 10–84% of term-stats lookups missed in tests. **Drop and recreate BM25 indexes in existing databases.** Other widths are unchanged.

**S2. Leaf split panics after deletes** · `bplus_tree/leaf.rs:908/927`, panics at `:1038` · High · Reproduced
- **Defect:** `delete_record` never recomputes `redundant_bitset`. When a leaf with a stale (loose) bitset later splits and all records fit under the tight bitset, `n_records_left` and `n_records_right` stay 0 and `all_records[total]` goes out of bounds.
- **Why the process aborts:** the panic happens under `page.write()`, which poisons the frame lock. `BufferManager::drop → flush_all` then panics inside a destructor.
- **Test:** `known_bugs_leaf_split_test` (separate binary because it aborts).
- **Status: ✅ FIXED.**
  - **Change:** before splitting, `insert` recomputes the tight bitset over the records it already collected for the split. If they fit, the leaf is recompressed in place and does not split. `delete_record` stays O(shifted bytes). As a safeguard, a split loop that never breaks now takes all records instead of 0.
  - **Cost:** O(records × N), only on the split path, which already does work of that order.
  - **Tests:** `bplus_tree_test::randomized_insert_delete` checks random inserts and deletes against a `BTreeSet` model for N = 8 and N = 19. Without the fix it aborts at `leaf.rs:1038`.
  - **Related speedup in the same change:** leaf insert/delete shifted records with one `copy_within` (memmove) call per record; they now use a single overlapping move. On 300k nodes, bulk SET label went from 340 to 152 ms and deleting half the nodes from 7.09 to 5.53 s.
  - **Follow-up, now fixed:** a panic while a page write lock was held poisoned the frame, and the rollback or `BufferManager::drop` that ran during unwinding then panicked again and aborted the process. See "Panic safety" in `docs/internals/transactions_and_updates.md` §2.3; the tests are in `tests/panic_safety_test.rs`.

**S3. `RowStream` holds no read permit** · `db.rs:651`, `db.rs:183` · High · Reproduced
- **Defect:** the read guard in `query_stream_with_cancel` is a local that is dropped on return. The lazy stream keeps pinned leaves, cached bitsets and a `BptQueryCache` while a writer, from another thread or the same one, splits or recompresses those leaves.
- **Test:** `s3_row_stream_is_isolated_from_concurrent_writer` shows a write committing while the stream is open.
- **Status: ✅ FIXED.**
  - **Change:** `RwGate` now issues an owned `OwnedReadPermit` (`Arc<RwGate>`) held as the last field of `RowStream`, keeping `RowStream: Send` while guaranteeing the iterator pipeline (`plan`, pinned pages, caches) is dropped before the read permit is released.
  - **Lifecycle:** `RowStream::finish()` drops `plan` and releases the permit as soon as the stream reaches exhaustion, cancellation, or error (so a caller that keeps an exhausted stream in scope does not block writes). Early drop releases them via `Drop`. Queries executed inside an active `WriteTransaction` / `OwnedWriteTransaction` continue to pass `None` because the transaction already holds the exclusive write permit.
  - **Same-thread safety:** `RwGate` tracks active reader threads and returns a `QueryExecution` error if the same thread starts a write while holding an open stream, instead of deadlocking.
  - **Tests:** `s3_row_stream_is_isolated_from_concurrent_writer` and `s3_row_stream_permit_lifecycle_and_same_thread_guard` in `tests/known_bugs_test.rs`.

**S4. Journal directory entry never fsynced** · `journal.rs:64-83`, `:162-168` · Medium · Read
- **Effect:** depending on the filesystem, a crash can lose the hot journal, so a torn transaction can't be rolled back. Or the unlink is not durable, so a committed transaction is rolled back on reopen.
- **Test:** none (needs power-loss simulation).
- **Status: ✅ FIXED.**
  - **Creation:** the first `ActiveJournal::sync` also syncs the header and the parent directory. That sync precedes every `.db` write (undo-before-write), so the journal is durable before anything it protects is written. The header is no longer synced at creation, since recovery already discards a journal with an incomplete header.
  - **Removal:** `commit_and_remove` and `recover_journal_file` (rollback and recovery) sync the directory after deleting the journal.
  - Directory syncs are Unix-only; on Windows, NTFS journals its metadata.
  - **Tests:** `storage::journal::tests::journal_creation_and_removal_are_durable` and `first_sync_without_records_makes_header_durable` count directory syncs through a test-only counter. Real power-loss behaviour is still untested.
  - **Speed:** 500 small auto-commit transactions take 6.0–6.6 s, against 7.2–7.8 s before (release, macOS): the saved header fsync outweighs the directory syncs.

**S5. `Database::flush` writes outside any journal** · `db.rs:722-726` · Medium · Read
- **Defect:** `save_stats()` can reallocate catalog and stats continuation pages and the free list with no rollback journal.
- **Effect:** a crash mid-flush tears them.
- **Test:** none (needs fault injection).
- **Status: ✅ FIXED.** `Database::flush` now acquires the write gate, begins a write transaction, and commits it through the normal commit path (`save_stats` included), so its page writes are journaled like any commit.
  - **Test:** `db::commit_point_tests::flush_is_a_journaled_transaction` checks that flush goes through the journal's commit point (an injected commit failure makes it fail) and leaves no journal behind. The crash itself is not simulated yet; see `docs/dev/crash_simulator_plan.md`.

**S6. Flush race and deadlock risk** · `buffer_manager.rs:661-671`, `:597` · Medium · Possible
- **Lost dirty bit:** a page written between the pwrite and `dirty.store(false)` loses its dirty bit.
- **Deadlock risk:** `flush_*` and `rollback_write_tx` hold the global `state` mutex while waiting on frame locks.
- **Status: ✅ FIXED.** Not reachable through `Database`, whose gate keeps writes exclusive with reads and other writes; reachable through the public `BufferManager`/`PageGuard` API.
  - **Lost dirty bit:** every write-back (flush, eviction, write-back-ahead) now goes through `write_back_frame`. It clears the bit under the frame's read lock, before writing, and restores it on error.
  - **Deadlocks:** `flush_graph`/`flush_all` (now one `flush_frames`) pin the dirty frames under `state`, release it, then write them. `rollback_write_tx` does its bookkeeping under `state`: it pins the frames to re-read and marks them clean, so no flush writes rolled-back bytes. It then re-reads them without the state lock. A frame whose re-read fails is dropped from the cache instead of left dirty with rolled-back bytes, which a later flush would have written to disk.
  - **Tests:** `storage::buffer_manager::tests::write_during_flush_keeps_dirty_bit` uses a test-only hook after the write-back. `buffer_manager_test::test_flush_does_not_deadlock_with_page_writer` and `test_rollback_does_not_deadlock_with_page_reader` each have a 10 s limit. All three fail on the old code.
  - **Speed:** unchanged (400k-node `SET`, release: 0.52 s before and after).

**S7. `append_page` page-count drift** · `buffer_manager.rs:546` · Low · Read
- **Defect:** the page count is incremented before `find_available_frame_locked`.
- **Effect:** on `BufferPoolFull` the count stays bumped with no page behind it.
- **Also:** the same happened when the evicted frame's write-back failed. The next append then skipped a page number, leaving a page in the file that nothing owns (`check_integrity` reports it as leaked).
- **Status: ✅ FIXED.** `append_page` claims the page number only after `find_available_frame_locked` succeeds; the state lock is held throughout, so no other append can take the same number.
  - **Test:** `failed_append_does_not_consume_a_page_number` in `tests/buffer_manager_test.rs` pins both frames of a 2-frame pool, fails three appends, then checks the count is still 2, the next page is number 2 and the file is 3 pages long. Before the fix the count was 5.

**S8. Recovery and rollback read the whole journal into memory** · `journal.rs:195-198` · Medium · Read
- **Effect:** a large transaction can run out of memory during rollback or recovery.
- **Status: ✅ FIXED.** `recover_journal_file` reads the journal through a `JournalReader` with a bounded window (64 records, about 263 KB) and applies each page and sidecar record as it reads it. A `SidecarRestorer` keeps one open handle and one logged length per sidecar file and truncates and syncs them at the end, still before the journal is deleted. A sidecar record body over 64 KB is refused when written and treated as a torn tail when read.
  - **Test:** `storage::journal::tests::large_journal_is_streamed` recovers a 4 MB journal of 1000 pages and 1000 interleaved sidecar records, followed by a torn tail. It checks every page and record and that no read exceeds one window; with whole-file reads it fails (4.16 MB read).
  - **Memory:** rolling back a 400k-node `SET` with a 4 MB pool (12 MB journal) peaks at 44.8 MB RSS against 57.6 MB before; rollback time is unchanged (0.03 s, release, macOS).

**S9. Two free-list pop paths under different mutexes** · `page_allocator.rs:39-69` vs `buffer_manager.rs:314-349` · Low · Possible
- **Effect:** the same page could be popped twice. This is only reachable if writes ever run concurrently.
- **Also:** `PageAllocator`'s lock was per instance, and `StringManager::new` and `CatalogStats::save_to_pages` each build their own instance, so even two `PageAllocator` callers did not exclude each other.
- **Status: ✅ FIXED.** The free list has one owner: `BufferManager::pop_free_page`, `push_free_page` and `free_page_count` run under `gc_lock`. `BufferManager::allocate_page` and every `PageAllocator` method delegate to them; `PageAllocator` no longer has a lock of its own. Its public API is unchanged.
  - **Test:** `catalog::page_allocator::tests::concurrent_pops_never_share_a_page` pops 800 free pages from four threads (two through `BufferManager::allocate_page`, one through the catalog's `PageAllocator`, one through a separate instance), 20 rounds. Before the fix, every run handed out 1 to 4 pages twice in the first round; it now passes every time.
  - **Speed:** unchanged (release import, bulk `SET`, `DETACH DELETE` of 200k nodes, updates reusing freed pages).

**S10. Commit error after the data is durable** · `db.rs:888-900` · Low · Possible
- **Defect:** if `commit_and_remove` fails after the data is durable, the caller sees a failure, but the leftover journal rolls the commit back on the next open.
- **Status: ✅ FIXED.** Decision: an error always means "not committed".
  - **Before:** the journal was taken out of the active set before it was deleted. If the delete failed, the follow-up rollback found nothing to roll back: memory and `.db` stayed committed, the caller got an error, and the reopen undid the commit.
  - **Now:** `ActiveJournal::commit` zeroes the header (unsynced), closes the file, deletes it and syncs the directory. If the delete fails, syncing the zeroed header is the commit point. If that fails too, the original header is restored and the journal stays active, so the rollback works.
  - **Remaining gap (closed later):** a directory-sync failure after a successful delete was reported as committed with nothing to roll back with. The crash simulator reproduces it: an `EIO` on that sync, then a power loss before the next commit syncs the directory again, brings the journal back and rolls the acknowledged commit back. At first this was accepted: syncing the zeroed header before the delete closes it, but made 500 small commits about 33% slower (8.56 s against 6.45 s, macOS release).
  - **Gap fix: a commit record, on the failing path only.** `ActiveJournal::commit` returns `CommitOutcome::Unsettled { nonce }` when that directory sync fails. The buffer manager then writes a 32-byte commit record (magic, nonce, checksum) after `.db`'s last page and syncs `.db`. Recovery discards a journal whose nonce matches the record instead of replaying it. The graph stays unsettled until a directory sync succeeds: the next write transaction or flush syncs the directory and truncates the record first (failing if the sync fails), so no page is appended over it; opening the database does the same. The crash harness's `known_commit_gap` tolerance is removed.
    - **Test:** `db::sim_fs_tests::commit_survives_journal_reappearing` fails the directory sync (`FAIL_DIR_SYNC`), takes a `DropAll` crash image (the journal is back) and reopens: the new value stays, and the journal and record are gone; without a crash the next transaction removes the record. Without the record the reopen shows the old value. With the tolerance removed and no fix, `errors_commit_and_rollback`, `errors_search_indexes` and `errors_tensors` fail.
    - **Residual:** a failure of the `.db` sync of the record as well, then a power loss before the directory is synced again.
    - **Speed:** unchanged; nothing runs on the normal path but a lock check (500 small commits: 6.05–6.39 s against 6.30–6.42 s, six alternating runs, release, macOS).
  - **Tests:** test-only fault flags (`FAIL_COMMIT`, `FAIL_REMOVE`) drive `db::commit_point_tests::failed_commit_point_rolls_back`, `journal_left_after_commit_keeps_commit`, and the journal unit tests `failed_commit_keeps_journal_valid` and `committed_journal_left_behind_is_ignored`. With the old ordering restored, `failed_commit_point_rolls_back` fails: the error is returned but the new value stays.
  - **Speed:** unchanged (500 small commits: 6.5–6.9 s against 6.1–7.0 s). A first version that kept the journal open while deleting it was 25% slower on macOS.

**S11. A new database's directory entries are never synced** · `db.rs` `create_with_config`, `catalog/import/importer.rs:367` · Medium · Reproduced (crash simulator)
- **Defect:** `Database::create` makes the folder with `create_dir_all` and the `.db` file inside it, and syncs the file's contents, but never syncs the directory that holds the folder. Each commit syncs only the database's own folder (S4).
- **Effect:** on a filesystem with strict POSIX semantics, a power loss can take away the whole new database, including transactions it had already committed.
- **Found by:** the crash simulator's first end-to-end test (`docs/dev/crash_simulator_plan.md`). It passed until the simulated file system modeled that an entry in a lost directory is lost too.
- **Status: ✅ FIXED** (`Database::create`, then the importer).
- **`Database::create`:** it records the folders it creates. After the initial flush, it syncs the `.db` file's folder and the parent of each folder it created.
  - **Test:** `db::sim_fs_tests::committed_data_survives_power_loss_on_sim_fs` reopens every crash image (`KeepAll`, `DropAll`, `Prefix`, `Subset`, `Torn`) after two commits. It fails without the fix (`DropAll`: the database file does not exist).
- **Importer: ✅ FIXED.** The bulk importer had the same gap, and worse: it never synced anything, not even `graph.db`'s contents or the tensor `.vec` files. Before reporting success it now calls `Vfs::make_new_files_durable`, shared with `Database::create`: it syncs `graph.db` and every sidecar, then their folder, then the parent of each folder the import created (`Vfs::missing_dirs`, recorded before `create_dir_all`).
  - **Tests:** `storage::vfs::tests::new_files_in_new_folders_survive_power_loss` checks the helper on the simulated file system (nothing survives `DropAll` before it runs; every file does after). The importer still writes with `std::fs`, so `catalog::import::importer::durability_tests::import_syncs_new_folders` checks, through a test-only record of `Vfs::Os` directory syncs, that an import into `a/b` syncs `a/b`, `a` and their parent. It fails without the call (no directory synced).
  - **Speed:** unchanged: importing 400k nodes with tensors and 400k edges (49 MB) takes 0.31 s with or without the syncs (release, macOS).

**S12. A failed rollback leaves the rolled-back changes live** · `buffer_manager.rs` `rollback_write_tx` · High · Reproduced (crash simulator)
- **Defect:** `rollback_write_tx` took the journal out of the active set, then returned early if `rollback_into` failed. The transaction's dirty frames stayed in the cache, still dirty, and the journal on disk was left without an owner.
- **Effect:** after an I/O error during a rollback, queries saw the rolled-back changes. The next transaction's `ActiveJournal::create` truncated the hot journal, and its commit wrote the rolled-back pages to `.db`. A transaction the caller rolled back became committed. A failure while re-reading pages also skipped the catalog reload, so stale in-memory stats could be saved by the next commit.
- **Found by:** `errors_commit_and_rollback` (error injection on the explicit rollback step).
- **Status: ✅ FIXED.** Decision: poison the handle until reopen.
  - Any error from `rollback_write_tx` poisons the graph. Unpinned frames are dropped, pinned ones marked clean, and `get_page`, `append_page`, `begin_write_tx` and the `Database` read entry points fail with the new `DatabaseError::NeedsRecovery`. The hot journal stays on disk, and reopening recovers from it.
  - **Tests:** `db::sim_fs_tests::failed_rollback_poisons_until_reopen` fails without the poisoning (the query after the failed rollback succeeds and shows the rolled-back changes). `crash_tests::errors_commit_and_rollback` covers every sampled failure point.
  - **Speed:** unchanged (the check is one indexed load under the lock `get_page` already takes).

**S13. Index registration is neither journaled nor durable** · `db.rs` `register_secondary_index`, `unregister_secondary_index` · Medium · Reproduced (crash simulator)
- **Defect:** both took only the write gate, with no transaction, and rewrote the stats pages (which can reallocate continuation pages and the free list) in the buffer pool. The doc comment said "flushes metadata", but nothing was synced.
- **Effect:** an acknowledged registration lived only in the buffer pool. The next transaction's `begin_write_tx` wrote those pages back unjournaled, so a crash there could tear the stats, and any crash before that lost the registration. With 12 registrations followed by an insert, a process crash (`KeepAll`) at the insert's first I/O lost all 12.
- **Status: ✅ FIXED.** Both now run in their own write transaction (`begin_write` … `commit`), as `flush` does since S5. On error the transaction rolls back and reloads the in-memory stats.
  - **Test:** `crash_tests::crash_index_registry` fails without the fix (state 0 after 12 acknowledged registrations).

### 2.2 Catalog & values (`src/catalog/`)

**C1. String store append cursor corrupts data after reopen or rollback** · `strings.rs:93-113` · **High** · Reproduced
- **Defect:** when the last string page is a continuation of a multi-page blob, `scan_last_page_offset` reads payload bytes as LEB128 lengths and stops at the first `0x00`. The next `put_ext_*` then overwrites live data.
- **When it runs:** on every `GraphCatalog::open` and every rollback (`reload_from_catalog`).
- **Repro:** import a 1000-int list, then insert a 300-char string in a new process. Reading the list fails with `Unknown nested value tag: 0x79` (0x79 is `'y'`).
- **Fix:** persist the append offset, or a per-page first-record offset.
- **Test:** `known_bugs_updates/multipage_blob_survives_reopen`.
- **Status: ✅ FIXED.**
  - **Change:** the last string page's next-page slot now stores `STR_CHAIN_END_TAG | append_offset`. Both the runtime writer and the importer write it.
  - **Cursor:** the append cursor is computed lazily on the first write after open or rollback.
  - **Older files** (slot = 0): the cursor is recovered by walking the chain from the first string page.
  - **Tests:** `string_store_append_cursor::*` in `tests/catalog_test.rs`.

**C2. `SET` with the same instant in another form is ignored** · `graph_catalog.rs:2011`, `:2204` · Medium · Reproduced
- **Defect:** the "no change" check uses `DateTime::eq`, which compares only the instant.
- **Example:** `date("2000-01-01")` → `datetime("2000-01-01T00:00:00Z")` reports `properties_set=0` and keeps the old form. Timezone-only changes are also lost.
- **Fix:** compare the encoded records.
- **Test:** `known_bugs_updates/datetime_set_same_instant`.
- **Status: ✅ FIXED.** `set_node_property` and `set_edge_property` now use `Value::storage_eq`, which compares `DateTime::to_u64()` (distinguishing `date`/`datetime`/`time` subkinds and timezone offsets, including inside nested `List` and `Dict` values).
  - **Tests:** `known_bugs_updates/datetime_set_same_instant` and `c2_datetime_set_same_instant_other_form_or_tz` in `tests/known_bugs_test.rs`.

**C3. `Hash` and `Eq` disagree for `Double(-0.0)`** · `value.rs:1056` · Medium · Reproduced
- **Effect:** `0.0 == -0.0`, but the two hash differently, which breaks DISTINCT, GROUP BY and HashJoin.
- **Test:** `c3_value_hash_consistent_with_eq_for_signed_zero`.
- **Status: ✅ FIXED** together with C4: `Hash` canonicalizes `-0.0` to `0.0` (and every NaN to one NaN).

**C4. `impl Eq for Value` despite NaN** · `value.rs:1048` · Medium · Read
- **Effect:** every NaN becomes its own group or key. NaN only comes from parameters or the embedded API.
- **Test:** none (design decision needed).
- **Status: ✅ FIXED.** Decision: IEEE in expressions, grouped in deduplication.
  - `PartialEq`/`Hash` are now hand-written and serve as the grouping equality: same type, all NaNs equal, `-0.0 == 0.0`. So `Eq` holds, and DISTINCT, GROUP BY and UNION give one NaN row or group (DISTINCT over 4 NaN rows used to return 4).
  - MQL `==` (`query_eq`) and `<`/`>` stay IEEE, now also inside lists and dicts.
  - `ORDER BY` and top-k use a new total order, `Value::sort_cmp`, which sorts NaN after all numbers and before Bool. Before, NaN compared "equal to everything", which is not a valid sort order.
  - Hash-join keys follow `==`, so a NaN key matches nothing, like null.
  - No measurable cost: DISTINCT and GROUP BY over 2M Doubles run at the same speed (release build).
  - Tests: `c4_nan_grouping_equality_and_sort_order` and `c4_nan_in_queries` (NaN stored via `$param`; DISTINCT, GROUP BY, ORDER BY ASC/DESC, top-k, `==`).

**C5. `partial_cmp(Int(1), Double(1.0)) == Equal` but `==` is false** · `value.rs:1093` · Low/Medium · Read
- **Effect:** sort-based and hash-based operators disagree, so results depend on the chosen plan. The `as f64` cast also loses precision above 2^53.
- **Test:** none (design decision).
- **Status: ✅ FIXED** in `8cf26b6`: `==` compares numbers by value, consistent with ordering, and Int vs Double is exact (`catalog/numeric.rs`).

**C6. Inline strings lose trailing NUL bytes** · `value.rs:647-660`, `node_name.rs:145-157` · Low · Reproduced
- **Effect:** `"a\0"` decodes as `"a"`, and node names that differ only by trailing NULs collide.
- **Test:** `c6_inline_string_with_trailing_nul_round_trips`.
- **Status: ✅ FIXED.** Strings are now exact.
  - A string is stored inline only if it is ≤ 8 bytes and doesn't end in U+0000 (`Value::str_fits_inline`). Other short strings go to the external store, the same as long ones. This applies to values and node names, for import, runtime writes and lookups.
  - Both lexers stop dropping trailing NULs, so `"a\0"` != `"a"` everywhere.
  - No format change: inline values written before were already NUL-free, and short external strings decode with the existing code.
  - String range pushdown: a bound ending in NUL keeps its zero-padded inline value for `<`, and uses its padded 2-byte prefix as the upper end of the external-string range.
  - Tests: `c6_trailing_nul_strings_are_distinct_values` (params, equality, NUL-ending range bounds checked with a mutation, reopen) and the `known_bugs_import/escape_trailing_nul*` fixtures, rewritten for the new rule plus an `errors/` case.

**C7. `Node`/`Edge`/`Label`/`Key` encoded with the `Integer` tag** · `value.rs:553-568` · Low · Read
- **Effect:** stored values decode as `Int`, which also causes needless rewrites in `set_*_property`.
- **Reproduced:** `SET ?a.ref = ?b` stores the node, `RETURN ?a.ref` gives `1`, and `WHERE ?a.ref == ?b` matches nothing. References nested in a list already kept their type.
- **Status: ✅ FIXED.** New disk tags `Node`, `Edge`, `Label` and `Key` (16–19) store the id big-endian, so records sort by id, and decode to the same variant (graph 0, as nested references already did). Range plans rank them between strings and lists, like `Value::type_order`, so `>= number` and `> string` scans also cover them. Values stored earlier with the `Integer` tag cannot be told apart from integers and still read back as `Int`. A database holding a new reference cannot be read by an older build (unknown tag).
  - **Tests:** `c7_graph_references_round_trip_as_themselves` (before and after reopening) and `c7_reference_records` in `tests/catalog_test.rs`; `rank_constants_match_value`; the range-tag expectations in `other_type_ranges_cover_types_beyond_the_bound` and `test_explain_range_pushdown_covers_other_types` now end at `Key`.

**C8. Nested `-0.0` not canonicalized** · `value.rs:754-757` · Low · Read
- **Effect:** `[0.0]` and `[-0.0]` produce different blobs, so lookups miss.
- **Status: ✅ FIXED.** `encode_nested_value` writes a `Double` canonically: `-0.0` as `+0.0` and any NaN as the one quiet NaN, matching `Eq`/`Hash` (nested tensors already canonicalized zeros). Blobs stored earlier keep their bytes. Test: `c8_equal_lists_encode_identically` (flat and nested lists).
- **Reach before the fix:** limited. Queries already treat them as one value (`Hash`/`Eq` canonicalize nested zeros; `DISTINCT` over `[0.0]` and `[-0.0]` gives one row). Only the stored blobs differ, and no query reaches a lookup by list value today: inline property maps reject lists, and `WHERE` equality pushdown skips them.

**C9. `BinaryDecoder::read_string` `pos + len` overflow** · `value.rs:886/892` · Low · Possible
- **Reach:** corrupted data only. Fix with `checked_add`.
- **Status: ✅ FIXED.** `read_string` and `read_exact` compare against the bytes left (`len > bytes.len() - pos`), which cannot overflow. Before, a length near `usize::MAX` panicked with an overflow in debug builds and wrapped past the check in release, where the slice then panicked. Test: `c9_huge_nested_string_length_is_an_error`.

**C10. An empty blob is indistinguishable from end-of-data** · `strings.rs:104` · Low · Possible
- **Reach:** only via public `put_ext_bytes(&[])`.
- **Effect, more precisely:** an empty blob's length prefix is a single `0x00`. The chain scan that recovers the append position (`scan_chain`, used for databases from builds before the chain-end tag) takes it for the end of the data, so the next append would overwrite it and everything after it on that page.
- **Status: ✅ FIXED.** `StringManager::put_bytes` refuses an empty blob with an error; no value encodes to zero external bytes. Test: `c10_empty_blob_is_refused`.

### 2.3 Bulk import (`src/catalog/import/`)

**I1. Repeated properties on one entity are all stored** · `importer.rs:1409-1422`, `:1278-1285` · **High** · Reproduced
- **Defect:** dedup only removes byte-identical tuples, while the runtime `set_property` replaces the old value.
- **Example:** `DP1 :DupProp k:1` followed by `DP1 k:2`. Then `MATCH (?a {k: 2}) RETURN ?a.k` returns `1`, and `WHERE ?a.k == 2` returns nothing.
- **Also affects:** single-line repeats (`m:1 m:2`) and edges (`w:1 w:2`). It also feeds T2.
- **Tests:** `known_bugs_import/dup_node_property_across_lines`, `dup_node_property_same_line`, `dup_node_property_filter`, `dup_edge_property`.
- **Status: ✅ FIXED (last value wins, like runtime `SET`).**
  - **Sort:** `node_key_value` is sorted stably on the 10-byte `(Node, Key)` prefix only. Every radix scatter pass was already stable; small buckets now use a stable prefix sort, and the external merge breaks ties by run order. A keep-last pass then drops older tuples.
  - **Edges:** the per-line buffer keeps the last value per key.
  - **Cost:** no extra memory or passes. On 1.5M nodes / 4.65M node properties the whole import takes the same time (≈1.01 s), and the `node_key_value` sort goes from 47 ms to 56 ms.
  - **Tests:** `repeated_properties_last_value_wins::*` in `tests/bulk_import_test.rs`.

**I2. Header counters counted before dedup** · `importer.rs:1308,1323,1409` → `:1798` · Medium · Reproduced
- **Example:** `A :P :P` + `A :P` counts 3 label tuples, so `stats().node_label_count` is 24 instead of 22.
- **Test:** `i2_import_header_counts_ignore_duplicate_tuples`.
- **Status: ✅ FIXED.** Header and summary counters are taken from the vectors after dedup.

**I3. Label or key name over ~4 KB panics** · `importer.rs:1818-1834` · Medium · Reproduced
- **Defect:** slice index out of range, and the length is silently truncated by `as u16`.
- **Test:** `i3_import_long_label_name_does_not_panic`.
- **Status: ✅ FIXED.** Label and key names are limited to 255 UTF-8 bytes (`MAX_NAME_BYTES`). On import a longer name is a line warning, following the usual malformed-line rule. At runtime `get_or_create_label_id` / `get_or_create_key_id` return a `SchemaError` before touching the in-memory catalog. Before this, a name too big for a catalog page was added to the in-memory catalog before the save failed. Test: `i3_label_and_key_names_are_limited_to_255_bytes`.

**I4. One invalid UTF-8 byte aborts the whole import** · `importer.rs:474` · Medium · Reproduced
- **Effect:** the error has no line number and the line is not skipped, unlike other parse errors.
- **Test:** `i4_import_invalid_utf8_line_is_skipped_not_fatal`.
- **Status: ✅ FIXED.** The streaming import reads raw bytes and validates each chunk once. A line with invalid UTF-8 is a warning (`Line N: Invalid UTF-8 at byte K of the line; line skipped`) and only that line is skipped. Lines are split on `\n` only, which never occurs inside a multi-byte sequence, so the result does not depend on the chunk size. Import speed is unchanged (2M nodes + 2M edges, release build). Test: `i4_invalid_utf8_lines_are_warned_and_skipped`.

**I5. A malformed tensor literal aborts the whole import** · `importer.rs:1467-1476, 1515, 1710` · Medium · Reproduced
- **Effect:** other bad values become per-line warnings, but a bad tensor stops everything.
- **Test:** `i5_import_malformed_tensor_is_line_error_not_fatal`.
- **Status: ✅ FIXED.** A malformed tensor literal is now a line warning. So are the three tensor schema conflicts: a type or dimension mismatch with the key's first tensor, a tensor on a non-tensor key, and a non-tensor value on a tensor key. In each case the rest of the line is skipped, the same as other bad values. The schema rules themselves are unchanged. `tensor_test` checks the warnings, line numbers and what is kept.

**I6. Stale journal and tensor sidecars survive a re-import** · `importer.rs:327-342` · Medium · Reproduced
- **Defect:** `init_db_writer` truncates `graph.db` but leaves `graph.db-journal` and the `tensor_k*` files.
- **Effect:** the first open replays the old journal over the new import (labels come back wrong).
- **Related:** a failed import leaves a zeroed page 0 behind.
- **Original test:** `i6_reimport_ignores_stale_journal` (replaced; see status).
- **Status: ✅ FIXED.** Importing into an existing database is now rejected (`ImportTargetExists`), whether the sign is a non-empty `graph.db`, a journal or tensor sidecars, and nothing is touched. The target is OS-locked during the import. A failed import removes what it wrote, so the zeroed page 0 is gone too. `Database::create` applies the same check. Tests: `i6_reimport_into_existing_database_is_rejected`, `i6_import_rejects_leftover_journal_or_tensor_files`, `i6_failed_import_leaves_target_reusable`, `i6_import_refuses_locked_target`.

**I7. Repeated tensor property leaves two ALIVE slots** · `importer.rs:1526-1533` · Low · Reproduced by the reviewer
- **Root cause:** same as I1. Vector search probably returns the entity twice.
- **Status: ✅ FIXED.** Overwritten tensor slots are marked FREE in `.meta` and linked into the key's free list, so later inserts reuse them.

**I8. The `.qm` lexer keeps the backslash of unknown escapes** · `import/lexer.rs:287-292` · Low/Medium · Reproduced
- **Defect:** `"it\'s"` is imported as `it\'s`, while MQL documents `\'` and decodes it to `it's`, so equality never matches.
- **Test:** `known_bugs_import/escape_single_quote`.
- **Status: ✅ FIXED.** Both lexers now share one escape table (`src/catalog/string_escape.rs`).
  - **Decoded:** `\n \t \r \0 \\ \" \'`.
  - **Unknown escapes:** keep the backslash in both. This was `.qm`'s existing behaviour, so already-imported data is unchanged; MQL used to drop the backslash.
  - **Backslash before a line break:** an error in both.
  - **Trailing NULs:** were dropped from every literal to match NUL-padded inline storage; since the C6 fix they are kept (`"a\0"` != `"a"`). `NodeName` display writes NULs as `\0`.
  - **Tests:** `string_escape::tests` (the same table run through both lexers, plus a display round-trip) and `known_bugs_import/escape_{trailing_nul,trailing_nul_name,unknown_kept}`.
  - **Not covered (resolved by C6):** strings from parameters were not normalized. With C6 no normalization is needed: every string is stored exactly.

**I9. A UTF-8 BOM drops the first line** · `import/lexer.rs:176-179` · Low · Reproduced
- **Also:** the warning leaks `PageId { graph_id: 4294967295 … }`.
- **Test:** `i9_import_skips_utf8_bom`.
- **Status: ✅ FIXED.** A UTF-8 BOM at the very start of the input is skipped, for string, file and stdin imports. A BOM anywhere else is still a stray character.
  - Bad node names are now reported as plain line warnings, such as `Line 4: Unexpected character '%' where a node name was expected`. Invisible characters are escaped (`'\u{feff}'`), and the `PageId` prefix is gone.
  - An I/O error while encoding a node name is now fatal instead of being recorded as a line warning.
  - Test: `i9_bom_only_skipped_at_start_and_warnings_are_clean`.

**I10. Numeric literal edge cases** · `import/lexer.rs:369-377` · Low · Read
- **Overflow:** integers past the i64 range are invalid instead of falling back to Double.
- **`1E400`:** becomes `inf`.
- **Leading `+`:** `+5` is rejected.
- **UUID-like tokens:** can lex as `Double(inf)`.
- **Status: ✅ FIXED,** following MQL queries (checked: they reject an out-of-range integer, accept `+5`, and have no exponent syntax).
  - **Overflow:** kept as an error rather than the suggested Double fallback, matching queries and never losing digits silently. The message now says why: `Integer literal '9223372036854775808' is out of range (-9223372036854775808 to 9223372036854775807)` instead of `Invalid number literal`.
  - **`1E400`:** refused (`out of range for a Double`) instead of stored as `inf`. This also covers UUID-like tokens such as `1e999999-...`, whose number part overflowed. Underflow (`1e-400`) still rounds to `0`.
  - **Leading `+`:** accepted before a digit, in property values and lists. Numeric node names stay invalid, with or without a sign.
  - **Test:** `catalog::import::lexer::tests::i10_numeric_literal_edge_cases`; it fails on the old lexer (`+5` lexed as two tokens).

**I11. Strings of 8 bytes or less are zero-padded with no length** · `importer.rs:939-944` · Low · Possible
- **Shared:** same on-disk format as C6.
- **Status: ✅ RESOLVED** by the C6 fix: a string is stored inline only if it is at most 8 bytes and does not end in NUL (`Value::str_fits_inline`), so the zero padding is unambiguous. Strings that end in NUL are stored externally with their length.

### 2.4 Query parser & optimizer (`src/query/parser/`, `src/query/optimizer/`, `src/query/expr/`)

**Q1. Hash-join split inside OPTIONAL and EXISTS ignores outer bindings** · `optimizer/rewriter.rs:45, 445`, `optimizer/mod.rs:932` · **High** · Reproduced
- **Defect:** the right side is planned with `safe_assigned_vars` taken away, so it re-enumerates `?w` and overwrites it.
- **Effect:** OPTIONAL returns 9 rows instead of 3, and EXISTS admits a node with no edge.
- **Tests:** `known_bugs_query/optional_correlated_hash_join`, `exists_correlated_hash_join`.
- **Status: ✅ FIXED.** The build side is now planned with the variables bound before the join, so inside OPTIONAL, EXISTS and NOT EXISTS an outer-bound variable is an input there. Before, it was re-enumerated and overwritten. Outer-bound variables are no longer copied as right-side outputs. Top-level hash joins have nothing bound outside and plan as before.
  - New tests: `not_exists_correlated_hash_join`, `optional_hash_join_one_side_correlated` (and `_swapped`, with the outer variable on the other side of the split), and `exists_hash_join_key_uses_outer_var`. 5 of the 6 Q1 tests fail on the old code; the swapped variant already passed there, since its outer variable lands on the left side, which was always correlated.

**Q2. Range pushdown drops values of other types** · `optimizer/rewriter.rs:308`, `plans/property_range_plan.rs:19` · **High** · Reproduced
- **Defect:** by the type-rank rules in `docs/reference/expressions.md` §8.2, `?x.k > 5` should also match String and Bool values, but the pushed-down range scans only one type family. Decimal values are never scanned at all.
- **Test:** `known_bugs_query/range_pushdown_mixed_types`.
- **Status: ✅ FIXED.** Besides the bound's own family, the range plan now scans whole-type ranges for every type the bound ranks against: higher-ranked types for a lower-only bound, lower-ranked ones for an upper-only bound, and always the hex/UUID/uint64 tags for string bounds. The residual filter stays exact. (Decimal was already covered since `eeec777`.)
  - For a bound node or edge, a single scan spans all the ranges: one seek per row instead of one per range. On 1M edges with a range on the target node, this went from 0.78 s to 0.57 s. Unbound scans run at the same speed.
  - Tests: 10 `known_bugs_query/range_mixed_*` queries (nodes, edges, bound node; numeric, datetime and string bounds), checked against the same comparisons evaluated in `RETURN`. Also `test_explain_range_pushdown_covers_other_types` and unit tests for the type-rank mapping.

**Q3. Hash join drops `null == null` matches** · `rewriter.rs:445`, `executor/binding_iter/hash_join.rs:67` · Medium · Reproduced
- **Test:** `known_bugs_query/hash_join_null_keys`.
- **Status: ✅ FIXED.** Decision: equality joins follow `==`. Hash-join keys now treat null as an ordinary key value, so the result no longer depends on whether the optimizer picks a hash join. NaN keys still match nothing (C4).
  - The two `join_test` tests that asserted "Null == Null must NOT match" are updated, and the direct test also checks NaN rows in all four join modes.
  - New tests: `known_bugs_query/hash_join_null_keys_two_keys` (two keys, partly null) and `q3_hash_join_keys_follow_query_equality` (null and cross-type numbers match, NaN doesn't; the plan is a HashJoin).
  - **Numeric keys (same fix):** the old canonical key (one representative per `==` class) cannot work above ~4.5e11, where `==` between Decimal and Double is not transitive. One Double equals two adjacent Decimals, so the join returned neither pair. Now every number hashes as its nearest `f64`, which all `==`-equal numbers share, and each bucket candidate is confirmed with `==`. `canonical_numeric_key` is removed.
  - **`Decimal::to_f64` is now correctly rounded.** It divided the already-rounded unit count, so above 2^53 units (~9e11) it could be one ulp off: `237446527811843.0 == decimal("237446527811843")` was false although both equal the `Int`. Integral Decimals now convert exactly like the equal `Int`, which the coarse key relies on.
  - **Tests:** `known_bugs_query/hash_join_numeric_keys` (2 of its 5 pairs missing on the old code; matches row-by-row `==`) and the `decimal::to_f64_is_correctly_rounded` unit test, against the correctly rounded string parse.
  - **Speed (300k × 300k, release):** numeric keys unchanged (0.37 s); string keys about 4% slower (0.41 → 0.43 s), from the `==` check per candidate.

**Q4. DISTINCT + ORDER BY + huge LIMIT aborts the process (new in `dfc6fc1`)** · `rewriter.rs:177` → `top_k.rs:205` · **High** · Reproduced
- **Defect:** `Vec::with_capacity(offset + limit)` has no cap, unlike the non-distinct path, which caps at 1024.
- **Test:** `known_bugs_query/distinct_order_huge_limit.ordered`.
- **Status: ✅ FIXED.** The DISTINCT heap reserves `min(keep, 1024)` like the other top-k paths and grows with the rows kept. All other allocations sized by a query value were already capped.
  - **Tests:** also `distinct_order_huge_offset.ordered` and `distinct_order_huge_limit_offset.ordered`.

**Q5. Variable first used in an expression, then bound by MATCH, panics** · `parser/expr_parser.rs`, `parser/mod.rs:1790` · High · Reproduced
- **Defect:** the variable is created with type `Unassigned`, which has size 0.
- **Effect:** `range end index 12 out of range` at `binding_id.rs:79`.
- **Test:** `known_bugs_query/var_used_before_match`.
- **Status: ✅ FIXED.**
  - **Var upgrade & AST sync:** `VarManager::get_or_create_var` now upgrades `Unassigned`/`Variant` (size 0) variables in place when a later pattern requires a `BindingId` slot (`Node`, `Edge`, `Label`, etc.), allocating a fresh `binding_id_pos` (and reserves a wide enough slot if an existing concrete slot is narrower). `Op::refresh_vars` then updates every embedded `Var` copy across the AST before `RETURN *` star-projection and at the end of `QueryParser::parse()`.
  - **Nested-loop value isolation:** `IndexNestedLoopJoin` now clears `rhs`-only variables that `lhs` referenced before `rhs` ran back to `Value::Null` before advancing `lhs` (empty list / zero overhead for normal queries), and `IndexLeftOuterJoin` restores its already-cloned `saved_left` binding before advancing `left`. Without this, `WHERE ?b IS NULL MATCH (?b :Dist)` would leak row 1's `?b` into row 2 and return 4 rows instead of 16.
  - **Tests:** `known_bugs_query/var_used_before_match` and `q5_var_used_before_match_variants` in `tests/known_bugs_test.rs` (covering `WHERE`/`LET` before `MATCH`, shifted `binding_id_pos`, `RETURN *`, `OPTIONAL`, pre-`MATCH` property reads, and edge/label vars).

**Q6. RETURN aliases overwrite pattern variables** · `parser/mod.rs` `parse_return_items` (~2457) · Medium · Reproduced
- **Example:** `RETURN ?y AS ?x, ?x AS ?y` returns `AY1,AY1`.
- **Test:** `known_bugs_query/return_alias_swap`.
- **Status: ✅ FIXED.** `RETURN … AS ?name` now allocates a fresh output `Var` (`create_var`), so aliases never overwrite pattern variables or collide on duplicate alias names; `substitute_return_aliases` matches by variable name so `HAVING`/`ORDER BY` references to `RETURN` aliases still resolve.
  - **Tests:** `known_bugs_query/return_alias_swap` and `q6_return_alias_swap_and_duplicate_aliases` in `tests/known_bugs_test.rs`.

**Q7. `-<digit>` is always lexed as a negative literal** · `parser/lexer.rs:383` · Medium · Reproduced
- **Example:** `?x.v-1` fails with `Unexpected trailing token Integer(-1)`.
- **Test:** `known_bugs_query/subtraction_without_spaces`.
- **Status: ✅ FIXED.** `-` (when not `-[` or `->`) always lexes as `TokenKind::Minus`, and unary `-` folds directly into negative `Int`/`Double` literals in `ExprParser` (preserving range/equality pushdown) while `TokenKind::IntMinMagnitude` keeps `-9223372036854775808` (`i64::MIN`) valid and bare `9223372036854775808` an out-of-range error. Inline properties, `DECIMAL(-...)`, and numeric options also accept unary `-`.
  - **Tests:** `known_bugs_query/subtraction_without_spaces` and `q7_subtraction_without_spaces_and_negative_literals` in `tests/known_bugs_test.rs`.

**Q8. Integer arithmetic overflow** · `expr/mod.rs:626` (Add), `:652` (Sub / unary minus) · Medium · Reproduced
- **Effect:** panics in debug builds and wraps silently in release.
- **Test:** `known_bugs_query/int_add_overflow`.
- **Status: ✅ FIXED.** `+` and `-` use `checked_add` / `checked_sub` and promote to Double on overflow, like `*` and `SUM`. Unary minus is lowered to `0 - x`, so it is covered too.
  - **Tests:** `known_bugs_query/int_add_overflow` and `expressions/arithmetic/add_sub_overflow`.

**Q9. Large integers vs a Double bound in range pushdown** · `plans/property_range_plan.rs:268` · Low · Reproduced
- **Defect:** the index range uses `ceil(d)`, but the filter compares via `i as f64`.
- **Test:** `known_bugs_query/bigint_vs_double_bound`.
- **Status: ✅ FIXED.** Int vs Double comparison is now exact (`catalog/numeric.rs`), which matches the `ceil(d)` index bound. `9007199254740995 >= 9007199254740996.0` is false, so the expected result is now empty.

### 2.5 Query executor (`src/query/executor/`)

**E1. `SET` on edges removed by `DETACH DELETE` in the same statement** · `update.rs:373-397` · High · Reproduced
- **Defect:** incident edges are never added to `deleted_edges_in_stmt`.
- **Effect:** `properties_set=3`, and orphan `edge_key_value` entries and key stats point at deleted edges.
- **Test:** `e1_set_on_edges_removed_by_detach_delete_is_skipped`.
- **Status: ✅ FIXED.**
  - **Executor:** `DeleteNodeOutcome::deleted_edge_ids` lists the edges a `DETACH DELETE` removed. They are added to `deleted_edges_in_stmt`, so a later `SET`/`REMOVE` on them in the same statement is skipped.
  - **Catalog guard:** `set_*_property`, `remove_*_property`, `add_node_label` and `remove_node_label` now return `EntityNotFound` for a node or edge that does not exist, so stale IDs from any caller cannot write orphan records.
  - **Guard cost:** O(1) while the graph has never had a deletion (`deleted_* == 0`: every ID below the count exists). Otherwise it does a `first_in_range` point probe. Measured on 300k nodes: <1% before any deletion; after one, +24% bulk SET property, +54% SET label, +25% REMOVE. Accepted for now; an in-memory deleted-ID set would make it O(1) in all cases.
  - **Tests:** `update_test::test_set_and_remove_on_edges_removed_by_detach_delete_are_skipped` and `test_catalog_mutations_on_deleted_entities_return_entity_not_found`.

**E2. `INSERT` resurrects a node deleted in the same statement** · `update.rs:600-603` · High · Reproduced
- **Defect:** the `Var` branch skips the `deleted_nodes_in_stmt` check.
- **Effect:** `MATCH (?a :Zombie)` returns `Node(4)`, which has no name.
- **Test:** `e2_insert_does_not_resurrect_node_deleted_in_same_statement`.
- **Status: ✅ FIXED.** `INSERT` through a variable bound to a node deleted earlier in the statement now fails with "INSERT target ?a refers to node … deleted earlier in this statement", and the statement rolls back. This covers node patterns and edge endpoints. Re-creating a node by name (`INSERT (H …)`) is still allowed.
  - **Test:** `update_test::test_insert_onto_node_deleted_in_same_statement_errors_and_rolls_back`.

**E3. Tensor top-k fast path drops NULL distances** · `binding_iter/tensor_top_k_scan.rs:200-218, 297` · Medium · Reproduced
- **Effect:** results depend on whether LIMIT is present (without LIMIT, NULL sorts first). A dim/dtype mismatch or a zero-norm query returns 0 rows.
- **Test:** `known_bugs_query/tensor_topk_null_distance.ordered`.
- **Status: ✅ FIXED.** `TensorTopKScan` now preserves NULL-distance candidates (missing tensor property, zero-norm vector under cosine, or invalid/mismatched/zero-norm query tensor), ordering NULLs last (in both `ASC` and `DESC`, like `ORDER BY`) to match the exact prefix of no-`LIMIT` `ORDER BY`. `integration_tests/tensors/results/cosine_top_k.ordered.csv` and `tests/tensor_test.rs` (which previously asserted the old fast-path omission of the zero-norm article) were updated to match `ORDER BY` semantics.
  - **Tests:** `known_bugs_query/tensor_topk_null_distance.ordered` and `e3_tensor_top_k_preserves_null_distances` in `tests/known_bugs_test.rs`.

**E4. `OrderedPropertyScan::explain()` hides its runtime fallback** · `ordered_property_scan.rs:360-373` · Low/Medium · Reproduced by the reviewer
- **Effect:** EXPLAIN ANALYZE shows the wrong plan shape and timings.
- **Reproduced:** with `Int` and `Double` values on one key, `EXPLAIN ANALYZE ... ORDER BY ?p.age LIMIT 3` over 2000 nodes showed a lone `OrderedPropertyScan` with 5 ms of self time; a full `TopK` over all 2000 rows had actually run inside it.
- **Status: ✅ FIXED.** The fallback is wrapped for profiling like every other operator and always shown as the scan's child. The scan records which path `begin()` took: plain `EXPLAIN` says `fallback if the index order cannot be used`; `EXPLAIN ANALYZE` says `used: index order` (the fallback then shows `begin=0`) or `used: fallback (<reason>)`, with reasons `ASC with nodes missing the key`, `no LIMIT with selective labels`, `no values for the key`, `values of mixed or unordered types` and `NaN values`. The fallback's time is now its own, not the scan's.
  - **Test:** `test_explain_analyze_shows_ordered_scan_fallback` in `tests/explain_test.rs` (mixed types fall back, homogeneous ints use the index, plain EXPLAIN shows the shape without stats). It fails on the old code (no `TopK` child).

**E5. Operators don't check for cancellation in `next()`** · `filter.rs:37`, `binding_id_iter/index_scan.rs:67`, DistinctHash, Slice, BGPIter · Low/Medium · Read
- **Effect:** a selective scan can't be cancelled until it finishes.
- **Status: ✅ FIXED.** Added `ctx.check_interrupted()?` inside `next()` loops of `Filter`, `DistinctHash`, `Slice`, `BGPIter`, `IndexNestedLoopJoin`, `IndexScan`, `NodeScan`, `IndexNestedLoopJoinId`, and `UnionBindingIdIter`.
  - **Test:** `e5_operators_cancel_mid_scan` in `tests/known_bugs_test.rs`.

**E6. `partial_cmp(...).unwrap_or(Equal)` with NaN is not a total order** · `order_by.rs:74, 250`, `top_k.rs` · Low · Possible
- **Effect:** since Rust 1.81 the sort may panic. Only reachable through parameters or the API.
- **Status: ✅ RESOLVED** by the C3/C4 fix: ORDER BY and top-k sort with `Value::sort_cmp`, a total order (NaN after numbers), so no `partial_cmp(...).unwrap_or(Equal)` sort is left.

**E7. HashJoin key canonicalization disagrees with filter equality above 2^53** · `hash_join.rs:62-80` · Low · Possible
- **Status: ✅ FIXED** in `8cf26b6`: keys use `canonical_numeric_key`, which matches the exact `==`. Remaining gap: non-integral Doubles above ~4.5e11 match no Decimal key.
  - **Gap closed with Q3:** the canonical key is gone. The table hashes every number as its nearest `f64` and confirms each bucket candidate with `==`, so the join returns exactly the `==` pairs, even where `==` is not transitive.

### 2.6 Search, tensors & CLI (`src/storage/text_search/`, `sparse_search/`, `tensor_store.rs`, `cli/line_editor.rs`)

**T1. Tensor rollback corrupts the free list** · `tensor_store.rs:311-331` (reuse), `:413-438` (rollback) · **High** · Reproduced
- **Defect:** the reused slot's old meta is not saved to `meta_undo`.
- **Effect:** after a rollback, the scan returns phantom entity 99. The next `put_tensor` reads garbage as the next-free pointer, and for norm = 1.0 it overwrites live slot 0.
- **Test:** `t1_tensor_rollback_restores_reused_free_slot`.
- **Status: ✅ FIXED.**
  - **Change:** inside a write transaction, a reused free slot's ALIVE `.meta` record is kept in memory (`pending_alive`). Scans and `distance_to_slot` read it from there, and it is written in `prepare_commit` with an undo snapshot.
  - **Effect:** the committed free-list record stays on disk until commit, so rollback and crash recovery both see an intact free list.
  - **New check:** popping a free-list slot that isn't marked FREE is now reported as corruption.
  - **Tests:** `reused_free_slot_transactions::*` in `tests/tensor_test.rs`.

**T9. Tensor `.meta` changes are made durable before the `.db` commit** · `tensor_store.rs` `prepare_commit` · **High** · Reproduced (crash simulator)
- **Defect:** at commit, `prepare_commit` wrote the `.meta` records of freed and reused slots and synced them, before the `.db` journal was even synced, and kept their undo only in memory. An in-memory rollback (`rollback_to`) wrote the undo back without syncing it.
- **Effect:** a crash between that sync and the `.db` commit point left `.meta` ahead of the database: a slot the rolled-back database still references marked FREE (vector scans skip the entity, and the slot can be handed out again), and a committed free chain passing through records now ALIVE. Even a process crash (`KeepAll`) was enough. After an I/O error and an in-memory rollback, a power loss brought the FREE records back.
- **Found by:** `crash_tests::crash_tensors`, at the first crash point after the `.meta` sync, once `check_integrity` checked tensor slots.
- **Status: ✅ FIXED.** Decision: undo in the `.db` journal.
  - **Journal:** a new sidecar record kind (version 2 format; version 1 journals are still recovered) holds a sidecar byte range's before-image or a sidecar's committed length. Recovery restores and truncates the sidecars, and syncs them, before deleting the journal.
  - **Commit:** `prepare_commit` only plans the `.meta` writes and logs their undo. `apply_commit` writes and syncs them through the new `BufferManager::commit_write_tx_with` hook, after the journal and `.db` are synced and before the commit point. `Database` and the CLI's update path both use it.
  - **Tests:** `crash_tensors` and `errors_tensors` (new keys, replacements, reuse of committed free slots, a rolled-back transaction, edge tensors) fail before the fix and pass now. `storage::journal::tests::recovery_restores_sidecars` and `version_1_journal_is_recovered` cover the journal.
  - **Speed:** plain commits unchanged; 500 commits that each replace a tensor take 9.4–9.6 s against 9.2–9.3 s (release, macOS), from the extra journal records.

**T2. Document-frequency drift on removal** · `sparse_search/bm25.rs:593-600`, `text_search/index.rs:246-252` · Medium · Read
- **Defect:** df is decremented before checking that a posting was actually removed. `set_node_property` reports only the first old value of a multi-valued key, and multi-valued keys exist because of I1.
- **Effect:** stale postings and wrong IDF.
- **Status: ✅ FIXED.** Invariant: df (the trie `doc_count`) equals the number of postings for the term, in both the BM25 and the text index.
  - **Removal:** the posting is deleted first, and df is decremented only if it was really there. `PagedTrie::remove_posting_with` does this in one trie walk; the first version used two walks, which made indexed `SET` 27% slower.
  - **Insert:** if the posting already exists, the increment is undone. This happens when two values of one entity give the same posting.
  - **Bulk build:** duplicate postings are dropped together with their df counts. Before, they were loaded into the B+tree twice and counted twice.
  - **Repeated values:** `SET` and `REMOVE` now send one `*PropertyRemoved` event per stored value past the first, so indexes drop all of them. Repeated values exist only in databases imported before I1 was fixed.
  - New `doc_frequency` accessor on `Bm25Index` and `TextIndex`.
  - **Test:** `known_bugs_test::t2_text_index_doc_counts_stay_exact`. On the old code, df for "apple" is 4 instead of 3 right after the build.
  - **Speed (release):** BM25 build of 200k documents unchanged (1.14 s). 50k `SET`s on a key with both indexes unchanged (about 1.3 s).

**T3. NFD and NFC forms normalize differently** · `text_search/normalize.rs:208-218` · Low/Medium · Read
- **Examples:** precomposed `ǹ`, `ẃ`, `ḱ` and polytonic Greek keep their accents, while the decomposed forms lose them.
- **Status: ✅ FIXED.** `nfkdCasefold` now looks precomposed letters up in a generated table, `src/storage/text_search/normalize_table.rs` (818 entries, from `scripts/gen_normalize_table.py` with Python's `unicodedata`). It covers Latin (`U+00C0`–`U+024F`, `U+1E00`–`U+1EFF`), Greek (`U+0370`–`U+03FF`, `U+1F00`–`U+1FFF`) and Cyrillic (`U+0400`–`U+04FF`). Ligatures fold by hand (`æ`→`ae`, `ß`→`ss`, `œ`→`oe`, `ø`→`o`), and `ñ` is kept.
  - **Checked:** all 790 NFC/NFD letter pairs in those ranges normalize the same (a one-off exhaustive check).
  - **Tests:** `t3_precomposed_and_decomposed_forms_match` and `t3_table_is_sorted_and_mark_free` in `normalize.rs`.
  - **Existing indexes:** terms indexed with the old folding are not rewritten; drop and recreate the index to pick up the change.

**T4. Stopwords not removed with `normalize: identity`** · `bm25.rs:504`, `stopwords.rs:45-49` · Low · Read
- **Status: ✅ FIXED.** The stopword lists are folded, so an `identity` token (`The`) never matched them. `Bm25Config::is_stopword` folds the token with `nfkdCasefold` for the check only; indexed terms keep their exact form.
  - **Test:** `t4_identity_index_removes_stopwords` in `tests/bm25_hybrid_test.rs`.

**T5. NaN or +inf scores pin the dot-product top-k** · `hybrid_search_scan.rs:45-53`, `tensor_store.rs:169-177` · Low · Possible
- **When:** huge f64 vectors overflow.
- **Status: ✅ FIXED.** Tensor values are finite, so NaN only comes from overflow (`inf - inf`), and `total_cmp` ranked it above +inf. A NaN dot product is now a null score (`compute_metric_*`, `eval_tensor_distance`): the top-k scans skip it like a zero-vector cosine, and the expression returns `NULL`. `±inf` keeps its place, since it is a real extreme. The distances cannot be NaN (sums of non-negative terms; cosine refuses a non-finite norm product).
  - **Test:** `t5_nan_dot_product_does_not_pin_the_top_k` in `tests/tensor_test.rs` (top-k scan and plain `ORDER BY`).

**T6. Linear fusion is asymmetric** · `hybrid_search_scan.rs:384-392`, `sparse_search/hybrid.rs:83-108` · Low · Read (design)
- **Effect:** the lowest BM25 hit scores 0, and dense-only hits never get a BM25 score.
- **Status: ✅ FIXED.**
  - **Scaling:** linear fusion divides BM25 scores by their maximum instead of min-max. BM25 has a natural zero (no match), so the lowest hit keeps a positive weight. Dense similarities stay min-max.
  - **Backfill:** dense-only hits get their exact BM25 score from the new `Bm25Index::score_entities` (one postings probe per query term and entity), mirroring the dense backfill. It is used by Linear and DBSF; RRF is rank-based and unchanged.
  - **Tests:** `t6_linear_fusion_is_symmetric` in `sparse_search/hybrid.rs`; `t6_score_entities_matches_search` in `tests/bm25_hybrid_test.rs` (backfilled scores equal `search_top_k` scores).

**T7. BM25 without LIMIT is not cancellable** · `sparse_search/cursor.rs:364-428`, `bm25_search_scan.rs:281` · Low · Read
- **Status: ✅ FIXED.** Added `maxscore_top_k_with_cancel` (checking cancellation on every candidate in both the MaxScore loop and `selective_seek_top_k`) and `Bm25Index::search_top_k_with_cancel`, wired `ctx.interruption_requested` from `Bm25SearchScan` (including label filter collection) and `HybridSearchScan`, while keeping the existing `maxscore_top_k` / `search_top_k` APIs intact.
  - **Test:** `t7_bm25_search_cancels_mid_scan` in `tests/known_bugs_test.rs`.

**T8. Line editor uses char count instead of display width** · `cli/line_editor.rs:1854-1905, 1970` · Low · Read
- **Effect:** CJK, emoji, combining marks and ANSI prompts lay out wrongly.
- **Also:** macOS has no interactive editor at all (`cli/query.rs:492` is Linux/Windows only).
- **Status: ✅ FIXED.** The layout now works in display columns. `char_width` gives 0 for combining marks, zero-width and control characters, 2 for CJK, fullwidth and emoji, else 1 (range tables, no new dependency). `display_width` also skips ANSI CSI and OSC sequences, for colored prompts. `compute_layout` walks each line as the terminal does, so a wide character that does not fit in the last column moves to the next row. The continuation prompt is sized by display width too.
  - **macOS:** already fixed by `c949f53` (interactive editor on macOS).
  - **Limit:** the cursor still moves one `char` at a time, so it can stop between a letter and its combining mark (it shows on the same column).
  - **Tests:** `t8_display_width` and `t8_layout_uses_display_columns` in `cli/line_editor.rs`.

---

## 3. Verified correct (no action needed)

Each of these was checked against a brute-force implementation or by targeted tests:

- **Leapfrog triejoin (`15c999b`):** 14 patterns (triangles, 4-cycles, self-loops, labels, correlated input, OPTIONAL) on a random 300-node / 5000-edge graph matched brute-force counts.
- **ORDER BY / TopK / OrderedPropertyScan (`dfc6fc1`):** Int, Double and String keys, ASC and DESC, many LIMIT/OFFSET combinations, multi-key ordering, and DISTINCT all matched. Q4 is the exception.
- **BM25:** the IDF, avgdl and k1/b handling are correct. The MaxScore upper bound is valid, and 20,000 random cases matched brute force, including the label-filter path.
- **Search plumbing:** posting cursor seek at range end, RRF ranks, min-max and DBSF normalization guards, zero-vector cosine handling, trie UTF-8 handling, and heap tie-breaks are all correct.
- **Import pipeline:** the external sort (run boundaries, last partial run, cross-run dedup, multi-pass merge), the parallel radix sort, chunking, and the ext2id key format are correct.
- **Parser and executor basics:** Pratt precedence, DateTime and String range bounds, inclusive/exclusive bound merging, aggregates (empty groups, `COUNT(*)` vs `COUNT(expr)`), and BFS shortest paths are correct.

---

## 4. Optimization opportunities

### 4.1 High impact

| Area | Location | Opportunity |
| :--- | :--- | :--- |
| Optimizer | `join_order/leapfrog_optimizer.rs:106` | `try_build` returns `None` whenever a range is pushed down, so `MATCH (?a)-[:E]->(?b) WHERE ?a.k > 5` falls back to greedy nested loops. Plan the range as a leapfrog participant, or as a post-filter. |
| Optimizer | `plans/node_property_plan.rs:58` vs `property_range_plan.rs:513`; `plans/edge_plan.rs:57-86` | Equality is costed at `count/3`, less selective than a range (`0.25`/`0.4`). An edge from a bound endpoint is estimated at `E/2` instead of `E/N`. Both lead to poor join orders. |
| Buffer pool | `buffer_manager.rs:488-533` | `get_page` takes the global mutex even on hits and does the 4 KB `pread` while holding it, which serializes readers. Use a sharded table, an atomic pin on hit, and I/O outside the lock. |
| Executor | `binding_iter/assign_properties.rs:50-56` | Every row resolves `get_key_id(&name)` (lock + String hash), clones the Value, and walks the B+Tree from the root. Resolve `KeyId`s in `begin()` and reuse cursors. |
| Executor | `hash_join.rs:131-163`; `group_by.rs:246,305`; `distinct_hash.rs` | HashJoin clones whole match lists and rows per probe; GROUP BY and DISTINCT allocate a key Vec per row. Use an arena with index lists, borrowed-key lookups, and a faster hasher (Fx/ahash). Expect ~2x. |
| Commit path | `buffer_manager.rs:661-704`, `:449` | Each commit scans every frame twice. Keep a per-graph dirty list, sort it, and coalesce writes with `pwritev`. |
| Import | `importer.rs:620, 753, 771` | Three of the 14 sorts are full re-sorts that could be one counting pass on label id from the previous order. |
| Import | `cli/import.rs:71`; `disk_vector.rs:333,346` | The CLI never sets `temp_dir`, so everything stays in RAM. Each sort also allocates a full-size `aux` buffer. Expose `--temp-dir`/`--mem-limit` and reuse `aux`. |
| Search | `sparse_search/bm25.rs:279-281` | `bulk_build` inserts into the trie once per (doc, term). Count df in memory, then insert each term once. Several times faster builds. |

### 4.2 Medium impact

- **Page writes** (`page.rs:76-80`): every `PageGuard::write()` locks the `journals` mutex and does a HashMap + HashSet lookup. A per-frame "journaled in this tx" epoch flag would make only the first write per transaction slow.
- **Leaf insert/delete** (`leaf.rs:792/821`):
  - They take the write lock before checking for no-ops, so idempotent inserts dirty and journal the page.
  - `:861-865` and `:800-804` shift records one at a time instead of with one `copy_within`.
  - `search_index` decodes a full record per probe.
- **Journal** (`journal.rs:134-137`, `:195`):
  - Each before-image costs two unbuffered syscalls.
  - Recovery loads the whole journal into memory (also fixes S8).
- **Mutation events** (`graph_catalog.rs:1377`): each mutation builds an event (String + 2 Value clones) even when no index hooks are attached. Check `is_empty()` first.
- **Stats persistence** (`graph_catalog.rs:400-433`, `:459-492`): every new label or key name re-serializes all stats pages, O(n²) for wide schemas. Persist once at commit.
- **Ext value cache** (`value.rs:661-671`, `strings.rs:140`): external blobs are immutable and deduplicated. An offset → `Arc<str>`/`Value` LRU would make repeated decodes nearly free.
- **Ext value lookup** (`strings.rs:149/158`, `:207-247`):
  - `get_bytes` takes the first page's lock twice.
  - `find_bytes_offset` copies each whole candidate before comparing.
- **Property reads** (`graph_catalog.rs:1604-1642`): reading properties and labels takes a stats lock and clones a String per record.
- **No-change check** (`graph_catalog.rs:2001-2022`): comparing the raw 9-byte records would skip the decode entirely, and also fixes C2.
- **Path queries** (`binding_id_iter/path_iter.rs:318, 633`):
  - There is one Vec and a new range per (node, NFA transition).
  - Visited sets use SipHash.
  - Path dedup runs even when no path variable is requested.
  - Everything is materialized in `begin()`.
- **OPTIONAL / EXISTS** (`left_outer_join.rs:81`, `semi_anti_join.rs:43-44`): each outer row is deep-cloned.
- **Selective labels** (`ordered_property_scan.rs:108-140`): there is one point probe per row. Use a bitset for small labels and a merge anti-join for the DESC null tail.
- **Text pipeline:**
  - `trie.rs:404-410` allocates two Vecs per node visit.
  - `bm25.rs:498-511` and `tokenize.rs:100-119` allocate a `Vec<String>` plus a `HashMap` per document.
  - `index.rs:380-400` has no top-k pushdown in text search.
- **Dense scan** (`tensor_store.rs:98-105, 690-701`, `catalog/tensor.rs:304-333`):
  - Each vector is copied, and the f32 → f64 widening halves SIMD lanes. Expect ~1.5–2x from fixing both.
  - `:586-597` reads all of `.meta` on every query.
- **BM25 bounds** (`bm25.rs:525-540`, `:664`): bounds only ever loosen, so pruning decays on frequently updated indexes.
- **Import read loop** (`importer.rs:473-479`): per-line `read_line` means UTF-8 validation and a copy per line. Read large blocks and validate once per block (also helps I4).
- **Import sort/write overlap** (`importer.rs:563-784`): the next tree could be sorted on a worker thread while the current one is written.
- **Parameterized updates** (`update.rs:162`): updates are optimized without params, so `$param` range pushdown never fires.
- **Multiple MATCH clauses** (`rewriter.rs:41`): there is no pushdown across them, so filters run after the full join.

### 4.3 Low impact

- **Planning:**
  - Greedy join ordering deep-clones the plan per candidate (`greedy_optimizer.rs:40-70`).
  - `Var` hashes, compares and clones a `String` (`var.rs:25,90`).
  - The whole plan is cloned before rewriting (`optimizer/mod.rs:110`).
- **Directory insert** (`dir.rs:400-441`): case A rewrites the whole node through Vecs.
- **Import:**
  - Strings are hashed twice (`importer.rs:875-903`).
  - The error list is unbounded (`:990-995`).
  - The disk path ignores `skip_dedup` and copies single runs (`disk_vector.rs:688-690,744`).
  - `DictCountStat` uses SipHash with an `assert!` per tuple (`bulk_load.rs:55-72`).
- **BM25 scoring** (`cursor.rs:143-152,254-258`): precompute `k1*(1-b)` and `k1*b/avgdl`.
- **CLI output** (`cli/query.rs:284-305`): CSV is fully materialized, with one node-name lookup per cell.
- **UNION** (`union.rs:41`): one scratch Vec per row.

---

## Assumptions in the tests

Where the correct behaviour was a choice, the tests assume the following. Adjust the expected files if you choose otherwise.

| Test | Assumption |
| :--- | :--- |
| `known_bugs_import/dup_*` | Import is last-write-wins, matching the runtime `SET`. |
| `known_bugs_query/int_add_overflow` | Int overflow promotes to Double, consistent with `SUM` in `docs/reference/expressions.md`. Returning null or an error would need a different expected file. |
| `known_bugs_query/var_used_before_match` | The later `MATCH` binds `?b` normally, giving a 16-row cross product. If you choose to reject the query, move it to `errors/`. |
| `known_bugs_query/tensor_topk_null_distance` | The LIMIT result must equal the prefix of the no-LIMIT result (NULL last). |
| `e1_…` | SET on an edge deleted in the same statement is skipped silently, as SET on a deleted node already is. |
| `e2_…` | Either rejecting the statement or creating a fresh node is accepted; writing onto the deleted ID is not. |
| `s3_…` | A writer must block while a `RowStream` is open (reader/writer gate, no MVCC). |
| `i4_…`, `i5_…` | Bad lines become per-line errors and the rest of the file is imported, as for other parse errors. |

## Findings without tests

These have no regression test because they need crash or power-loss simulation, fault injection, concurrency timing, a design decision, or they are unreachable from the public API:

S4–S9, C4, C5, I7, I11, E5–E7, T2–T8. (S10 and S11 are now covered by the crash simulator; T3–T6 and T8 now have unit or integration tests.)
