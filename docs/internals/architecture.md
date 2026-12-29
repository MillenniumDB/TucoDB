# Graph Database Storage Engine Architecture: Buffer Manager & B+Tree

This document provides a technical specification and architectural deep-dive into the storage subsystem of the graph database engine, ported from C++ and modernized in Rust.

---

## 1. System Overview

Graph database workloads often involve massive volumes of fixed-size records representing edges, triples (Subject-Predicate-Object), quads, or graph path segments. To deliver high throughput and low-latency point/range lookups, this engine is built on two core layers:

```mermaid
flowchart TD
    subgraph Client["Application & Query Engine"]
        API["BPlusTree<const N: usize>\n(Record<N>, insert, delete, get_range, check)"]
    end

    subgraph TreeLayer["B+Tree Subsystem"]
        Dir["BPlusTreeDir<const N: usize>\nInternal Routing Nodes\nChildren pointers: >0 Leaf, <0 Dir"]
        Leaf["BPlusTreeLeaf<const N: usize>\nData Leaves\nByte-level prefix/redundant compression"]
        Iter["BptIter<const N: usize>\nRange Query Iterator across linked leaves"]
    end

    subgraph BufferLayer["Buffer & Transaction Subsystem"]
        Guard["PageGuard (RAII pinned frame<br/>write() captures journal before-image)"]
        BM["BufferManager<br/>(Clock eviction, undo-before-write sync,<br/>OS file locks, GC free-list allocator)"]
        Pool["Frame Pool [Frame; PoolSize]<br/>RwLock<[u8; 4096]> per frame"]
        Journal["Rollback Journal (<db>-journal)<br/>4 KB before-images + nonce FNV-1a checksums"]
    end

    subgraph DiskLayer["OS & Disk Storage"]
        PIO["PositionedIo Trait<br/>(seek_read/seek_write on Win, pread/pwrite on Unix)"]
        Files[("Database Files (*.db)<br/>Pages of 4096 Bytes")]
    end

    API --> Dir
    API --> Leaf
    Dir --> Dir
    Dir --> Leaf
    Leaf --> Iter
    Dir --> Guard
    Leaf --> Guard
    Guard --> BM
    BM --> Pool
    BM --> Journal
    BM --> PIO
    PIO --> Files
```

---

## 2. Buffer Manager Architecture

The [`BufferManager`](../../src/storage/buffer_manager.rs) controls memory allocation and eviction for disk pages. It owns the database's file layer, [`Vfs`](../../src/storage/vfs.rs): the main `.db` file and the rollback journal are opened through it as `DbFile`s, never through `std::fs` directly. Alongside the OS backend, the layer supports in-memory storage (for WebAssembly) and a simulated file system for crash testing ([`sim.rs`](../../src/storage/vfs/sim.rs), [`crash_tests.rs`](../../src/storage/vfs/crash_tests.rs)). All disk reads and writes occur in fixed units of **4096 bytes** (`PAGE_SIZE`).

### 2.1 Page Identification (`PageId`)
A page is globally addressed by [`PageId`](../../src/storage/page.rs):
- `graph_id: u32`: Identifies the registered graph database file.
- `page_number: u32`: 0-indexed page offset within the file (byte offset = `page_number * 4096`).
- `UNASSIGNED_GRAPH_ID` (`u32::MAX`): Marks an uninitialized pool frame.

### 2.2 Frame State & Concurrency Model
Each frame in the buffer pool is represented by `Frame`:

```rust
pub(crate) struct Frame {
    pub(crate) data: RwLock<[u8; PAGE_SIZE]>,
    pub(crate) pins: AtomicU32,
    pub(crate) second_chance: AtomicBool,
    pub(crate) dirty: AtomicBool,
    pub(crate) page_id: RwLock<PageId>,
}
```

- **Thread-Safe Reading and Writing**: `data` is wrapped in a `RwLock`. Multiple threads can concurrently read a page (`read()`), while modifications require an exclusive write lock (`write()`), automatically marking the page dirty.
- **Pin Count (`pins`)**: Represents how many active objects or threads are referencing the frame. A frame with `pins > 0` is strictly protected from eviction.
- **Second-Chance Bit (`second_chance`)**: Used by the Clock replacement algorithm. Set to `true` on page access.
- **Dirty Bit (`dirty`)**: Tracks whether in-memory modifications have been flushed to disk. A write-back clears it while holding the frame's read lock, *before* writing the bytes: a writer needs the write lock and sets the bit under it, so a change made during a flush keeps the frame dirty (it is written by the next flush) instead of being lost.
- **Lock order:** nothing waits for a frame's data lock while holding the pool's `state` mutex, except on unpinned frames (which have no `PageGuard`, so nobody holds their lock). `flush_graph`/`flush_all` and `rollback_write_tx` pin the frames they need under `state`, release it, then take the frame locks. A thread holding a page write guard can therefore ask for another page while a flush or rollback waits for its page.

### 2.3 RAII Pinning & Write Hook (`PageGuard`)
In the original C++ code, callers had to manually invoke `buffer_manager.unpin(*page)`, creating risk of pin leaks in error paths. The Rust implementation uses [`PageGuard`](../../src/storage/page.rs):
- Creating a `PageGuard` increments the frame's `pins`.
- Dropping a `PageGuard` automatically decrements `pins` via the `Drop` trait.
- Calling `PageGuard::write()` acquires the frame's write lock, notifies `BufferManager::before_page_write(page_id, &original_bytes)` so an active rollback journal records the unmodified 4 KB before-image once per transaction, and then marks the frame dirty.

### 2.4 Clock Page Replacement & Undo-Before-Write Eviction

```mermaid
flowchart TD
    Start["Request page not in cache<br/>Acquire BufferManager lock"] --> CheckPin{"Frame[clock].pins == 0?"}
    CheckPin -- No (pinned) --> Advance["clock = (clock + 1) % pool_size"]
    Advance --> CheckPin
    CheckPin -- Yes (unpinned) --> CheckChance{"second_chance == true?"}
    CheckChance -- Yes --> ClearChance["second_chance = false"] --> Advance
    CheckChance -- No --> CheckDirty{"dirty == true?"}
    CheckDirty -- Yes --> SyncJ["If write tx active for old_page_id.graph_id:<br/>sync rollback journal first (undo-before-write)"] --> Flush["Write 4096 bytes to disk at<br/>old_page_id.page_number * 4096"] --> Evict["Remove old_page_id from page_map"]
    CheckDirty -- No --> Evict
    Evict --> Load["Assign new PageId<br/>Insert new PageId -> frame_idx in page_map<br/>Read 4096 bytes from disk into frame"]
    Load --> Return["Return PageGuard (pins = 1, second_chance = true)"]
```

**Batched write-back:** the journal sync (an fsync) dominates the cost of a dirty eviction. Whenever an eviction actually had to sync, it also writes back the next dirty, unpinned frames of the same graph in clock order: up to 256, and at most a quarter of the pool. They stay cached but are now clean, so the following evictions need no sync. This is safe without page locks: an unpinned frame has no `PageGuard`, and new guards are handed out only under the state lock held here; the frames' before-images were journaled before their first modification and the journal was just synced. Measured on the CLI pool, a bulk delete of 150k nodes went from 5.7 s to 0.48 s, and of 1.5M nodes from 95 s to 5.2 s.

If the buffer pool is completely exhausted and every single frame is pinned (`pins > 0`), the clock algorithm detects this cycle and returns `Err(DatabaseError::BufferPoolFull)` instead of looping indefinitely.

### 2.5 Embedded Configuration, OS File Locking & Crash Recovery
To safely support embedded Rust, Python, and JS/TS consumers alongside CLI tools, `BufferManager` provides:
- **Configurable & shared pool sizing:** `DEFAULT_PAGE_POOL_SIZE_BYTES` (1 GB) for large CLI workloads and `DEFAULT_EMBEDDED_BUFFER_POOL_BYTES` (64 MB) as the default for [`Database`](../../src/db.rs). Multiple `Database` handles can share one `BufferManager` via `Database::open_with_buffer_manager` / `create_with_buffer_manager`; dropping the last `Database` and `RowStream` automatically calls `BufferManager::unregister_graph`, flushing dirty pages, evicting frames, releasing the OS file lock, and recycling the `graph_id` slot.
- **Per-graph dirty & frame tracking (`O(dirty)` flushes) and lock-free miss reads:** `BufferManager` maintains per-graph `dirty_frames` and `frames_by_graph` sets so `flush_graph`, `find_torn_page`, `unregister_graph`, and `rollback_write_tx` scale with the target graph's pages rather than the total pool size. On a cache miss, `get_page` reserves an unmapped victim frame and releases `state` before calling `read_exact_at`, coalescing concurrent misses on the same `PageId` on re-entry.
- **Read-only & OS file locking (`register_graph_with_options`):** Acquires a non-blocking exclusive lock (`File::try_lock`) for read-write handles (returning `DatabaseError::DatabaseLocked` on conflict) or a shared lock (`File::try_lock_shared`) for concurrent `read_only` readers.
- **Automatic crash recovery on open:** Before reading Page 0, `register_graph_with_options` checks for a leftover `<db>-journal`. In read-write mode, it replays valid 4 KB before-images, truncates `.db` back to `original_page_count`, syncs, and removes the journal. In read-only mode, it refuses to open until a read-write handle recovers the journal.
- **Transactional lifecycle (`begin_write_tx`, `commit_write_tx`, `rollback_write_tx`):** Supports STEAL eviction with undo-before-write journal syncing, atomic commit via journal deletion after `flush_graph()` + `sync_all()`, and exact rollback that truncates appended pages and re-reads modified/pinned frames (including Page 0) in place. On `Drop`, any uncommitted write transaction is automatically rolled back instead of flushed.
- **Unified free-page reuse (`allocate_page` & `enable_catalog_free_list`):** When a `GraphCatalog` registers on a graph ID, `BufferManager::allocate_page(graph_id)` pops recycled 4 KB pages from Page 0's `OFFSET_GC_PAGE` free-list stack before appending to EOF, allowing `BPlusTree` splits (`BPlusTreeDir` and `BPlusTreeLeaf`), `StringManager`, `CatalogStats` continuation pages, and future secondary indexes to share one free-page pool. Standalone B+Tree files without a catalog header fall back transparently to `append_page`.

See [docs/internals/transactions_and_updates.md](transactions_and_updates.md) for the complete rollback journal format, transaction sequence diagram, and `Database` API.

### 2.6 Cross-Platform Positioned Disk I/O
The C++ implementation used POSIX `pread` and `pwrite`. In Rust, the [`PositionedIo`](../../src/storage/file.rs) trait provides native, high-performance positioned I/O across platforms without modifying the file seek cursor:
- **Windows**: `std::os::windows::fs::FileExt::{seek_read, seek_write}` with partial transfer loops.
- **Linux / Unix**: `std::os::unix::fs::FileExt::{read_exact_at, write_all_at}`.

---

## 3. B+Tree Architecture

The B+Tree is parameterized by a const generic record size: `BPlusTree<const N: usize>`. Typical values in graph engines include:
- `N = 10`: Edge index with 2 compacted IDs (e.g., node pairs + label).
- `N = 15` / `N = 16`: RDF Triples (Subject, Predicate, Object) + Graph Context / Segment.
- `N = 19` / `N = 22`: Paths, quad indices with transaction timestamps.

### 3.1 Record Type (`Record<const N: usize>`)
[`Record<const N: usize>`](../../src/storage/bplus_tree/record.rs) is a transparent wrapper over `[u8; N]`.
- Ordering derives from lexicographical unsigned byte-by-byte comparison (`std::cmp::Ord`).
- Supports zero-copy slicing, conversions, and debug displays.

### 3.2 Fixed Root Invariant
In traditional B-trees, splitting the root creates a new root at a new page ID, requiring the tree metadata pointer to update.
In this engine, the **Root Page ID is fixed for the lifetime of the tree**:
- The root is **always** an internal directory node ([`BPlusTreeDir`](../../src/storage/bplus_tree/dir.rs)).
- When the root fills up and splits, it allocates **two new directory pages** (left and right), redistributes its keys, and rewires itself to have `key_count = 1` pointing to the two new children. The root never changes its page ID.

---

## 4. Internal Directory Node (`BPlusTreeDir`)

Directory nodes route search keys down the tree.

### 4.1 Page Layout (4096 Bytes)

```
+--------------------+----------------------------------+-----------------------------+
| KEY_COUNT (4 B)    | CHILDREN (4 B * [MAX_REC + 1])   | KEYS (N B * MAX_REC)        |
+--------------------+----------------------------------+-----------------------------+
0                    4                                  4 + (MAX_REC + 1) * 4        4096
```

- Capacity formula:
  $$\text{MAX\_RECORDS} = \left\lfloor \frac{4096 - 8}{N + 4} \right\rfloor$$
  For example:
  - $N = 10$: $MAX = 292$ records, 293 children.
  - $N = 16$: $MAX = 204$ records, 205 children.
  - $N = 22$: $MAX = 157$ records, 158 children.

### 4.2 Pointer Encoding Scheme
Child pointers are signed 32-bit integers (`i32`):
- `pointer > 0`: Points to a **leaf page** at page number `pointer as u32`.
- `pointer < 0`: Points to an **internal directory page** at page number `(-pointer) as u32`.
- `pointer == 0`: Unassigned / empty.

### 4.3 Directory Search & Splits
- **Binary Search**: `search_child_index_in` finds the child branch for a record in $O(\log M)$ time. If `record >= key[i]`, it descends to the right of `key[i]`.
- **Handling Child Splits**:
  - **Single Split**: Inserts 1 promoted key and 1 child pointer.
  - **Double Split**: Inserts 2 promoted keys and 2 child pointers (originating from a leaf double split).
- **Directory Splits**:
  - **Root Split**: Allocates 2 new directory pages (left and right), copies partitions, and resets root to 1 key and 2 children. Tree height increases by 1.
  - **Non-Root Split**: Allocates 1 new directory page (right), promotes the middle key to the parent directory, and returns `BPlusTreeSplit::single`.

---

## 5. Leaf Node with Byte-Level Compression (`BPlusTreeLeaf`)

In graph databases, consecutive records in a leaf often share identical byte values (for instance, all edges originating from the same subject node). Storing duplicate prefixes consumes excessive page space.

[`BPlusTreeLeaf`](../../src/storage/bplus_tree/leaf.rs) incorporates a **prefix/redundant byte compression engine**.

### 5.1 Compressed Leaf Page Layout (4096 Bytes)

```
+----------------+----------------+---------------------+-------------------+------------------------------------------+
| VALUE_COUNT    | NEXT_LEAF      | REDUNDANT_BITSET    | REDUNDANT_BYTES   | RECORDS DATA                             |
| (4 Bytes)      | (4 Bytes)      | (bitset_bytes B)    | (redundant_count) | (VALUE_COUNT * [N - redundant_count] B)  |
+----------------+----------------+---------------------+-------------------+------------------------------------------+
0                4                8                     8 + bitset_bytes    8 + bitset_bytes + redundant_count         4096
```

- `bitset_bytes = N.div_ceil(8)`: A bitset of $N$ bits.
- `bitset[i] == 1`: Byte $i$ is **identical** across all records in this leaf.
- `redundant_count = bitset.count_ones()`: Number of constant bytes.
- `redundant_bytes`: Stores the shared byte values once.
- `records`: Each record only consumes its unique bytes:
  $$\text{unique\_size} = N - \text{redundant\_count}$$

### 5.2 Compression Example
Suppose $N = 10$, and 100 records in a leaf share the same 6-byte prefix:
- `redundant_count = 6`, `unique_size = 4` bytes.
- Space per record: 4 bytes instead of 10 bytes!
- A single 4096-byte leaf can hold **nearly 1,000 records** instead of ~400.

### 5.3 Fast Scan Mechanics
When scanning or binary searching records in a leaf:
1. `set_redundant_record` loads the constant redundant bytes into a reusable `Record<N>` buffer **once**.
2. For each record slot, `update_record` only copies the `unique_size` non-redundant bytes into the buffer.
3. This achieves zero heap allocation during leaf iteration.

### 5.4 Leaf Split Mechanics: Single vs. Double Split

```mermaid
flowchart TD
    Insert["Insert record into leaf"] --> Fits{"Does new record fit in 4096 B\nwith updated bitset?"}
    Fits -- Yes --> InPlace["Insert in-place (re-compress if bitset changed)"]
    Fits -- No --> Decompress["Decompress all records + new record into sorted buffer"]
    Decompress --> CalcPart["Compute max left partition (n_left) that fits in 4096 B\nCompute max right partition (n_right) that fits in 4096 B"]
    CalcPart --> CheckCase{"n_left + n_right >= total?"}
    CheckCase -- Yes (Single Split) --> Single["Allocate 1 new page (Right Leaf)\nBalance partitions\nLink: this.next_leaf = right_page\nReturn BPlusTreeSplit::single(first_right, right_page)"]
    CheckCase -- No (Double Split) --> Double["Allocate 2 new pages (Middle Leaf + Right Leaf)\nLink: this -> middle -> right -> old_next\nReturn BPlusTreeSplit::double(first_mid, mid_pg, first_rt, rt_pg)"]
```

- **Single Split**: Occurs when splitting into two halves allows both leaves to fit within 4096 bytes under their respective compressed bitsets.
- **Double Split**: Occurs when records have low redundancy (high entropy) such that after inserting the new record, two partitions cannot fit. The node splits into **three leaves** (`this`, `middle_page`, `right_page`) and returns two split keys up to the directory node.

---

## 6. Range Query Iterator (`BptIter`)

[`BptIter`](../../src/storage/bplus_tree/iter.rs) implements Rust's standard `Iterator` trait:
1. Initialized with a `SearchLeafResult` containing the first leaf and matching index $\ge \text{min}$.
2. Yields records while $\text{record} \le \text{max}$.
3. When `current_pos >= value_count`, it follows `leaf.next_leaf` to load the next page via the buffer manager, automatically unpinning the previous leaf and pinning the new one.
4. Stops when `record > max` or `next_leaf == 0`.

---

## 7. Performance & Verification Summary

| Metric | Result |
| :--- | :--- |
| **Insert Throughput** | **~1.59 million records/second** (10,000 16-byte records in 6.29 ms) |
| **Point Query / Range Scan** | **3.8 µs** for 100 matching records |
| **Structural Integrity** | Validated via recursive `check()` (keys strictly ordered, parent-child bound consistency) |
| **Test Suite** | 8 unit and integration tests passing (`cargo test`) |
| **Clippy Quality** | 0 warnings with `-D warnings` |
