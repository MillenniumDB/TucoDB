# Importing Data

The quickest way to load a large graph is a **bulk import** from a Quad Model (`.qm`) text file.
An import builds every index from sorted data, so it is much faster than running `INSERT`s.

An import always creates a **new** single-file database. The target file must not exist yet or
must be empty (any filename is accepted — `.db` is conventional, and TucoDB checks the magic
number rather than the extension). To add data to an existing database, use MQL `INSERT`
([MQL reference](../reference/mql.md#updates)).

## The `.qm` format

One node or one edge per line:

```text
<node>  [:Label]...  [key:value]...
<from> -> <to>  :Label  [key:value]...
<to>   <- <from> :Label [key:value]...
```

Example:

```text
Ada   :Person :Scientist name:"Ada Lovelace" born:1815 tags:["math", "computing"]
Alan  :Person name:"Alan Turing" born:1912 doc:tensor([0.12, 0.80, 0.05])
Ada  -> Alan :Inspired
Alan -> Ada  :Cites year:1950 weight:0.5
```

- A node can appear on several lines; their labels and properties are combined.
- An edge needs exactly one label. Edges can have properties too.
- A node that only appears in an edge is created without labels or properties.

### Node names

Every node has a name that identifies it, which queries can use directly (`MATCH (Ada)-[...]`).
A name can be:

| Kind | Examples | Notes |
| :--- | :--- | :--- |
| Identifier | `Ada`, `N1`, `node_42` | Letters, digits and `_`, starting with a letter. `true`, `false` and `null` are reserved. |
| Quoted string | `"Ada Lovelace"`, `"Entity #42"` | Any text. Escapes: `\"`, `\\`, `\n`, `\t`, `\r`. `N1` and `"N1"` are the same node. |
| Number | `_n0`, `_n42` | A 64-bit unsigned number. Not the same node as `"_n42"`. |
| Hex | `0xFACADE` | Stored as binary. |
| UUID | `123e4567-e89b-12d3-a456-426614174000` | Stored as 16 bytes. |

### Property values

| Type | Examples |
| :--- | :--- |
| String | `"hello"` (must be quoted) |
| Integer | `42`, `-7` (64-bit) |
| Float | `2.5`, `1e-5`, `+3E2` (64-bit) |
| Boolean | `true`, `false` |
| Decimal | `decimal("19.99")`: exact, 4 decimal places |
| Date and time | `date("2024-05-01")`, `time("13:45:00")`, `datetime("2024-05-01T13:45:00Z")` |
| List | `[1, 2, "three"]` |
| Map | `{id: 1, "name": "Ada"}` |
| Vector | `tensor([0.1, 0.2])` (32-bit floats), `tensor([0.1, 0.2], FLOAT64)`; 2 to 65,536 numbers |

Label and property names can be up to 255 bytes.

### Errors in the input

A line with a syntax error or an invalid value prints `Warning: line <N>: <reason>`. Whatever was
valid before the error on that line is kept, the rest of the line is skipped, and the import
continues. The input must be UTF-8; a line with invalid UTF-8 is skipped.

## Running an import

### Command line

```bash
tucodb import data.qm my_graph.db
tucodb import data.qm.bz2 my_graph.db                         # .bz2, .gz, .zst, and .xz decompress in a streaming pipeline
tucodb import data.qm.zst my_graph.db
tucodb import data.qm.xz my_graph.db
curl -sL https://example.com/data.qm.zst | tucodb import - my_graph.db  # stream through stdin
tucodb import --temp-dir /tmp/sort data.qm.zst my_graph.db    # data larger than memory
```

Large imports sort in memory until `--mem-limit` tuples (default 2,000,000), then write sorted
runs to `--temp-dir`. Without `--temp-dir`, everything is sorted in memory. See the
[command-line guide](cli.md#import-create-a-database-from-a-qm-file).

### From code

| Interface | Call |
| :--- | :--- |
| Rust | `Database::import_from_file(qm_path, db_path, ImportConfig::default(), DatabaseConfig::default())`; also `import_from_reader` and `import_from_str` |
| Python | `tucodb.import_file("data.qm", "my_graph.db", temp_dir=None, mem_limit_tuples=2_000_000)`, `tucodb.import_stdin("my_graph.db")` |
| Node.js | `importFile` / `importFileAsync("data.qm", "my_graph.db", { tempDir, memLimitTuples })`, `importStdin` / `importStdinAsync` |
| Browser | `importQm(source, "/graphs/my_graph.db", { onProgress })`, `importQmAndOpen(...)`. `source` is the text, or a `File` or `Blob` (also compressed), which is read in pieces and, with OPFS storage, sorted on disk |
| Server | `POST /v1/dbs/{name}/import` with the `.qm` text as the body (admin token required). See the [HTTP API](../reference/http-api.md). |

Each returns a summary with the number of nodes, edges, labels and properties imported, and the
warnings.

## After the import

Check the result and look at what was loaded:

```bash
tucodb inspect my_graph.db
tucodb query my_graph.db "CALL NODE_LABELS()"
tucodb query my_graph.db "CALL PROPERTY_KEYS()"
```

How the importer works inside is described in
[internals/import_architecture.md](../internals/import_architecture.md).
