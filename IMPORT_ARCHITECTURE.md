# Bulk Import Architecture — Quad Model Ingestion & Bottom-Up B+Tree Builder

This document outlines the architecture, data formats, and step-by-step implementation design for the high-performance **Bulk Import** subsystem in `rust-db`.

---

## 1. Overview & Motivation

Single-record insertion into B+Trees has $O(\log N)$ random I/O overhead per record, triggers frequent leaf and directory page splits, and leaves leaf pages at roughly 50%–67% fill factor.

The **Bulk Import** engine builds the graph database bottom-up:
1. **Single-Pass Parser**: Parses the input graph file using a finite state machine, emitting records into 6 intermediate streams while streaming external strings directly to disk.
2. **Permutation & Sorter**: Permutes column orderings to produce all 14 B+Tree index streams, sorts them lexicographically, and removes duplicates.
3. **Bottom-Up B+Tree Builder (`bulk_load`)**: Sequentially writes compressed leaf pages at ~100% capacity and constructs directory levels upward without page splits.
4. **Catalog Finalization**: Writes Page 0 and chained continuation pages containing dictionary entries, exact node/edge statistics, and root pointers.

---

## 2. Pipeline Diagram

```text
[ Input Text File (.txt / .mql) ]
               │
               ▼
   [ Quad Model Lexer & FSM ]
               │
   ┌───────────┴──────────────────────────────┐
   │                                          │
   ▼                                          ▼
[ External String Writer ]         [ 6 Intermediate Streams ]
  - LEB128 Length Prefixes           - node_name (15B)
  - Chained String Pages (4096B)     - node_label (10B)
  - Ext2ID Mapping (16B)             - node_key_value (19B)
                                     - edge_key_value (19B)
                                     - from_to_label_edge (22B)
                                     - ext2id (16B)
                                              │
                                              ▼
                             [ Permutations & Lexicographical Sort ]
                               - Reorders columns for each index
                               - Tally label / key stats on the fly
                                              │
                                              ▼
                             [ Bottom-Up B+Tree Builder ]
                               - Dense Leaf Page Packing (BitSet prefix)
                               - Recursive Directory Routing Keys
                                              │
                                              ▼
                             [ 14 B+Tree Indexes on Disk ]
                                              │
                                              ▼
                             [ Catalog & Page 0 Finalization ]
                               - Magic Number & Versions
                               - 14 Root Page IDs
                               - String Pointers & Free-List
                               - Serialized Dictionaries & Counts
```

---

## 3. Quad Model Grammar & Lexer

The input format is line-oriented, representing nodes and directed labeled edges with properties:

### 3.1 Node Lines
```text
<NodeId> [:<Label>]* [<Key>:<Value>]*
```
- `<NodeId>`:
  - Alphanumeric Identifier: `Alice`, `Node_1`
  - Quoted String: `"Alice Cooper"`, `"Entity #42"`
  - Hex Identifier: `0x1A2B3C4D`
  - UUID: `123e4567-e89b-12d3-a456-426614174000`
  - Anonymous Node: `_a1`, `_a100`
- `:<Label>`: Zero or more labels prefixed by colon (e.g. `:Person :Author`).
- `<Key>:<Value>`: Properties with typed values (e.g. `age:30 active:true score:9.8`).

### 3.2 Edge Lines
```text
<FromNodeId> -> <ToNodeId> :<Label> [<Key>:<Value>]*
<ToNodeId>   <- <FromNodeId> :<Label> [<Key>:<Value>]*
```
- Defines a directed edge between two nodes with a mandatory label and optional properties.

### 3.3 Property Values
- **String**: Inlined if $\le 8$ bytes (`STR_INL`), otherwise external file offset (`STR_EXT`).
- **Integer**: 64-bit signed integer (`INTEGER`).
- **Double**: 64-bit IEEE floating point (`DOUBLE`).
- **Boolean**: `true` or `false` (`BOOL`).
- **DateTime**: `dateTime("...")`, `date("...")`, `time("...")` (`DATETIME`).
- **Lists**: `[1, 2, "three"]` (`LIST`).

---

## 4. The 14 Property Graph B+Tree Indexes

The 6 base streams are transformed into the 14 B+Trees via column permutations:

| Target Tree | Stream | Record Size | Permutation Order | Stats Collected |
| :--- | :--- | :--- | :--- | :--- |
| **`ext2id`** | `ext2id` | `Record<16>` | `[0..16]` (Identity) | — |
| **`node_name`** | `node_name` | `Record<15>` | `NodeId (6B) + Value (9B)` | `node_count` |
| **`name_node`** | `node_name` | `Record<15>` | `Value (9B) + NodeId (6B)` | — |
| **`node_label`** | `node_label` | `Record<10>` | `NodeId (6B) + LabelId (4B)` | `node_label_count` |
| **`label_node`** | `node_label` | `Record<10>` | `LabelId (4B) + NodeId (6B)` | Node count per label |
| **`node_key_value`** | `node_key_value` | `Record<19>` | `NodeId (6B) + KeyId (4B) + Value (9B)` | `node_key_count` |
| **`key_value_node`** | `node_key_value` | `Record<19>` | `KeyId (4B) + Value (9B) + NodeId (6B)` | Node count per key |
| **`edge_key_value`** | `edge_key_value` | `Record<19>` | `EdgeId (6B) + KeyId (4B) + Value (9B)` | `edge_key_count` |
| **`key_value_edge`** | `edge_key_value` | `Record<19>` | `KeyId (4B) + Value (9B) + EdgeId (6B)` | Edge count per key |
| **`from_to_label_edge`** | `from_to_label_edge` | `Record<22>` | `From (6B) + To (6B) + Label (4B) + Edge (6B)` | `edge_count` |
| **`to_label_from_edge`** | `from_to_label_edge` | `Record<22>` | `To (6B) + Label (4B) + From (6B) + Edge (6B)` | — |
| **`label_from_to_edge`** | `from_to_label_edge` | `Record<22>` | `Label (4B) + From (6B) + To (6B) + Edge (6B)` | Edge count per label |
| **`label_to_from_edge`** | `from_to_label_edge` | `Record<22>` | `Label (4B) + To (6B) + From (6B) + Edge (6B)` | — |
| **`edge_from_to_label`** | `from_to_label_edge` | `Record<22>` | `Edge (6B) + From (6B) + To (6B) + Label (4B)` | — |

---

## 5. Bottom-Up B+Tree Bulk Loading Algorithm

### 5.1 Leaf Page Packing (`BPTLeafWriter`)
Given a sorted sequence of records:
1. Initialize a new leaf page buffer.
2. Determine common prefix columns using `BitSet<N>` (bit $i = 1$ if column $i$ matches the first record in the leaf).
3. Compute compressed page size:
   $$\text{Size} = 8 + \lceil N / 8 \rceil + \text{count\_ones} + k \times (N - \text{count\_ones})$$
4. When adding the next record would exceed 4096 bytes:
   - Finalize current page: write `value_count` at offset 0, `next_leaf` pointer at offset 4, bitset, redundant bytes, and unique record bytes.
   - Flush leaf page to disk.
   - Emit separator routing key (the first record of the next leaf) to the directory builder.

### 5.2 Directory Node Building (`BPTDirWriter`)
1. Directory pages maintain keys and child pointers:
   - `MAX_RECORDS = (4096 - 4) / (N + 4)`.
   - `children: [i32; MAX_RECORDS + 1]`: positive for leaf page numbers, negative for directory page numbers (`-child_idx`).
2. Keys emitted from leaf splits are appended to the lowest directory level.
3. When a directory node fills, it splits and emits a separator key to the level above.
4. If the root directory node splits, a new root level is allocated.
5. Directory pages are buffered in memory and flushed once all leaves are written, automatically updating child pointers with their final file offsets.

---

## 6. Implementation Roadmap

- **Milestone 1**: `BPlusTree::bulk_load` bottom-up builder in `src/storage/bplus_tree/bulk_load.rs`.
- **Milestone 2**: In-memory / external stream sorter and permutation engine (`SortBuffer<N>`).
- **Milestone 3**: Quad Model tokenizer and FSM parser.
- **Milestone 4**: Full bulk importer pipeline orchestrator and Page 0 finalizer (`src/catalog/import/`).
- **Milestone 5**: Integration tests and benchmark comparison with single-record inserts.
