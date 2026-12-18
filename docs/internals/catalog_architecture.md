# Graph Catalog & Storage Architecture Specification

This document presents the detailed architectural design for porting the **Catalog** and **Graph Storage Subsystem** from the C++ reference (`src-cpp`) into the Rust database engine.

---

## 1. High-Level Design Principles

The database follows a **single-file-per-graph** architecture where all data structures required to operate a full property graph live within a single `.db` file managed by the [`BufferManager`](../../src/storage/buffer_manager.rs).

Every 4096-byte page in the graph file belongs to one of three categories:
1. **Catalog Pages**:
   - **Page 0** is always the **Catalog Root**. It holds the database magic number, versioning, root page IDs for 14 predefined B+Trees, pointers to the string collection, graph statistics, and the beginning of the label/property-key dictionary.
   - **Continuation Catalog Pages**: Chained from Page 0 via a 4-byte pointer at the end of the page (`offset 4092`) when dictionary entries and statistics exceed Page 0.
2. **B+Tree Pages**:
   - Internal directory nodes (`BPlusTreeDir`) and leaf nodes (`BPlusTreeLeaf`) for the 14 predefined index trees.
3. **String / Byte Collection Pages**:
   - Storage for arbitrary-length byte arrays (strings, UUIDs, external binaries, complex objects).
   - If a string exceeds the remaining space on a page, byte offsets `0..4` of the page point to a continuation page.

```mermaid
flowchart TD
    subgraph GraphFile["Single Graph Database File (*.db)"]
        direction TB
        P0["Page 0: Catalog Root Header\n(Magic, 14 B+Tree Roots, Str Pointers, Stats, Dict)"]
        
        subgraph CatCont["Catalog Continuation Pages"]
            P_Cat["Page K: Catalog Continuation\n(More Labels/Keys)"]
        end

        subgraph BPT["B+Tree Pages (Dir & Leaf)"]
            T1["NodeName BPT<15>"]
            T2["NameNode BPT<15>"]
            T3["NodeLabel BPT<10>"]
            T4["LabelNode BPT<10>"]
            T5["NodeKeyValue BPT<19>"]
            T6["KeyValueNode BPT<19>"]
            T7["EdgeKeyValue BPT<19>"]
            T8["KeyValueEdge BPT<19>"]
            T9["EdgeFromToLabel BPT<22>"]
            T10["FromToLabelEdge BPT<22>"]
            T11["ToLabelFromEdge BPT<22>"]
            T12["LabelFromToEdge BPT<22>"]
            T13["LabelToFromEdge BPT<22>"]
            T14["Ext2ID BPT<16> (String Index)"]
        end

        subgraph StrPool["String / Byte Collection Pages"]
            S1["String Page A\n[NextPage: 4B | Payload...]"]
            S2["String Page B (Chained Continuation)\n[NextPage: 4B | Payload...]"]
        end
    end

    P0 -- "offset 4092" --> P_Cat
    P0 -- "offsets 12..67" --> BPT
    P0 -- "offsets 68..75" --> S1
    S1 -- "offset 0..4" --> S2
    T14 -. "file_offset (6B)" .-> S1
```

---

## 2. Page 0: Catalog Root Header Layout

Page 0 is partitioned into fixed-offset control areas followed by variable-length statistics and metadata:

```
+--------------------+---------+------------------------+-------------------+--------------------+------------------------+
| Magic (8 B)        | Ver(4B) | B+Tree Roots (56 B)    | Str Ptrs (12 B)   | Stats (56 B)       | Dict Items & Stats     |
| 0x100DECADE5DBEBDD | 1.0.0.0 | 14 B+Tree root page IDs| first, last, gc   | node/edge counts   | (labels & keys)        |
+--------------------+---------+------------------------+-------------------+--------------------+------------------------+
0                    8         12                       68                  80                   136                   4092 4096
                                                                                                                        |   |
                                                                                                    Next Catalog Page --+---+
```

### Exact Byte Offsets:

| Offset Range | Field Name | Type | Description |
| :--- | :--- | :--- | :--- |
| **0 – 7** | `MAGIC_NUMBER` | `u64` | `0x100DECADE5DBEBDD` |
| **8** | `MAJOR_VERSION` | `u8` | Format version major (`1`) |
| **9** | `MINOR_VERSION` | `u8` | Format version minor (`0`) |
| **10** | `PATCH_VERSION` | `u8` | Format version patch (`0`) |
| **11** | `UNUSED` | `u8` | Padding byte |
| **12 – 15** | `OFFSET_BPT_NODE_NAME` | `u32` | Root page ID for `NodeName` (`Record<15>`) |
| **16 – 19** | `OFFSET_BPT_NAME_NODE` | `u32` | Root page ID for `NameNode` (`Record<15>`) |
| **20 – 23** | `OFFSET_BPT_NODE_LABEL` | `u32` | Root page ID for `NodeLabel` (`Record<10>`) |
| **24 – 27** | `OFFSET_BPT_LABEL_NODE` | `u32` | Root page ID for `LabelNode` (`Record<10>`) |
| **28 – 31** | `OFFSET_BPT_NODE_KEY_VALUE` | `u32` | Root page ID for `NodeKeyValue` (`Record<19>`) |
| **32 – 35** | `OFFSET_BPT_KEY_VALUE_NODE` | `u32` | Root page ID for `KeyValueNode` (`Record<19>`) |
| **36 – 39** | `OFFSET_BPT_EDGE_KEY_VALUE` | `u32` | Root page ID for `EdgeKeyValue` (`Record<19>`) |
| **40 – 43** | `OFFSET_BPT_KEY_VALUE_EDGE` | `u32` | Root page ID for `KeyValueEdge` (`Record<19>`) |
| **44 – 47** | `OFFSET_BPT_EDGE_FROM_TO_LABEL` | `u32` | Root page ID for `EdgeFromToLabel` (`Record<22>`) |
| **48 – 51** | `OFFSET_BPT_FROM_TO_LABEL_EDGE` | `u32` | Root page ID for `FromToLabelEdge` (`Record<22>`) |
| **52 – 55** | `OFFSET_BPT_TO_LABEL_FROM_EDGE` | `u32` | Root page ID for `ToLabelFromEdge` (`Record<22>`) |
| **56 – 59** | `OFFSET_BPT_LABEL_FROM_TO_EDGE` | `u32` | Root page ID for `LabelFromToEdge` (`Record<22>`) |
| **60 – 63** | `OFFSET_BPT_LABEL_TO_FROM_EDGE` | `u32` | Root page ID for `LabelToFromEdge` (`Record<22>`) |
| **64 – 67** | `OFFSET_BPT_EXT2ID` | `u32` | Root page ID for string deduplication `Ext2ID` (`Record<16>`) |
| **68 – 71** | `OFFSET_FIRST_STR_PAGE` | `u32` | First page of the string collection (`0` if none) |
| **72 – 75** | `OFFSET_LAST_STR_PAGE` | `u32` | Most recent string page where appends occur |
| **76 – 79** | `OFFSET_GC_PAGE` | `u32` | Head of the free/garbage-collected page list |
| **80 – 87** | `OFFSET_NODE_COUNT` | `u64` | Total living nodes |
| **88 – 95** | `OFFSET_EDGE_COUNT` | `u64` | Total living edges |
| **96 – 103** | `OFFSET_NODE_LABEL_COUNT` | `u64` | Total node-label bindings |
| **104 – 111** | `OFFSET_NODE_KEY_COUNT` | `u64` | Total node properties |
| **112 – 119** | `OFFSET_EDGE_KEY_COUNT` | `u64` | Total edge properties |
| **120 – 127** | `OFFSET_DELETED_NODES` | `u64` | Cumulative deleted nodes |
| **128 – 135** | `OFFSET_DELETED_EDGES` | `u64` | Cumulative deleted edges |
| **136 – 4091**| `OFFSET_START_STATS` | `[u8]` | Serialized label & property key metadata entries |
| **4092 – 4095**| `OFFSET_NEXT_CATALOG_PAGE`| `u32` | Next catalog page (`0` = end of catalog) |

### Format Version Compatibility (`GraphCatalog::open`)

When opening an existing database, `GraphCatalog::open` validates `MAGIC_NUMBER` first and then enforces the Page 0 `FormatVersion` (`major.minor.patch`) against `CURRENT_FORMAT_VERSION`:

- **`major` must match** (`file.major == engine.major`): breaking on-disk layout changes require a major bump; both older and newer major versions fail with `DatabaseError::IncompatibleFormatVersion`.
- **`minor <= engine.minor`**: backward-compatible additions (such as new value tags or stat entry types) increment `minor`; an older engine refuses to open a newer-minor database to avoid silently misreading unknown tags.
- **`patch` is always compatible** within a matching `(major, minor)`.

---

## 3. Predefined Property Graph B+Trees

To support bidirectional and type-filtered graph queries at $O(\log N)$ speed, 14 specialized B+Trees are maintained:

| Index Name | Record Size | Key Components (Bytes) | Primary Query Workload |
| :--- | :---: | :--- | :--- |
| **NodeName** | `15` | `NodeID (6) + Value (9)` | Retrieve name/identifier of a known node |
| **NameNode** | `15` | `Value (9) + NodeID (6)` | Lookup node ID by name/literal value |
| **NodeLabel** | `10` | `NodeID (6) + LabelID (4)` | Get all labels of a specific node |
| **LabelNode** | `10` | `LabelID (4) + NodeID (6)` | Find all nodes having a given label |
| **NodeKeyValue** | `19` | `NodeID (6) + KeyID (4) + Value (9)` | Get properties of a specific node |
| **KeyValueNode** | `19` | `KeyID (4) + Value (9) + NodeID (6)` | Find nodes with property `key = value` |
| **EdgeKeyValue** | `19` | `EdgeID (6) + KeyID (4) + Value (9)` | Get properties of a specific edge |
| **KeyValueEdge** | `19` | `KeyID (4) + Value (9) + EdgeID (6)` | Find edges with property `key = value` |
| **EdgeFromToLabel** | `22` | `EdgeID (6) + From (6) + To (6) + LabelID (4)` | Inspect edge endpoints and label by EdgeID |
| **FromToLabelEdge** | `22` | `From (6) + To (6) + LabelID (4) + EdgeID (6)` | Outgoing graph traversal: $u \to v$ |
| **ToLabelFromEdge** | `22` | `To (6) + LabelID (4) + From (6) + EdgeID (6)` | Incoming graph traversal: $v \leftarrow u$ |
| **LabelFromToEdge** | `22` | `LabelID (4) + From (6) + To (6) + EdgeID (6)` | Outgoing traversal filtered by edge label |
| **LabelToFromEdge** | `22` | `LabelID (4) + To (6) + From (6) + EdgeID (6)` | Incoming traversal filtered by edge label |
| **Ext2ID** | `16` | `Len (2) + Hash (8) + FileOffset (6)` | External string deduplication & lookup |

### The 9-Byte Value Format
All property values and node names (`NodeName`) in the index records use a uniform **9-byte format** (`ValueDiskType` tag byte + 8-byte payload):
- **Byte 0 (`ValueDiskType`)**: Type tag.
  - `StrInl` (`0x00`): Short string (UTF-8 length $\le 8$, last byte not U+0000). Bytes `1..8` contain raw UTF-8 characters (right zero-padded). Zero external storage required. A short string ending in NUL would be ambiguous with the padding, so it is stored as `StrExt` instead (`Value::str_fits_inline`); `StrExt` prefixes are zero-padded for such 1-byte strings.
  - `StrExt` (`0x01`): External string (UTF-8 length $> 8$). Bytes `1..2` contain the first 2 bytes (for quick prefix checks), bytes `3..8` contain a **48-bit big-endian file offset** pointing into External Data pages.
  - `HexInl` (`0x02`): Inline hexadecimal node name ($\le 8$ normalized bytes). Bytes `1..8` store the raw bytes right-aligned (left zero-padded; e.g., `0xFACADE` $\rightarrow$ `00 00 00 00 00 FA CA DE`).
  - `HexExt` (`0x03`): External hexadecimal node name ($> 8$ normalized bytes). Bytes `1..2` store the first 2 raw bytes, bytes `3..8` store a 48-bit offset to the **raw binary bytes** in External Data pages.
  - `Uuid` (`0x04`): UUID node name. Bytes `1..2` store the first 2 raw UUID bytes, bytes `3..8` store a 48-bit offset to the **16 raw bytes** in External Data pages (instead of 36 ASCII characters).
  - `Integer` (`0x05`): Order-preserving signed 64-bit integer (`((v as u64) ^ (1 << 63)).to_be_bytes()`) in bytes `1..8`, ensuring unsigned B+Tree byte order matches numeric order across negatives, zero, and positives.
  - `Decimal` (`0x06`): Order-preserving fixed-point `i64` count of `10^-4` units (4 fractional digits, so `2.75` is `27500`; see [`decimal.rs`](../../src/catalog/decimal.rs)), encoded as `((v as u64) ^ (1 << 63)).to_be_bytes()` in bytes `1..8`.
  - `Double` (`0x07`): Order-preserving 64-bit IEEE-754 floating-point encoding in bytes `1..8` (`-0.0` canonicalized to `+0.0`; negative floats invert all 64 bits, non-negative floats flip the sign bit) so unsigned B+Tree key order matches numeric order (`-inf < -10.0 < 0.0 < 10.0 < +inf`).
  - `Bool` (`0x08`): Boolean payload (`0` or `1` in byte 1).
  - `DateTime` (`0x09`): 64-bit packed XSD temporal payload (`date`, `time`, `dateTime`) in bytes `1..8` (big-endian): bit 63 domain (`0` = date/datetime, `1` = time), bits 62..12 UTC instant in milliseconds, bit 11 subkind (`0` = date/time, `1` = datetime), bits 10..0 timezone offset (`0` = none, `1..=1681` = `-14:00..=+14:00` in 1-minute steps).
  - `List` (`0x0A`): External serialized list (`0x00, 0x00` + 48-bit file offset).
  - `Dict` (`0x0B`): External serialized dictionary (`0x00, 0x00` + 48-bit file offset).
  - `Invalid` (`0x0C`): Null / sentinel value.
  - `Uint64` (`0x0D`): Unsigned 64-bit integer node name (`_n<uint64>`) stored inline as big-endian `u64` in bytes `1..8`.
  - `TensorF32` / `TensorF64` (`0x20` / `0x21`): Tensor reference (dimension - 1 in 2 bytes, 2 hash bytes, 4-byte slot id in the tensor store of that type; see `docs/internals/search_architecture.md`). The old tensor format used `0x0E` / `0x0F`, with another layout.
  - `Node` / `Edge` / `Label` / `Key` (`0x10`–`0x13`): A reference to a graph object stored as a property value (for example `SET ?a.ref = ?b`), the id as big-endian `u64` in bytes `1..8`, so records sort by id. Values stored before these tags existed used the `Integer` tag and still read back as integers (C7).
- **Lists and dicts** are canonical: a nested `Double` is written with `-0.0` as `+0.0` and every NaN as the one quiet NaN, matching `==` and `Hash`, so equal collections share one deduplicated blob (C8).

See [docs/internals/storage.md](storage.md) for the full `NodeName` specification and normalization rules.

---

## 4. String & Byte Collection Architecture

Arbitrary-length strings or raw byte arrays are stored in dedicated collection pages.

### 4.1 Page Structure (4096 Bytes)
```
+--------------------------------+-------------------------------------------------------+
| NEXT_PAGE (4 Bytes, u32)       | PAYLOAD DATA (Bytes 4 .. 4096)                        |
| Pointer to continuation page   | Strings / Blobs packed contiguously                   |
+--------------------------------+-------------------------------------------------------+
0                                4                                                       4096
```

### 4.2 String Record Packing & Multi-Page Spanning
Every stored string begins at a 64-bit `file_offset` (encoded into 48 bits in `Record<16>`):
- $\text{page\_number} = \lfloor \text{file\_offset} / 4096 \rfloor$
- $\text{page\_offset} = \text{file\_offset} \pmod{4096}$

```mermaid
sequenceDiagram
    participant C as Caller / Query
    participant S1 as String Page A (Offset: 4010)
    participant S2 as String Page B (Continuation)

    C->>S1: Read at page_offset 4010
    Note over S1: Decode size (e.g. 200 bytes)<br/>Only 82 bytes remain before 4096
    S1-->>C: Returns first 82 bytes
    Note over S1: Read next_page pointer at offset 0..4
    C->>S2: Read page B starting at byte 4
    S2-->>C: Returns remaining 118 bytes
```

1. **Length Prefix**: Encoded at `page_offset` using compact variable-length bytes (1 byte for $\le 127$, 2 bytes for $\le 16383$, etc.).
2. **First Chunk**: Reads up to $4096 - (\text{page\_offset} + \text{bytes\_for\_len})$ bytes.
3. **Continuation Pages**: If $\text{remaining} > 0$, the engine follows `page.bytes[0..4]` to the next page. In continuation pages, payload **always begins at offset 4**, reserving bytes `0..4` for the next continuation link.

### 4.3 Deduplication via `Ext2ID`
Before writing a new external string:
1. Compute `len16 = min(str.len(), u16::MAX)` and `hash = hash64(str)`.
2. Probe `Ext2ID` in range `[len, hash, 0]` to `[len, hash, 0xFFFFFFFFFFFF]`.
3. If found and byte-for-byte identical, return the existing `file_offset`.
4. If not found: append string to `last_string_page`, record its `file_offset`, and insert `(len, hash, file_offset)` into `Ext2ID`.

---

## 5. Catalog Dictionary, Statistics & Secondary Index Registry

At Page 0 (starting at `OFFSET_START_STATS = 136` and continuing across `next_catalog_page` links), metadata items for labels, property keys, and registered secondary indexes are stored sequentially in a tagged TLV stream:

### 5.1 Label & Property Key Entries (`StatType::Label = 0x01`, `StatType::Key = 0x02`)
```text
+-----------+------------+-----------------+----------+------------------+------------------+
| TYPE (1B) | LEN (2B)   | NAME (LEN B)    | ID (4B)  | NODE_COUNT (8B)  | EDGE_COUNT (8B)  |
+-----------+------------+-----------------+----------+------------------+------------------+
```
Label and key names are limited to `MAX_NAME_BYTES = 255` UTF-8 bytes (`stats::check_name_len`), so every entry fits in one catalog page. New longer names are rejected: as a line warning on import, and as a `SchemaError` by `get_or_create_label_id` / `get_or_create_key_id` at runtime. The check runs before the in-memory catalog is changed.
- `TYPE`:
  - `0x00` (`PAGE_END`): End of entries on this page. If `page.bytes[4092..4096] != 0`, jump to that continuation page.
  - `0x01` (`LABEL`): Label definition (`id: u32`, name, occurrence counts).
  - `0x02` (`KEY`): Property key definition (`id: u32`, name, occurrence counts).
  - `0x03` (`SECONDARY_INDEX`): Persistent descriptor for a dynamically registered secondary index (`SecondaryIndexMeta`).
- In-Memory Cache: During `GraphCatalog::open()`, these items are loaded into bidirectional hash maps (`name <-> id`), vectors (`id -> name`), and `secondary_indexes` for $O(1)$ lookups during query planning.

### 5.2 Secondary Index Registry Entry (`StatType::SecondaryIndex = 0x03`)
Stores extensible descriptors (`SecondaryIndexMeta` in [`src/catalog/stats.rs`](../../src/catalog/stats.rs)) for future `TextTrie`, `BM25`, `VectorHNSW`, `VectorIVF`, and `PropertyBTree` indexes without altering Page 0's fixed header offsets:

```text
+------+---------+---------+--------+---------+-----------+------------+---------------+--------------+-------------+------------+-----------+
| 0x03 | NAME_LN | NAME    | ID(4B) | KIND(1B)| TARGET(1B)| KEY_LN(2B) | KEY_OR_LABEL  | ROOT_PG(4B)  | AUX_PG(4B)  | CFG_LN(2B) | CONFIG    |
+------+---------+---------+--------+---------+-----------+------------+---------------+--------------+-------------+------------+-----------+
```

* **`IndexKind`**: `TextTrie (1)`, `Bm25 (2)`, `VectorHnsw (3)`, `VectorIvf (4)`, `PropertyBTree (5)`.
* **`IndexTarget`**: `NodeProperty (1)`, `EdgeProperty (2)`, `NodeLabel (3)`, `EdgeLabel (4)`, `Graph (5)`.
* **Live Mutation Hooks**: Runtime index implementations register via `GraphCatalog::attach_index_hook` (implementing [`SecondaryIndex`](../../src/catalog/index_hook.rs)) to receive `MutationEvent` notifications and `on_commit` / `on_rollback` callbacks inside the active transaction.

### 5.3 Unified Free-Page Reclamation (`PageAllocator`)
[`PageAllocator`](../../src/catalog/page_allocator.rs) manages the intrusive singly-linked free-list stack headed by `OFFSET_GC_PAGE` in Page 0 (bytes `76..79`):
* `StringManager`, `CatalogStats::save_to_pages_with_allocator` (which reuses existing catalog continuation pages and returns excess continuation pages to the free list), and `BPlusTree` splits (via `BufferManager::allocate_page`) all share the same free-page pool so repeated updates and catalog saves do not leak pages.
* **One owner, one lock:** the list operations live in `BufferManager` (`pop_free_page`, `push_free_page`, `free_page_count`) under its `gc_lock`. `PageAllocator` and `BufferManager::allocate_page` only delegate to them, so every instance (including the ones `StringManager::new` and `CatalogStats::save_to_pages` construct) and every B+Tree split serialize on the same lock. Separate locks once let two paths pop the same page (S9).

See [docs/internals/transactions_and_updates.md](transactions_and_updates.md) for transactional CRUD, rollback journal mechanics, and `GraphCatalog::reload_in_memory_state()`.

---

## 6. Identified Design Improvements for the Rust Implementation

Examining the original C++ implementation reveals five key architectural improvements to incorporate in Rust:

### 1. Active Write Cursor in Page 0
* **Issue in C++**: Page 0 stored `OFFSET_FIRST_STR_PAGE` and `OFFSET_LAST_STR_PAGE`, but **not the current byte write offset** in that last page. Appending a string required either re-scanning from byte 4 of the last page or creating a new page every session.
* **Rust Improvement**: Reserve bytes 76–77 for `u16 current_string_page_offset`. This allows instant, contiguous appending of new strings without scanning.

### 2. Free-List Garbage Collection for Recycled Pages
* **Issue in C++**: Bytes 76–79 (`OFFSET_GC_PAGE`) were reserved as a `// garbage collector block linked_list?`, but never implemented. Deleting nodes/edges left unlinked pages orphaned.
* **Rust Improvement**: Implement a free-page list:
  - Header in Page 0 stores `free_page_head: u32`.
  - When a page is freed, write the current `free_page_head` into its first 4 bytes, and update Page 0's head.
  - When `append_page` is called, check `free_page_head` first before extending the physical file.

### 3. Concurrency & Transaction-Safe Catalog
* **Issue in C++**: `GraphCatalog` relied on raw pointers and an unsynchronized `catalog_root` page with no locking around dictionary insertions.
* **Rust Improvement**: Wrap `GraphCatalog` state with read-optimized concurrency:
  - Cache dictionaries in an `ArcSwap` or `RwLock<CatalogDictionaries>`.
  - Readers look up label/key IDs lock-free or under shared locks without disk accesses.
  - Adding a new label or key acquires an exclusive write lock on the catalog page, appends the entry, and marks the page dirty.

### 4. Hash Function Standardization for `Ext2ID`
* **Issue in C++**: Used a custom C-string hash wrapper.
* **Rust Improvement**: Use **xxHash64** or **SeaHash** — deterministic, platform-independent, extremely fast (over 10 GB/sec), and resistant to collisions.

### 5. Safe, Idiomatic Value Model
* **Rust Improvement**: A strongly-typed enum `Value`:
  ```rust
  pub enum Value {
      String(String),
      Integer(i64),
      Float(f64),
      Boolean(bool),
      Uuid([u8; 16]),
      Bytes(Vec<u8>),
  }
  ```
  With zero-copy disk conversions:
  - `Value::encode_disk(&self, strings: &mut StringManager) -> Result<[u8; 9]>`
  - `Value::decode_disk(bytes: &[u8; 9], strings: &StringManager) -> Result<Value>`

---

## 7. Proposed Rust Module Structure

```
src/
├── catalog/
│   ├── mod.rs             // GraphCatalog & global Catalog registry
│   ├── header.rs          // Page 0 constants, layout reading/writing
│   ├── strings.rs         // String/Byte Collection manager (spanning, Ext2ID)
│   ├── value.rs           // 9-byte Value tagged union & ValueDiskType
│   ├── stats.rs           // Graph stats & Label/Key dictionaries
│   └── ids.rs             // NodeId, EdgeId, LabelId, KeyId newtypes
├── storage/
│   ├── buffer_manager.rs  // Buffer pool with clock eviction
│   ├── page.rs            // PageGuard, PageId
│   └── bplus_tree/        // Record<N>, BPlusTree<N>, Leaf, Dir, Iter
```

---

## 8. Questions for Review

Before proceeding with the implementation, please review the following points:
1. **Dynamic Catalog Creation**: Would you like the catalog to support initializing a **brand new empty graph** from scratch (creating Page 0 and empty root pages for the 14 B+Trees), or are you primarily focusing on opening and operating an existing database file?
2. **String Spill Strategy**: Do you agree with adding the 2-byte active write offset in Page 0 so new strings append contiguously without scanning the last page?
3. **Predefined B+Trees**: Are all 14 B+Trees listed above desired for the property graph model, or would you like to start with a subset?
