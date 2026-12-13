# Transactions, Updates & Embedded Engine Guide

This document describes the ACID transaction subsystem, page-level rollback journal, MQL update execution model, secondary index mutation hooks, and the high-level embedded `Database` API in `hupaludb`.

---

## 1. High-Level Architecture

All graph mutations—whether issued via MQL (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`) or programmatically through [`GraphCatalog`](../src/catalog/graph_catalog.rs)—flow through a single transactional write pipeline:

```mermaid
flowchart TD
    Caller["Embedded Rust / CLI / Python & Node.js Bindings"]
    Caller --> DB["Database (Send + Sync)<br/>OS File Lock + RwLock + DatabaseConfig"]
    DB --> TX["WriteTransaction (RAII)<br/>commit() / rollback() / auto-rollback on Drop"]
    TX --> Exec["Eager Update Executor (src/query/executor/update.rs)<br/>1. Materialize MATCH/WHERE bindings<br/>2. Apply mutations row-by-row"]
    Exec --> Cat["GraphCatalog CRUD<br/>14 B+Trees + Incremental CatalogStats"]
    Cat --> Hooks["SecondaryIndex Hooks<br/>MutationEvent -> on_event / on_commit / on_rollback"]
    Cat --> Alloc["Unified PageAllocator<br/>OFFSET_GC_PAGE Free List"]
    Hooks --> Alloc
    Cat --> BM["BufferManager<br/>PageGuard::write() -> before_page_write()"]
    Alloc --> BM
    BM --> Journal["Page-Level Rollback Journal (<db>-journal)<br/>Original 4 KB Before-Images + Nonce Checksums"]
    BM --> Disk[("Single Graph File (*.db)<br/>4096-Byte Pages")]
```

Because durability operates at the **4 KB page layer** inside [`BufferManager`](../src/storage/buffer_manager.rs), every B+Tree, Page 0 catalog header, external blob page, and future secondary index (TextTrie, BM25, Vector HNSW/IVF) automatically receives atomicity, crash recovery, and rollback with zero index-specific undo logging.

---

## 2. Page-Level Rollback Journal & Crash Recovery

`hupaludb` uses a **Page-Level Rollback Journal** ([`src/storage/journal.rs`](../src/storage/journal.rs)) modeled on SQLite's classic rollback journal:

* **At rest, the database is a single `.db` file.** The sidecar journal (`<db_path>-journal`) exists only while a write transaction is in flight.
* **Commit point (`ActiveJournal::commit`).** Once every page of the transaction is synced to `.db`:
  1. The journal's header is overwritten with zeros, without a sync.
  2. The file is closed and deleted, and the directory synced. That delete is the commit point.
  3. If the delete fails, the reopened file's zeroed header is synced instead and becomes the commit point. Recovery discards a journal with an invalid header.
  4. If that fails too, the original header is written back, the journal stays active, and the caller's rollback restores the pre-transaction state.

  So **a commit error always means "not committed"**, in memory and after reopening. A commit reported as done also survives a failing directory sync after a successful delete, where a power loss could bring the journal back (it would undo the transaction if the unsynced zeroed header was lost too). On that path only, the buffer manager writes a 32-byte **commit record** (magic `RDBCMIT1`, the journal's nonce, checksum) right after `.db`'s last page and syncs `.db`, a file sync rather than a directory sync. Recovery that finds a valid journal whose nonce matches the record discards the journal instead of replaying it, then removes the record. Until the directory sync succeeds the graph is *unsettled*: the next write transaction or flush first syncs the directory and truncates the record, failing if the sync still fails, so no new page is ever appended over the record. Opening a database that ends with a record does the same (a read-only open just ignores it). The normal path costs nothing extra. Only if the `.db` sync of the record also fails, then a power loss comes before the directory is synced again, can the commit be lost (S10).
* **A failed rollback poisons the handle.** If `rollback_write_tx` fails part-way (an I/O error while restoring before-images, deleting the journal or re-reading pages), memory can no longer be trusted. The graph's unpinned frames are dropped and pinned ones marked clean, so no rolled-back byte is served or written again. From then on, every operation on the handle (queries, `execute`, `begin_write`, `flush`) fails with `DatabaseError::NeedsRecovery`. The hot journal stays on disk; reopening the database recovers from it. Before this, the rolled-back changes stayed visible, and the next transaction truncated the journal and then committed them (S12).
* **Index registrations are transactions.** `Database::register_secondary_index` and `unregister_secondary_index` run in their own write transaction, so their metadata (which can reallocate stats continuation pages) is journaled and durable when they return (S13).
* **`Database::flush()` is a journaled transaction.** It saves catalog statistics, which can reallocate catalog and stats continuation pages and the free list, inside an otherwise empty write transaction. A crash mid-flush therefore rolls back cleanly instead of tearing those pages.
* **Zero read-path overhead.** Read queries access `.db` directly through `BufferManager::get_page` without consulting any WAL index.
* **Supports arbitrarily large transactions.** Dirty pages may be evicted by the Clock algorithm mid-transaction (STEAL policy) because the buffer manager enforces the **undo-before-write** invariant: before any dirty page of an active transaction is flushed to `.db`, the journal is synced to disk. An eviction that needs this sync also writes back a batch of other dirty frames, so one fsync covers many evictions (see `docs/architecture.md` §2.4).
* **The journal's existence is durable, not just its bytes.** The first journal sync of a transaction, which comes before any `.db` write, also syncs the header and the journal's directory entry. The header is not synced at creation: a crash before that point leaves `.db` untouched, and recovery discards a journal with an incomplete header. Deleting the journal at commit, and after a rollback or recovery, is followed by a directory sync, so a deleted journal cannot reappear after a crash and undo a committed transaction (or replay old before-images over later writes). Directory syncs are Unix-only; on Windows, NTFS journals its metadata. This costs no extra fsync per transaction: merging the header sync into the first sync saves one.

### 2.1 Journal Binary Format

```text
+-------------------------------------------------------------------+
| HEADER (32 Bytes)                                                 |
|   [0..8]   magic               = b"RDBJRNL2" (v1 still recovered) |
|   [8..12]  original_page_count = u32 (LE)                         |
|   [12..16] page_size           = u32 (LE, 4096)                   |
|   [16..24] nonce               = u64 (LE, unique per tx)          |
|   [24..32] header_checksum     = u64 (LE, FNV-1a over [0..24])    |
+-------------------------------------------------------------------+
| PAGE RECORD 0 (4108 Bytes)                                        |
|   [0..4]     page_number       = u32 (LE)                         |
|   [4..12]    record_checksum   = u64 (LE, FNV-1a(nonce||pg||data))|
|   [12..4108] original_bytes    = [u8; 4096]                       |
+-------------------------------------------------------------------+
| PAGE RECORD 1 (4108 Bytes) ...                                    |
+-------------------------------------------------------------------+
| SIDECAR RECORD (variable, interleaved with page records)          |
|   [0..4]   marker              = u32::MAX (LE)                    |
|   [4..12]  record_checksum     = u64 (LE, FNV-1a(nonce||len||body))|
|   [12..16] body_len            = u32 (LE)                         |
|   body: kind u8 (1 = bytes, 2 = length), name_len u16, file name, |
|         value u64 (offset or length), [before-image bytes]        |
+-------------------------------------------------------------------+
```

**Sidecar records** carry the undo for the tensor `.vec`/`.meta` files next to the `.db` file, so the `.db` commit point covers them too. A `bytes` record holds the before-image of a committed `.meta` record about to be overwritten; a `length` record holds a sidecar's length before the transaction. Recovery (and rollback) applies them in journal order as it reads them, then truncates each file to its logged length (removing it if the length is 0, a file the transaction created) and syncs it, all before deleting the journal. Version 1 journals (page records only) are still recovered, so a hot journal left by an older build survives an upgrade.

**Recovery streams the journal.** `recover_journal_file` reads it in 64-record windows (about 263 KB) and applies each record as it goes, so its memory does not grow with the transaction (S8). Only one entry per sidecar file is kept until the end. A sidecar record longer than 64 KB is treated as a torn tail.

Mixing a per-transaction `nonce` into every record checksum guarantees that stale tail bytes or partially written records from a power loss are never mistaken for valid before-images.

### 2.2 Transaction Lifecycle

```mermaid
sequenceDiagram
    participant App as Caller / WriteTransaction
    participant Cat as GraphCatalog
    participant BM as BufferManager
    participant J as <db>-journal
    participant DB as *.db

    App->>BM: begin_write_tx(graph_id)
    BM->>DB: flush_graph() (ensure clean baseline)
    BM->>J: create header (original_page_count, nonce) + sync_data()

    loop Mutations (B+Trees, Strings, Page 0, Secondary Indexes)
        Cat->>BM: PageGuard::write()
        BM->>J: record_page(page_num, original_4KB) [once per existing page]
        Note over BM,J: If Clock evicts a dirty frame mid-tx,<br/>BM calls journal.sync() before writing DB
    end

    alt Commit
        App->>Cat: save_stats() & notify_hooks_commit()
        App->>BM: commit_write_tx(graph_id)
        BM->>J: sync()
        BM->>DB: flush_graph() + sync_all()
        BM->>J: zero header, close, delete <db>-journal + sync dir (atomic commit point)
    else Rollback / Drop / Error
        App->>BM: rollback_write_tx(graph_id)
        BM->>DB: replay valid 4 KB before-images from journal
        BM->>DB: set_len(original_page_count * 4096) + sync_all()
        BM->>BM: evict appended frames & re-read modified/pinned frames in place
        BM->>J: delete <db>-journal
        App->>Cat: reload_in_memory_state() & notify_hooks_rollback()
    end
```

### 2.3 Key Invariants

* **Appended pages need no before-image:** Any page with `page_number >= original_page_count` did not exist before the transaction. On rollback, truncating `.db` to `original_page_count * 4096` and removing those frames from `BufferManager::page_map` cleanly discards them.
* **Pinned frames (Page 0) are restored in place:** Because `GraphCatalog::catalog_root` keeps Page 0 pinned for the lifetime of the catalog, `rollback_write_tx` re-reads the restored 4 KB bytes from `.db` directly into the pinned frame buffer and clears `dirty = false`, followed by `GraphCatalog::reload_in_memory_state()` to reload `CatalogStats` and resync `StringManager`'s write cursor.
* **Crash-tested:** `storage::vfs::crash_tests` runs scenarios on the simulated file system (`docs/crash_simulator_plan.md`), crashing at sampled I/O operations under five crash-image policies, crashing again during recovery, and injecting single I/O errors. `CRASH_SIM_ITERS=<n>` multiplies the sampling for longer runs, and `CRASH_SIM_SEEDS=<n>` runs more randomized scenarios (`CRASH_SIM_SEED=<s>` reproduces one).
* **Automatic crash recovery on open:** When `BufferManager::register_graph_with_options` opens a database in read-write mode and detects a leftover `<db>-journal`, it automatically runs `recover_journal_file` *before* computing `page_count` or reading Page 0. If the file is opened with `read_only: true` while an unrecovered journal is present, opening fails cleanly with `DatabaseError::CorruptedDatabase` so no write is attempted on a read-only handle.
* **Corrupted/truncated journal headers or tails:** If a crash occurred before the 32-byte header was synced (or while appending a record prior to sync), no dirty page could have reached `.db`; recovery stops at the first invalid checksum and removes the journal safely.
* **Panic safety (torn pages):** a panic while a page is write-locked poisons that frame, and its bytes may be half-modified ("torn").
  * **Never persisted:** a torn page is never written to `.db`. Flushes, evictions and write-back skip it, and `commit_write_tx` fails with `DatabaseError::TornPage` before writing anything.
  * **Repair:** inside a transaction, `get_page` refuses the page until rollback re-reads it from its journaled before-image and clears the poison. Outside a transaction, the torn in-memory change is dropped and the page is re-read on next access.
  * **No abort:** rollback, `Drop`, the embedded API's reader/writer gate, and the catalog reload after rollback use poison-tolerant locks (`storage::lock`). A panic that unwinds through a `WriteTransaction` therefore rolls back cleanly instead of aborting the process.

---

## 3. Graph CRUD & Consistency Across All 14 B+Trees

[`GraphCatalog`](../src/catalog/graph_catalog.rs) exposes complete transactional CRUD operations that keep all 14 B+Trees, `CatalogStats`, and attached secondary indexes synchronized:

| Operation | Indexes Updated | Stats & ID Behavior |
| :--- | :--- | :--- |
| `create_node(name)` / `get_or_create_node(name)` | `node_name`, `name_node` | Allocates monotonic `NodeId = node_count + deleted_nodes`; increments `node_count` |
| `create_anonymous_node()` | `node_name`, `name_node` | Auto-generates `NodeName::Uint64(id)` (`_n<id>`), skipping any colliding user-supplied `_n<id>` |
| `add_node_label` / `remove_node_label` | `node_label`, `label_node` | Idempotent; updates `node_label_count` and `labels[label].node_count` |
| `set_node_property` / `remove_node_property` | `node_key_value`, `key_value_node` | Single-valued overwrite (deletes previous value from both trees first); `Value::Null` removes the property |
| `create_edge(from, to, label)` | All 5 edge trees (`edge_from_to_label`, `from_to_label_edge`, `to_label_from_edge`, `label_from_to_edge`, `label_to_from_edge`) | Validates both endpoints exist; allocates monotonic `EdgeId = edge_count + deleted_edges`; updates `edge_count` & `labels[label].edge_count` |
| `set_edge_property` / `remove_edge_property` | `edge_key_value`, `key_value_edge` | Single-valued overwrite; `Value::Null` removes the property |
| `delete_edge(edge_id)` | All 5 edge trees + `edge_key_value`, `key_value_edge` | Removes all edge properties first, then all 5 topology entries; decrements `edge_count`, increments `deleted_edges` |
| `delete_node(node_id, detach)` | All incident edge trees (if `detach`), label trees, node property trees, `node_name`, `name_node` | Fails with `DatabaseError::NodeHasEdges` if `!detach` and incident edges exist; when `detach == true`, deduplicates incident edge IDs (handling self-loops) before cascading `delete_edge` |

> [!NOTE]
> Monotonic IDs (`node_count + deleted_nodes` and `edge_count + deleted_edges`) reuse the existing Page 0 header counters with zero format changes and guarantee deleted `NodeId`/`EdgeId` values are never recycled into collisions.

> [!IMPORTANT]
> Label and property mutations (`add_node_label`, `remove_node_label`, `set_*_property`, `remove_*_property`) fail with `DatabaseError::EntityNotFound` when the node/edge does not exist, so stale IDs can never write orphan records. The check is O(1) while `deleted_nodes`/`deleted_edges` is 0 (every ID below the count exists); otherwise it is one point probe on `node_name` / `edge_from_to_label`. The low-level `insert_*` methods used by tests and import stay unchecked.

---

## 4. MQL Update Clauses & Execution Semantics

### 4.1 Supported Clauses

| Clause | Example | Semantics |
| :--- | :--- | :--- |
| **Standalone `INSERT`** | `INSERT (N1 :Person {name: "Alice", age: 30}), (N2 :Person), (N1)-[:Knows {since: 2024}]->(N2)` | Named nodes use **get-or-create** by `NodeName` (reusing existing `NodeId` and merging new labels/properties). Anonymous `(:Label)` nodes always create a fresh node with auto-generated `_n<id>` and share that node across chained edges in the same pattern. |
| **`MATCH ... INSERT`** | `MATCH (?a :Person {name: "Alice"}), (?b :Person {name: "Bob"}) INSERT (?a)-[:Knows {since: $year}]->(?b)` | Creates edges/nodes for each matched binding. Bound variables reuse their `NodeId`; unbound variables create a new anonymous node and bind it for subsequent actions in the same row. |
| **`SET` (properties & labels)** | `MATCH (?p :Person) SET ?p.age = ?p.age + $delta, ?p :Verified` | Evaluates arbitrary MQL expressions (including `$param` and properties not mentioned in `WHERE`). Overwrites existing property values; `SET ?p.k = NULL` deletes the property. |
| **`REMOVE`** | `MATCH (?p :Person) REMOVE ?p.temp, ?p :Draft` | Deletes properties from nodes/edges and removes labels from nodes (no-op if absent). |
| **`DELETE`** | `MATCH (?a)-[?e :Knows]->(?b) DELETE ?e` / `DELETE X1, _e123` | Deletes matched variables (`?var`) or direct entity targets (node names like `X1`, `"quoted"`, `_n42`, `0xCAFE`, UUID, or edge IDs like `_e123`). Deleting a node with any incoming or outgoing edge fails with `DatabaseError::NodeHasEdges` and rolls back the entire statement. |
| **`DETACH DELETE`** | `MATCH (?p :Person {name: "Bob"}) DETACH DELETE ?p` / `DETACH DELETE X1` | Cascade-deletes all incident edges (including self-loops) and their properties before deleting the node. |

Update clauses can be chained in a single statement (e.g., `MATCH ... SET ... REMOVE ...`) and support all typed `NodeName` literals (`N1`, `"quoted"`, `_n99`, `0xFACADE`, UUID) as well as `$param` bindings in `INSERT` property maps and `SET` expressions.

### 4.2 Halloween-Safe Eager Execution

Mutating B+Trees while a `BptIter` range scan is still open on the same trees risks iterator invalidation, leaf-lock contention, and the Halloween problem (re-visiting freshly updated records). [`execute_update`](../src/query/executor/update.rs) avoids this cleanly:

1. Optimizes the optional `MATCH`/`WHERE` input pipeline.
2. Lowers all expressions inside `INSERT`/`SET` actions through `Optimizer::lower_expr`, automatically attaching lazy `AssignProperties` / derived evaluations to the input pipeline even for properties never referenced in `WHERE`.
3. **Materializes** all matched `Binding` rows into memory and drops the physical read plan (releasing every `BptIter` and `PageGuard` pin).
4. Applies mutations sequentially inside the active write transaction, tracking deleted entity IDs within the statement and returning a structured `MutationSummary`.

Deleted entities are tracked per statement, including edges removed implicitly by `DETACH DELETE`.
- **`SET`/`REMOVE`:** an action on a node or edge deleted earlier in the same statement (in any row) is skipped silently.
- **`INSERT`:** an `INSERT` through a variable bound to such a node (as a node pattern or an edge endpoint) fails the statement and rolls it back.
- **Named nodes:** a named node pattern (`INSERT (X1 ...)`) still uses get-or-create and therefore creates a fresh node.

---

## 5. Secondary Index Mutation Hooks

To ensure future **Custom Trie**, **BM25**, and **Vector (HNSW/IVF)** indexes stay incrementally consistent with graph writes, [`src/catalog/index_hook.rs`](../src/catalog/index_hook.rs) defines:

* **`MutationEvent`**: Typed enum covering `NodeCreated`, `NodeDeleted`, `NodeLabelAdded`, `NodeLabelRemoved`, `NodePropertySet` (with `old_value` and `new_value`), `NodePropertyRemoved`, `EdgeCreated`, `EdgeDeleted`, `EdgePropertySet`, and `EdgePropertyRemoved`.
* **`SecondaryIndex` trait (`Send + Sync + Debug`)**:
  ```rust
  pub trait SecondaryIndex: std::fmt::Debug + Send + Sync {
      fn meta(&self) -> &SecondaryIndexMeta;
      fn on_event(&self, event: &MutationEvent, catalog: &GraphCatalog) -> Result<()>;
      fn on_commit(&self, catalog: &GraphCatalog) -> Result<()> { Ok(()) }
      fn on_rollback(&self, catalog: &GraphCatalog) -> Result<()> { Ok(()) }
  }
  ```

Indexes are registered persistently in Page 0's extensible metadata stream (`StatType::SecondaryIndex`, see [catalog_architecture.md](catalog_architecture.md)) and attached at runtime via `Database::attach_index_hook`. Every page written by `on_event` or `on_commit` through `catalog.buffer_manager` and `catalog.page_allocator` automatically joins the active rollback journal.

---

## 6. Embedded `Database` API

[`src/db.rs`](../src/db.rs) exposes a `Send + Sync` high-level Rust facade designed for both direct Rust embedding and thin Python (`PyO3`) / JS/TS (`napi-rs`) wrappers:

```rust
use hupaludb::{Database, DatabaseConfig, Params};

let db = Database::open_or_create_with_config(
    "app.db",
    DatabaseConfig::default().with_buffer_pool_mb(64),
)?;

// Auto-committed parameterized update
db.execute_with_params(
    "INSERT (N1 :Person {name: $name, age: $age})",
    &Params::new().set("name", "Alice").set("age", 30i64),
)?;

// Explicit multi-statement ACID transaction with read-your-own-writes
{
    let mut tx = db.begin_write()?;
    tx.execute("INSERT (N2 :Person {name: \"Bob\", age: 25}), (N1)-[:Knows]->(N2)")?;
    let count = tx.query("MATCH (?p :Person) RETURN ?p")?.len();
    assert_eq!(count, 2);
    tx.commit()?; // If dropped without commit(), automatically rolls back
}

// Streaming, cancellable parameterized query
let mut stream = db.query_stream(
    "MATCH (?p :Person) WHERE ?p.age >= $min RETURN ?p.name AS ?name",
    &Params::new().set("min", 25i64),
)?;
let cancel = stream.cancel_token(); // Arc<AtomicBool>, safe to trigger from another thread
for row in stream {
    let row = row?;
    println!("{:?}", row.get_by_name("name"));
}
```

### Embedded Guardrails

* **Embedded-friendly buffer pool default:** `DatabaseConfig::default()` allocates **64 MB** (`DEFAULT_EMBEDDED_BUFFER_POOL_BYTES`) instead of 1 GB.
* **Cross-process OS file locking:** Enabled by default (`lock_file: true`). Read-write handles acquire an exclusive lock (`File::try_lock`), returning `DatabaseError::DatabaseLocked` if another writer holds the file; `read_only: true` handles acquire shared locks (`File::try_lock_shared`) so multiple concurrent readers can open the same `.db` file safely.
* **Strict read-only safety:** Inline property lookups use `Value::to_lookup_record` (probing `Ext2ID` without allocating external pages), and `flush()` / `begin_write()` / index registration enforce `read_only`.
* **Thread-safe cancellation:** `RowStream::cancel_token()` exposes an `Arc<AtomicBool>` checked during index and node scans, cleanly returning `DatabaseError::Interrupted`.
* **Owned FFI transactions & reentrancy guard:** `Database::begin_write_owned(self: &Arc<Self>) -> Result<OwnedWriteTransaction>` backs Python's `with db.write_tx() as tx:` and Node.js's `db.beginWrite()` / `db.transaction(tx => ...)`. Same-thread calls to `db.query()` / `db.execute()` while a write transaction is active return a `QueryExecution` error rather than deadlocking.
