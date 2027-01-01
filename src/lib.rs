//! Embedded property graph database engine with MQL queries, ACID transactions,
//! full-text/BM25 search, and exact vector/hybrid search.
//!
//! Most users should start with [`Database`], [`Params`], [`WriteTransaction`],
//! [`RowStream`], [`Value`], and [`Tensor`].
//!
//! # Quick Start
//!
//! ```no_run
//! use tucodb::{Database, Params, Value};
//!
//! fn main() -> tucodb::Result<()> {
//!     let db = Database::open_or_create("my_graph.db")?;
//!
//!     // Auto-committed parameterized write.
//!     db.execute_with_params(
//!         "INSERT (Ada :Person {name: $name, born: $born})",
//!         &Params::new().set("name", "Ada Lovelace").set("born", 1815_i64),
//!     )?;
//!
//!     // Multi-statement ACID write transaction (rolls back on drop if not committed).
//!     {
//!         let mut tx = db.begin_write()?;
//!         tx.execute(
//!             r#"INSERT (Alan :Person {name: "Alan Turing", born: 1912}), (Ada)-[:Inspired]->(Alan)"#,
//!         )?;
//!         tx.commit()?;
//!     }
//!
//!     // Parameterized read query.
//!     let result = db.query_with_params(
//!         "MATCH (?p :Person) WHERE ?p.born > $year RETURN ?p, ?p.name AS ?name",
//!         &Params::new().set("year", 1900_i64),
//!     )?;
//!     for row in result.iter() {
//!         if let Some(Value::Node(id)) = row.get_by_name("?p") {
//!             println!("{:?} {:?}", db.node_name(*id)?, row.get_by_name("?name"));
//!         }
//!     }
//!
//!     Ok(())
//! }
//! ```
//!
//! # Cargo Features
//!
//! | Feature | Default | Description |
//! | :--- | :--- | :--- |
//! | `embedded` | yes | Lean embedded engine: `os-fs`, `bulk-import`, and `compressed-import` (no HTTP/async deps). |
//! | `os-fs` | yes | OS filesystem backend (`Vfs::Os`), file locking, and `Database::import_from_file`. |
//! | `bulk-import` | yes | On-disk external-sort spillover (`tempfile`) for large bulk imports (enables `os-fs`). |
//! | `compressed-import` | yes | Streaming decompression for `.qm.bz2`, `.qm.gz`, `.qm.zst`, and `.qm.xz`. |
//! | `server` | yes | Embedded HTTP/JSON server (`server` module and `tucodb serve`). |
//! | `ui` | yes | Embedded web UI served at `/ui` (`tucodb ui`, `--ui`). |
//! | `mcp` | yes | Built-in Model Context Protocol server (`tucodb mcp` and `POST /mcp`). |
//! | `crash-sim` | no | Simulated filesystem for crash-consistency testing. |
//!
//! Compile with `default-features = false, features = ["embedded"]` for a lean native embedded
//! library with no HTTP/async dependencies, or `default-features = false` for
//! `wasm32-unknown-unknown` / custom [`Vfs`] backends.
//!
//! # Modules
//!
//! The high-level embedded API lives in [`db`]. The [`catalog`], [`query`], and [`storage`]
//! modules expose lower-level engine internals whose APIs may change before `1.0`.

pub mod catalog;
pub mod db;
pub mod error;
pub mod platform;
pub mod query;
#[cfg(feature = "server")]
pub mod server;
pub mod storage;
pub mod workspace;

pub use catalog::{
    BulkImporter, CURRENT_FORMAT_VERSION, Catalog, CatalogStats, CompactConfig, CompactSummary,
    DateTime, DateTimeType, Decimal, DeleteEdgeOutcome, DeleteNodeOutcome, EdgeId, ExportSummary,
    FormatVersion, GraphCatalog, GraphPath, GraphSlot, IMPORT_TREES, ImportConfig, ImportSummary,
    IndexKind, IndexTarget, KeyId, LabelId, MutationEvent, NodeId, NodeName, PageAllocator,
    PathStep, PropertyChange, ResolvedNode, ResolvedPath, ResolvedPathStep, ResolvedValue,
    SecondaryIndex, SecondaryIndexMeta, StatInfo, StatType, StringManager, Tensor, TensorDType,
    Value, ValueDiskType, ValueResolver, compact_catalog_to_file, export_qm, export_qm_with_cancel,
};
pub use db::{
    Database, DatabaseConfig, DatabaseStats, LabelSchema, OwnedWriteTransaction, PropertyKeySchema,
    QueryResult, Row, RowStream, SchemaSummary, StatementKind, StatementOutput,
    TensorPropertySchema, WriteTransaction,
};
pub use error::{DatabaseError, Result};
pub use query::explain::ExplainReport;
pub use query::ipc::{
    self, COL_FLAG_HAS_GRAPH, COL_FLAG_HAS_VALIDITY, ColumnEncoding, DEFAULT_IPC_BATCH_SIZE,
    DecodedBatch, DecodedIpcStream, IPC_MAGIC, IPC_MIME_TYPE, IPC_VERSION, IpcBatchBuffer,
    IpcMessageType, IpcStreamWriter, STREAM_FLAG_MULTI_GRAPH, decode_ipc_stream,
    encode_ipc_batch_buffer, encode_ipc_stream, encode_record_batch_body,
    encode_record_batch_body_columns, encode_schema_body,
};
pub use query::{
    DeleteTarget, ExecutionContext, InsertNodeTarget, InterruptHook, MutationSummary, Params,
    PlanBuilder, UpdateAction, Var, VarType,
};
pub use storage::bplus_tree::{BPlusTree, BptIter, Record};
pub use storage::buffer_manager::{
    BufferManager, BufferPoolStats, DEFAULT_EMBEDDED_BUFFER_POOL_BYTES,
};
pub use storage::file::FileLockError;
pub use storage::page::{PAGE_SIZE, PageGuard, PageId};
pub use storage::sparse_search::{
    Bm25BuildSummary, Bm25Config, Bm25Index, Bm25IndexHook, Bm25SearchHit, EntityFilter,
    FusionMethod, HybridSearchHit, PostingCursor, PostingPayload, StopwordList,
};
pub use storage::text_search::{
    NormalizeType, PagedTrie, SearchType, TextIndex, TextIndexBuildSummary, TextIndexConfig,
    TextIndexHook, TextSearchHit, TokenMatch, TokenizeType,
};
pub use storage::vfs::{DbFile, FileBackend, MemFile, MemFs, OpenMode, Vfs, VfsBackend};
pub use workspace::{
    GraphContextEntry, GraphLockSet, GraphResolver, GraphWorkspace, MAX_GRAPH_PATH_DEPTH,
    MAX_GRAPH_PATH_LEN, ResolvedQueryResult, WorkspaceStatementOutput, acquire_graph_locks,
    format_graph_ref, format_scoped_edge, query_uses_multi_graph_syntax, validate_graph_name,
};
