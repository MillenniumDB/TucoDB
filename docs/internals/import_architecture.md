# Bulk Import Architecture — Quad Model Ingestion & Bottom-Up B+Tree Builder

This document outlines the architecture, data formats, and step-by-step implementation design for the high-performance **Bulk Import** subsystem in `tucodb`.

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
[ Input File (.qm) or Streaming stdin ]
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

### 3.1 Node Lines & `NodeName` Specification
```text
<NodeName> [:<Label>]* [<Key>:<Value>]*
```
Every node has a first-class identifier (`Name` / `NodeName`) so queries can reference nodes directly without matching a property. `<NodeName>` must be one of four types:

- **String** — Unquoted identifier or double-quoted string:
  - Unquoted form: matches `[A-Za-z][A-Za-z_0-9]*` (e.g. `N1`, `Alice`, `Node_1`), excluding reserved literals (`true`, `false`, `null`).
  - Quoted form: `"N1"`, `"MY NAME"`, `"Entity #42"`, `"quote: \"hi\""`, `"path\\dir"`. Double quotes are optional for valid identifiers, and `N1` and `"N1"` denote the **exact same node**. Anything outside `[A-Za-z][A-Za-z_0-9]*` (spaces, punctuation, leading digits or `_`, etc.) must be quoted, using backslash escaping (`\"`, `\\`, `\n`, `\t`, `\r`) inside quotes.
  - Stored as `STR_INL` ($\le 8$ UTF-8 bytes, not ending in U+0000) or `STR_EXT` (all others, including short names ending in NUL, so trailing NULs are kept).
- **`uint64` Node Name** — `_n<uint64>` (e.g. `_n0`, `_n1`, `_n100`, up to `18446744073709551615`):
  - Stored inline as 8 big-endian bytes under `ValueDiskType::Uint64` (zero external storage). Distinct from the quoted string `"_n1"`.
- **HEX** — `0x<hex-digits>` or `0X<hex-digits>` (e.g. `0xFACADE`, `0x01A3`, `0xABC`, `0x010203040506070809`):
  - Case-insensitive; odd digit counts are left-padded with a `0` nibble (`0xABC` $\rightarrow$ `0x0ABC` $\rightarrow$ `[0x0A, 0xBC]`), and leading `0x00` bytes are stripped (keeping `[0x00]` for zero).
  - Optimized binary storage: normalized values $\le 8$ bytes are stored inline right-aligned in `HEX_INL` (`0xFACADE` $\rightarrow$ `00 00 00 00 00 FA CA DE`), and values $> 8$ bytes are stored as raw binary bytes in External Data pages under `HEX_EXT` (half the size of storing hex characters as strings).
- **UUID** — `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (e.g. `123e4567-e89b-12d3-a456-426614174000`):
  - Case-insensitive 36-character hyphenated UUID.
  - Stored on disk as **16 raw bytes** in External Data pages under `ValueDiskType::Uuid` (with a 2-byte prefix + 6-byte file offset in the 9-byte record) instead of 36 ASCII characters.
- `:<Label>`: Zero or more labels prefixed by colon (e.g. `:Person :Author`).
- `<Key>:<Value>`: Properties with typed values (e.g. `age:30 active:true score:9.8`).

### 3.2 Edge Lines
```text
<FromNodeName> -> <ToNodeName> :<Label> [<Key>:<Value>]*
<ToNodeName>   <- <FromNodeName> :<Label> [<Key>:<Value>]*
```
- Defines a directed edge between two nodes (each identified by any valid `<NodeName>`) with a mandatory label and optional properties.
- Label and property key names are limited to 255 UTF-8 bytes. A longer name is a line warning: the rest of the line is skipped, what came before it on the line is kept, and an edge whose label is too long is not created.

### 3.3 Property Values
- **String**: Must be double-quoted (`"..."`); unquoted identifiers, bare hex literals, and bare UUIDs are rejected as property values (both at top level and inside lists/dicts). Inlined if $\le 8$ bytes and not ending in U+0000 (`STR_INL`), otherwise external file offset (`STR_EXT`).
- **Integer**: 64-bit signed integer (`INTEGER`). An optional leading `+` or `-`. A value outside the i64 range is a line error (`Integer literal '...' is out of range`), as in MQL queries: it is never stored as a Double that would silently lose digits.
- **Double**: 64-bit IEEE floating point (`DOUBLE`), with a `.` or an exponent (`2.5`, `+3e2`, `1E-5`). A literal that overflows to infinity (`1E400`) is a line error; one that underflows (`1e-400`) becomes `0`.
- **Boolean**: `true` or `false` (`BOOL`).
- **Decimal**: `decimal("19.99")` (case-insensitive): exact fixed-point with 4 fractional digits, extra digits rounded half-to-even; stored inline as `DECIMAL`. An invalid value is a line error.
- **DateTime / Date / Time**: `date("YYYY-MM-DD[tz]")`, `time("hh:mm:ss[.sss][tz]")`, `datetime("YYYY-MM-DDThh:mm:ss[.sss][tz]")` (case-insensitive, also `dateTime` and `dateTimeStamp`), stored inline in 8 bytes under `DATETIME`.
- **Lists & Dicts**: `[1, 2, "three"]` (`LIST`), `{id: 1, "name": "Alice"}` (`DICT`).

### 3.4 Input Modes, Streaming Decompression, & Error Handling
- **File import:** `tucodb import <input.qm[.bz2|.gz|.zst|.xz]> <output_db_file>` (Rust API: `BulkImporter::import_from_file`, `Database::import_from_file`). Streams `.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, and `.qm.xz` files from a `BufReader<File>` through `AutoDecompressReader` (magic-byte detection with pure-Rust `MultiBzDecoder`, `MultiGzDecoder`, `MultiZstdReader`, and `XzReader`) in 4 MB line-aligned chunks without loading the entire file into RAM.
- **In-memory string import:** `BulkImporter::import_from_str` and `Database::import_from_str` borrow external-string slices directly from `&str` with zero extra copies.
- **Streaming `stdin` / `BufRead` import:** `cat graph.qm.zst | tucodb import - <output_db_file>` or `pbzip2 -dc huge.qm.bz2 | tucodb import <output_db_file>` (Rust API: `BulkImporter::import_from_reader`, `Database::import_from_reader`). Automatically detects plain, bzip2, gzip, zstd, and xz streams via magic bytes and reads 4 MB line-aligned chunks without buffering the full uncompressed stream in RAM, preserving exact 1-based line numbers across chunk boundaries and producing byte-for-byte identical output.
- **Malformed lines:** When a syntax or value error occurs on a line, the importer prints `Warning: line <N>: <reason>` to `stderr` (and records it in `ImportSummary`), preserves any valid node/labels/properties parsed earlier on that line, and ignores the remainder of the line up to `\n`.
- **Tensor values:** Written as `tensor([1.0, 2.0])` (`FLOAT32`) or `tensor([1.0, 2.0], FLOAT64)`, as in MQL. A malformed literal, the removed string form (`tensorFloat("[...]")`), or a tensor that its key cannot store, is a line error like any other bad value: `Warning: line <N>: ...`, the rest of the line is skipped, and the import goes on. A key can store tensors of several types and dimensions (up to 256 combinations), next to values of any other type.
- **Sort spill files:** With a `temp_dir`, records past `mem_limit_tuples` go to temporary files (`src/catalog/import/spill.rs`): anonymous `tempfile`s on the operating system's file system, or files on the importer's own `Vfs` otherwise, such as the browser's OPFS pool. The latter are only created once the limit is passed.
- **Tensor layout:** While parsing, each tensor class (key, node|edge, type) spills its vectors and 16-byte slot records to temporary `.<db_name>.import-tensor-*` files next to the target database file. After the B+trees, each class is written into the database file as consecutive extents of up to 256 vector pages, followed by its directory pages (`write_tensor_extents`; layout in `docs/search_architecture.md` §5.1). Slots of a tensor replaced later in the input, and the unused tail of the last extent, go on the free chains. The spill files are removed afterwards.
- **Byte order mark:** A UTF-8 BOM (`EF BB BF`) at the very start of the input is ignored. Anywhere else it is an unexpected character.
- **Invalid UTF-8:** The input must be UTF-8. A line containing invalid UTF-8 is skipped with `Warning: line <N>: Invalid UTF-8 at byte <K> of the line; line skipped`; the rest of the input is imported. Streaming imports read raw bytes and validate each chunk once, so this costs nothing on valid input.
- **New targets only:** An import never overwrites a database. The target must be a new or empty file (any filename is accepted; existing directories are rejected). If the target file is non-empty or a `<target>-journal` is present, the import fails with `ImportTargetExists` and touches nothing; delete the old database first. The target file stays OS-locked for the whole import, so importing into a database that is open elsewhere fails with `DatabaseLocked`. If an import fails partway, it removes the files it wrote (and any newly created empty parent directories), so the target can be retried. `Database::create` applies the same rule.
- **Durable on success:** before an import reports success it syncs the database file, then its parent directory, then the parent of each directory the import created (`Vfs::make_new_files_durable`, shared with `Database::create`). A power loss after the import returns cannot take the database away (S11).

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
   - `MAX_RECORDS = (4096 - 8) / (N + 4)` (the header, `MAX_RECORDS + 1` children and `MAX_RECORDS` keys must all fit in the page).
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
