use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar, Mutex, PoisonError};
#[cfg(target_arch = "wasm32")]
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use crate::catalog::{
    BulkImporter, CompactConfig, CompactSummary, ExportSummary, FormatVersion, GraphCatalog,
    ImportConfig, ImportSummary, IndexTarget, NodeId, NodeName, SecondaryIndex, SecondaryIndexMeta,
    TensorDType, Value, ValueResolver, compact_catalog_to_file, export_qm, export_qm_with_cancel,
};
use crate::error::{DatabaseError, Result};
use crate::platform::time::Instant;
use crate::query::context::{ExecutionContext, InterruptHook};
use crate::query::executor::binding_iter::BindingIter;
use crate::query::executor::update::{MutationSummary, execute_update_with_hook};
use crate::query::explain::{ExplainReport, run_explain_with_params};
use crate::query::ipc::{DEFAULT_IPC_BATCH_SIZE, IpcStreamWriter};
use crate::query::logical::expr::DerivedExpr;
use crate::query::logical::op::Op;
use crate::query::optimizer::Optimizer;
use crate::query::params::Params;
use crate::query::parser::parse_query_with_params;
use crate::query::var::{Var, VarManager};
use crate::storage::buffer_manager::{
    BufferManager, BufferPoolStats, DEFAULT_EMBEDDED_BUFFER_POOL_BYTES,
};
use crate::storage::file::{existing_database_reason, has_tucodb_magic_in, resolve_db_path_in};
use crate::storage::journal::journal_path_for;
use crate::storage::lock::lock_recover;
use crate::storage::text_search::{
    SearchType, TextIndexBuildSummary, TextIndexConfig, TextSearchHit,
};
use crate::storage::vfs::Vfs;

/// Configuration for opening or creating an embedded `Database` instance.
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// Size of the in-memory page buffer pool in bytes.
    /// Defaults to `DEFAULT_EMBEDDED_BUFFER_POOL_BYTES` (64 MB).
    pub buffer_pool_bytes: usize,
    /// Open the database in read-only mode (acquires a shared OS lock when `lock_file` is enabled).
    pub read_only: bool,
    /// Acquire an OS-level file lock (`try_lock` / `try_lock_shared`) to prevent concurrent writers
    /// across processes from corrupting the single `.db` file. Defaults to `true`.
    pub lock_file: bool,
    /// The virtual file system backing this database (defaults to `Vfs::Os` when the `os-fs`
    /// feature is enabled, or [`Vfs::Memory`] otherwise).
    pub vfs: Vfs,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            buffer_pool_bytes: DEFAULT_EMBEDDED_BUFFER_POOL_BYTES,
            read_only: false,
            lock_file: true,
            vfs: Vfs::default(),
        }
    }
}

impl DatabaseConfig {
    pub fn with_buffer_pool_bytes(mut self, bytes: usize) -> Self {
        self.buffer_pool_bytes = bytes;
        self
    }

    pub fn with_buffer_pool_mb(mut self, megabytes: usize) -> Self {
        self.buffer_pool_bytes = megabytes.saturating_mul(1024 * 1024);
        self
    }

    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    pub fn with_lock_file(mut self, lock_file: bool) -> Self {
        self.lock_file = lock_file;
        self
    }

    pub fn with_vfs(mut self, vfs: Vfs) -> Self {
        self.vfs = vfs;
        self
    }
}

/// Snapshot of high-level graph statistics exposed by [`Database::stats`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseStats {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub label_count: usize,
    pub key_count: usize,
    pub secondary_index_count: usize,
    pub page_count: u32,
}

/// Summary of a label's dictionary entry and entity counts in [`SchemaSummary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSchema {
    pub id: u32,
    pub name: String,
    pub node_count: u64,
    pub edge_count: u64,
}

/// Summary of a property key's dictionary entry and entity counts in [`SchemaSummary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyKeySchema {
    pub id: u32,
    pub name: String,
    pub node_count: u64,
    pub edge_count: u64,
}

/// Summary of a tensor property type in [`SchemaSummary`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorPropertySchema {
    pub key_id: u32,
    pub key_name: String,
    pub dtype: TensorDType,
    pub dim: u32,
    /// Nodes that hold a tensor of this type under this key.
    pub node_count: u32,
    /// Edges that hold a tensor of this type under this key.
    pub edge_count: u32,
}

/// Consistent snapshot of a graph's schema, dictionaries, tensor types, and secondary indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaSummary {
    pub format_version: FormatVersion,
    pub stats: DatabaseStats,
    pub labels: Vec<LabelSchema>,
    pub property_keys: Vec<PropertyKeySchema>,
    pub tensors: Vec<TensorPropertySchema>,
    pub secondary_indexes: Vec<SecondaryIndexMeta>,
}

/// A single materialized result row from an MQL query.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    columns: Arc<[String]>,
    values: Vec<Value>,
}

impl Row {
    pub fn new(columns: Arc<[String]>, values: Vec<Value>) -> Self {
        Self { columns, values }
    }

    /// Returns the column headers associated with this row.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Returns the raw values slice in projection order.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// Consumes the row and returns its owned values vector.
    pub fn into_values(self) -> Vec<Value> {
        self.values
    }

    /// Returns the number of columns in this row.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Accesses a value by 0-based column index.
    pub fn get(&self, index: usize) -> Option<&Value> {
        self.values.get(index)
    }

    /// Accesses a value by column name (accepts with or without a leading `?`).
    pub fn get_by_name(&self, name: &str) -> Option<&Value> {
        let stripped = name.strip_prefix('?').unwrap_or(name);
        self.columns
            .iter()
            .position(|col| col == name || col.strip_prefix('?').unwrap_or(col) == stripped)
            .and_then(|idx| self.values.get(idx))
    }
}

/// Fully materialized result set returned by [`Database::query`] and [`Database::query_with_params`].
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    columns: Arc<[String]>,
    rows: Vec<Row>,
}

impl QueryResult {
    pub fn new(columns: Arc<[String]>, rows: Vec<Row>) -> Self {
        Self { columns, rows }
    }

    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn into_rows(self) -> Vec<Row> {
        self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Row> {
        self.rows.iter()
    }
}

/// Lazy, `Send` streaming iterator over MQL query results.
///
/// Designed for zero-copy streaming in Rust as well as Python generators (`PyO3`)
/// and JS/TS async iterators (`napi-rs`). Calling [`RowStream::cancel_token`] returns a
/// thread-safe cancellation flag that can interrupt execution mid-scan from another thread.
pub struct RowStream {
    columns: Arc<[String]>,
    proj_vars: Vec<Var>,
    plan: Option<Box<dyn BindingIter>>,
    ctx: ExecutionContext,
    started: bool,
    finished: bool,
    // Must remain near the end so `plan` (which may hold pinned pages and query caches)
    // and `ctx` are dropped before the read permit and graph registration are released.
    _read_permit: Option<OwnedReadPermit>,
    _graph_lease: Option<Arc<GraphLease>>,
}

impl RowStream {
    fn finish(&mut self) {
        self.finished = true;
        // Drop the iterator pipeline before releasing the read permit so no pinned pages
        // outlive the permit while a writer can proceed.
        self.plan = None;
        self._read_permit = None;
    }

    /// Returns the projected column names (in order).
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Returns a thread-safe cancellation flag for this query execution.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.ctx.cancel_token()
    }

    /// Signals cancellation for this query stream.
    pub fn cancel(&self) {
        self.ctx.request_interruption();
    }

    /// Attaches an optional external interrupt probe (e.g., a browser Worker `SharedArrayBuffer`
    /// flag polled via `Atomics.load`) to interrupt execution mid-scan.
    pub fn set_interrupt_hook(&mut self, hook: Option<InterruptHook>) {
        self.ctx.set_interrupt_hook(hook);
    }

    /// Advances the stream and returns the next row, or `Ok(None)` when exhausted.
    pub fn next_row(&mut self) -> Result<Option<Row>> {
        if self.finished {
            return Ok(None);
        }

        if !self.started {
            if let Err(e) = self.ctx.check_interrupted() {
                self.finish();
                return Err(e);
            }
            self.started = true;
            let Some(plan) = self.plan.as_mut() else {
                self.finish();
                return Ok(None);
            };
            if let Err(e) = plan.begin(&mut self.ctx) {
                self.finish();
                return Err(e);
            }
        }

        if let Err(e) = self.ctx.check_interrupted() {
            self.finish();
            return Err(e);
        }
        let Some(plan) = self.plan.as_mut() else {
            self.finish();
            return Ok(None);
        };
        match plan.next(&mut self.ctx) {
            Ok(true) => {
                let mut values = Vec::with_capacity(self.proj_vars.len());
                for var in &self.proj_vars {
                    values.push(self.ctx.binding.get(var).clone());
                }
                Ok(Some(Row::new(self.columns.clone(), values)))
            }
            Ok(false) => {
                self.finish();
                Ok(None)
            }
            Err(e) => {
                self.finish();
                Err(e)
            }
        }
    }

    /// Consumes the stream and collects all remaining rows into a [`QueryResult`].
    pub fn collect_all(mut self) -> Result<QueryResult> {
        let mut rows = Vec::new();
        while let Some(row) = self.next_row()? {
            rows.push(row);
        }
        Ok(QueryResult::new(self.columns, rows))
    }
}

impl Iterator for RowStream {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.next_row() {
            Ok(Some(row)) => Some(Ok(row)),
            Ok(None) => None,
            Err(e) => Some(Err(e)),
        }
    }
}

struct RwGateState {
    readers: usize,
    reader_threads: Vec<ThreadId>,
    writer_thread: Option<ThreadId>,
}

/// Lightweight single-writer / multi-reader coordination gate that supports both borrowed
/// (`WriteTransaction<'_>`) and owned (`OwnedWriteTransaction`, `RowStream`) permits without
/// `unsafe`, and returns a clear error instead of deadlocking on same-thread reentrant access
/// while a write transaction or read stream is active.
struct RwGate {
    state: Mutex<RwGateState>,
    #[cfg(not(target_arch = "wasm32"))]
    cvar: Condvar,
}

impl RwGate {
    fn new() -> Self {
        Self {
            state: Mutex::new(RwGateState {
                readers: 0,
                reader_threads: Vec::new(),
                writer_thread: None,
            }),
            #[cfg(not(target_arch = "wasm32"))]
            cvar: Condvar::new(),
        }
    }

    fn release_read(&self, owner: ThreadId) {
        let mut guard = lock_recover(&self.state);
        guard.readers -= 1;
        if let Some(pos) = guard.reader_threads.iter().position(|&t| t == owner) {
            guard.reader_threads.swap_remove(pos);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if guard.readers == 0 {
            self.cvar.notify_all();
        }
    }

    fn acquire_read(&self) -> Result<ReadPermit<'_>> {
        let current = std::thread::current().id();
        let mut guard = lock_recover(&self.state);
        if guard.writer_thread == Some(current) {
            return Err(DatabaseError::QueryExecution(
                "A write transaction is already active on this thread; use the transaction handle or commit/rollback it first".into(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        while guard.writer_thread.is_some() {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        #[cfg(target_arch = "wasm32")]
        if guard.writer_thread.is_some() {
            return Err(DatabaseError::QueryExecution(
                "A write transaction is already active; commit or rollback it first".into(),
            ));
        }
        guard.readers += 1;
        guard.reader_threads.push(current);
        Ok(ReadPermit {
            gate: self,
            owner_thread: current,
        })
    }

    fn acquire_read_owned(gate: &Arc<Self>) -> Result<OwnedReadPermit> {
        let current = std::thread::current().id();
        let mut guard = lock_recover(&gate.state);
        if guard.writer_thread == Some(current) {
            return Err(DatabaseError::QueryExecution(
                "A write transaction is already active on this thread; use the transaction handle or commit/rollback it first".into(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        while guard.writer_thread.is_some() {
            guard = gate
                .cvar
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        #[cfg(target_arch = "wasm32")]
        if guard.writer_thread.is_some() {
            return Err(DatabaseError::QueryExecution(
                "A write transaction is already active; commit or rollback it first".into(),
            ));
        }
        guard.readers += 1;
        guard.reader_threads.push(current);
        Ok(OwnedReadPermit {
            gate: Arc::clone(gate),
            owner_thread: current,
        })
    }

    /// Acquires a read permit for infallible metadata lookups; if the calling thread already
    /// owns the active write transaction, it already has exclusive access so no permit is needed.
    fn acquire_read_or_reentrant(&self) -> Option<ReadPermit<'_>> {
        let current = std::thread::current().id();
        let mut guard = lock_recover(&self.state);
        if guard.writer_thread == Some(current) {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        while guard.writer_thread.is_some() {
            guard = self
                .cvar
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        #[cfg(target_arch = "wasm32")]
        if guard.writer_thread.is_some() {
            return None;
        }
        guard.readers += 1;
        guard.reader_threads.push(current);
        Some(ReadPermit {
            gate: self,
            owner_thread: current,
        })
    }

    fn acquire_write(gate: &Arc<Self>) -> Result<WritePermit> {
        let current = std::thread::current().id();
        let mut guard = lock_recover(&gate.state);
        if guard.writer_thread == Some(current) {
            return Err(DatabaseError::QueryExecution(
                "A write transaction is already active on this thread; commit or rollback it before starting another write".into(),
            ));
        }
        if guard.reader_threads.contains(&current) {
            return Err(DatabaseError::QueryExecution(
                "A query stream is still open on this thread; exhaust or drop it before starting a write".into(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        while guard.writer_thread.is_some() || guard.readers > 0 {
            guard = gate
                .cvar
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
        #[cfg(target_arch = "wasm32")]
        if guard.writer_thread.is_some() || guard.readers > 0 {
            return Err(DatabaseError::QueryExecution(
                "Another operation is still active; finish it before starting a write".into(),
            ));
        }
        guard.writer_thread = Some(current);
        Ok(WritePermit {
            gate: Arc::clone(gate),
        })
    }
}

struct ReadPermit<'a> {
    gate: &'a RwGate,
    owner_thread: ThreadId,
}

impl Drop for ReadPermit<'_> {
    fn drop(&mut self) {
        self.gate.release_read(self.owner_thread);
    }
}

pub(crate) struct OwnedReadPermit {
    gate: Arc<RwGate>,
    owner_thread: ThreadId,
}

impl Drop for OwnedReadPermit {
    fn drop(&mut self) {
        self.gate.release_read(self.owner_thread);
    }
}

pub(crate) struct WritePermit {
    gate: Arc<RwGate>,
}

impl Drop for WritePermit {
    fn drop(&mut self) {
        let mut guard = lock_recover(&self.gate.state);
        guard.writer_thread = None;
        #[cfg(not(target_arch = "wasm32"))]
        self.gate.cvar.notify_all();
    }
}

/// Outcome of executing an arbitrary MQL statement (read query, update, or `EXPLAIN`) via
/// [`Database::execute_statement_with_cancel`].
pub enum StatementOutput {
    /// A read query returning a lazy, cancellable [`RowStream`].
    Query(RowStream),
    /// An auto-committed transactional update (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`, or DDL).
    Update(MutationSummary),
    /// An `EXPLAIN` or `EXPLAIN ANALYZE` report.
    Explain(Box<ExplainReport>),
}

/// What an MQL statement does, from [`Database::statement_kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    /// Reads and returns rows.
    Query,
    /// Changes the database: `INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`, or DDL.
    Update,
    /// `EXPLAIN` or `EXPLAIN ANALYZE`.
    Explain,
}

/// RAII guard that unregisters a graph from its [`BufferManager`] when the last [`Database`]
/// and [`RowStream`] referencing it are dropped.
pub(crate) struct GraphLease {
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
}

impl Drop for GraphLease {
    fn drop(&mut self) {
        let _ = self.buffer_manager.unregister_graph(self.graph_id);
    }
}

/// High-level embedded property graph database handle.
///
/// Thread-safe (`Send + Sync`) facade over [`BufferManager`], [`GraphCatalog`], and the MQL
/// query engine, designed to be used directly in Rust or wrapped cleanly by Python (`PyO3`)
/// and JS/TS (`napi-rs`) bindings.
pub struct Database {
    path: PathBuf,
    config: DatabaseConfig,
    catalog: Arc<GraphCatalog>,
    buffer_manager: Arc<BufferManager>,
    /// Coordinates single-writer / multi-reader access for transactional mutations.
    rw_gate: Arc<RwGate>,
    /// Must remain the last field so `catalog` (which pins Page 0) drops before
    /// unregistering `graph_id` from `buffer_manager`.
    graph_lease: Arc<GraphLease>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.path)
            .field("read_only", &self.config.read_only)
            .field("buffer_pool_bytes", &self.config.buffer_pool_bytes)
            .finish()
    }
}

impl Database {
    /// Opens an existing single-file database using the default embedded configuration (64 MB buffer pool).
    ///
    /// Any filename is accepted; TucoDB verifies the database magic number in Page 0.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_with_config(path, DatabaseConfig::default())
    }

    /// Opens an existing single-file database with explicit [`DatabaseConfig`].
    ///
    /// Any filename is accepted; TucoDB verifies the database magic number in Page 0.
    pub fn open_with_config<P: AsRef<Path>>(path: P, config: DatabaseConfig) -> Result<Self> {
        let buffer_manager =
            BufferManager::new_with_vfs(config.buffer_pool_bytes, config.vfs.clone())?;
        Self::open_with_buffer_manager(path, config, buffer_manager)
    }

    /// Opens an existing single-file database backed by an existing (optionally shared)
    /// [`BufferManager`].
    ///
    /// When the returned [`Database`] (and any [`RowStream`] created from it) is dropped, its
    /// `graph_id` is automatically unregistered from `buffer_manager`, releasing cached frames
    /// and OS file locks while keeping the pool alive for other graphs.
    pub fn open_with_buffer_manager<P: AsRef<Path>>(
        path: P,
        mut config: DatabaseConfig,
        buffer_manager: Arc<BufferManager>,
    ) -> Result<Self> {
        let vfs = buffer_manager.vfs().clone();
        config.vfs = vfs.clone();
        let (_parent_dir, db_file) = resolve_db_path_in(&vfs, path.as_ref())?;
        if !vfs.exists(&db_file) {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Database file '{}' does not exist", db_file.display()),
            )));
        }
        if !vfs.exists(&journal_path_for(&db_file)) && !has_tucodb_magic_in(&vfs, &db_file)? {
            return Err(DatabaseError::CorruptedDatabase(
                db_file,
                "Invalid magic number in Page 0 (not a TucoDB database file)".into(),
            ));
        }

        let graph_id = buffer_manager.register_graph_with_options(
            &db_file,
            config.read_only,
            config.lock_file,
        )?;
        let graph_lease = Arc::new(GraphLease {
            buffer_manager: Arc::clone(&buffer_manager),
            graph_id,
        });
        let catalog = Arc::new(GraphCatalog::open(buffer_manager.clone(), graph_id)?);

        Ok(Self {
            path: db_file,
            config,
            catalog,
            buffer_manager,
            rw_gate: Arc::new(RwGate::new()),
            graph_lease,
        })
    }

    /// Creates a new empty single-file database using the default embedded configuration.
    /// Fails with `AlreadyExists` if the target database file already contains data (> 0 bytes).
    pub fn create<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::create_with_config(path, DatabaseConfig::default())
    }

    /// Creates a new empty single-file database with explicit [`DatabaseConfig`].
    /// Any filename is accepted; parent directories are created automatically if missing.
    pub fn create_with_config<P: AsRef<Path>>(path: P, config: DatabaseConfig) -> Result<Self> {
        let buffer_manager =
            BufferManager::new_with_vfs(config.buffer_pool_bytes, config.vfs.clone())?;
        Self::create_with_buffer_manager(path, config, buffer_manager)
    }

    /// Creates a new empty single-file database backed by an existing (optionally shared)
    /// [`BufferManager`].
    pub fn create_with_buffer_manager<P: AsRef<Path>>(
        path: P,
        mut config: DatabaseConfig,
        buffer_manager: Arc<BufferManager>,
    ) -> Result<Self> {
        if config.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cannot create a database in read-only mode",
            )));
        }

        let vfs = buffer_manager.vfs().clone();
        config.vfs = vfs.clone();
        let (parent_dir, db_file) = resolve_db_path_in(&vfs, path.as_ref())?;
        let db_len = vfs.file_len(&db_file).unwrap_or(0);
        if let Some(reason) = existing_database_reason(&vfs, &db_file, db_len)? {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "Cannot create a database at '{}': it already contains one ({reason})",
                    db_file.display()
                ),
            )));
        }

        let new_dirs = vfs.missing_dirs(&parent_dir);
        vfs.create_dir_all(&parent_dir)?;

        let graph_id =
            buffer_manager.register_graph_with_options(&db_file, false, config.lock_file)?;
        let graph_lease = Arc::new(GraphLease {
            buffer_manager: Arc::clone(&buffer_manager),
            graph_id,
        });
        let catalog = Arc::new(GraphCatalog::create(buffer_manager.clone(), graph_id)?);
        buffer_manager.flush_graph(graph_id)?;
        // `flush_graph` synced the file's contents; make its directory entry, and those of the
        // folders created above, durable too. Without this a power loss can take the whole new
        // database away, including transactions it committed (each commit syncs only the
        // database's own folder).
        vfs.make_new_files_durable(std::slice::from_ref(&db_file), &new_dirs)?;

        Ok(Self {
            path: db_file,
            config,
            catalog,
            buffer_manager,
            rw_gate: Arc::new(RwGate::new()),
            graph_lease,
        })
    }

    /// Opens an existing single-file database if non-empty, or initializes a brand new empty database.
    pub fn open_or_create<P: AsRef<Path>>(path: P) -> Result<Self> {
        Self::open_or_create_with_config(path, DatabaseConfig::default())
    }

    /// Opens an existing single-file database if non-empty, or initializes a new one with explicit config.
    pub fn open_or_create_with_config<P: AsRef<Path>>(
        path: P,
        config: DatabaseConfig,
    ) -> Result<Self> {
        let (_parent_dir, db_file) = resolve_db_path_in(&config.vfs, path.as_ref())?;
        let exists_and_non_empty = config.vfs.file_len(&db_file).is_ok_and(|len| len > 0)
            || config.vfs.exists(&journal_path_for(&db_file));
        if exists_and_non_empty {
            Self::open_with_config(path, config)
        } else {
            Self::create_with_config(path, config)
        }
    }

    /// Bulk-imports a Quad Model (`.qm`) string into `db_path` on `db_config.vfs` and immediately
    /// opens the resulting database.
    pub fn import_from_str<P: AsRef<Path>>(
        qm_text: &str,
        db_path: P,
        import_config: ImportConfig,
        db_config: DatabaseConfig,
    ) -> Result<(Self, ImportSummary)> {
        let mut importer = BulkImporter::new_with_vfs(import_config, db_config.vfs.clone())?;
        let summary = importer.import_from_str(qm_text, &db_path)?;
        let db = Self::open_with_config(db_path, db_config)?;
        Ok((db, summary))
    }

    /// Bulk-imports a Quad Model (`.qm`) file into `db_path` by streaming it in line-aligned
    /// 4 MB chunks and immediately opens the resulting database.
    #[cfg(feature = "os-fs")]
    pub fn import_from_file<P: AsRef<Path>, Q: AsRef<Path>>(
        qm_path: P,
        db_path: Q,
        import_config: ImportConfig,
        db_config: DatabaseConfig,
    ) -> Result<(Self, ImportSummary)> {
        let mut importer = BulkImporter::new_with_vfs(import_config, db_config.vfs.clone())?;
        let summary = importer.import_from_file(qm_path, &db_path)?;
        let db = Self::open_with_config(db_path, db_config)?;
        Ok((db, summary))
    }

    /// Bulk-imports a Quad Model (`.qm`) stream from any [`std::io::BufRead`] source into
    /// `db_path` on `db_config.vfs` and immediately opens the resulting database.
    pub fn import_from_reader<R: std::io::BufRead, P: AsRef<Path>>(
        reader: &mut R,
        db_path: P,
        import_config: ImportConfig,
        db_config: DatabaseConfig,
    ) -> Result<(Self, ImportSummary)> {
        let mut importer = BulkImporter::new_with_vfs(import_config, db_config.vfs.clone())?;
        let summary = importer.import_from_reader(reader, &db_path)?;
        let db = Self::open_with_config(db_path, db_config)?;
        Ok((db, summary))
    }

    /// Like [`Self::import_from_reader`], opening the imported database on an existing
    /// (optionally shared) [`BufferManager`].
    pub fn import_from_reader_with_buffer_manager<R: std::io::BufRead, P: AsRef<Path>>(
        reader: &mut R,
        db_path: P,
        import_config: ImportConfig,
        db_config: DatabaseConfig,
        buffer_manager: Arc<BufferManager>,
    ) -> Result<(Self, ImportSummary)> {
        let mut importer = BulkImporter::new_with_vfs(import_config, buffer_manager.vfs().clone())?;
        let summary = importer.import_from_reader(reader, &db_path)?;
        let db = Self::open_with_buffer_manager(db_path, db_config, buffer_manager)?;
        Ok((db, summary))
    }

    /// Streams the entire graph to `writer` in lossless Quad Model (`.qm`) text format while
    /// holding a shared read permit for point-in-time consistency.
    pub fn export_qm_to_writer<W: io::Write>(&self, writer: &mut W) -> Result<ExportSummary> {
        self.with_read_lock(|| export_qm(&self.catalog, writer))
    }

    /// Like [`Self::export_qm_to_writer`], with cooperative cancellation via `cancel_token`.
    pub fn export_qm_to_writer_with_cancel<W: io::Write>(
        &self,
        writer: &mut W,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<ExportSummary> {
        self.with_read_lock(|| export_qm_with_cancel(&self.catalog, writer, Some(&cancel_token)))
    }

    /// Streams the entire graph to a `.qm` file at `path` (creating or overwriting it).
    #[cfg(feature = "os-fs")]
    pub fn export_qm_to_file<P: AsRef<Path>>(&self, path: P) -> Result<ExportSummary> {
        let mut file = std::fs::File::create(path)?;
        self.export_qm_to_writer(&mut file)
    }

    /// Regenerates a brand-new, defragmented `.db` file at `dst_path` from this live database
    /// while holding a shared read permit (readers are not blocked).
    ///
    /// All 14 core B+Trees are bottom-up bulk-loaded so their leaves are 100%-packed and
    /// strictly adjacent in key order; external data blobs are deduplicated and garbage-collected;
    /// tensor extents are tightly repacked; all secondary indexes (`TEXT`, `BM25`) are rebuilt
    /// cleanly; and `OFFSET_GC_PAGE` free pages are eliminated.
    ///
    /// `dst_path` must be a different file from `self.path()`. To compact a database file in
    /// place, close open handles and call [`Self::compact_file`].
    pub fn compact_to<P: AsRef<Path>>(&self, dst_path: P) -> Result<CompactSummary> {
        self.compact_to_with_config(dst_path, &CompactConfig::default())
    }

    /// Like [`Self::compact_to`], with explicit [`CompactConfig`] options.
    pub fn compact_to_with_config<P: AsRef<Path>>(
        &self,
        dst_path: P,
        config: &CompactConfig,
    ) -> Result<CompactSummary> {
        let dst = dst_path.as_ref();
        if self.same_file_path(dst) {
            return Err(DatabaseError::QueryExecution(
                "compact_to() destination cannot be the currently open database file; use Database::compact_file() for in-place compaction".into(),
            ));
        }
        self.with_read_lock(|| {
            compact_catalog_to_file(&self.catalog, dst, &self.config.vfs, config)
        })
    }

    /// Compacts a database file in place by regenerating an optimal temporary `.db` file next to
    /// `db_path` and atomically replacing `db_path`.
    ///
    /// Acquires an exclusive lock while reading (recovering any pending rollback journal first),
    /// writes and fsyncs the compacted file, releases the lock, and replaces `db_path`. No other
    /// handle may hold `db_path` open concurrently.
    pub fn compact_file<P: AsRef<Path>>(db_path: P) -> Result<CompactSummary> {
        Self::compact_file_with_config(
            db_path,
            &CompactConfig::default(),
            DatabaseConfig::default(),
        )
    }

    /// Like [`Self::compact_file`], with explicit [`CompactConfig`] and [`DatabaseConfig`] (e.g.
    /// custom `Vfs` or buffer pool size).
    pub fn compact_file_with_config<P: AsRef<Path>>(
        db_path: P,
        compact_config: &CompactConfig,
        db_config: DatabaseConfig,
    ) -> Result<CompactSummary> {
        let vfs = db_config.vfs.clone();
        let open_cfg = db_config.with_read_only(false);
        let db = Self::open_with_config(&db_path, open_cfg)?;
        let resolved = db.path().to_path_buf();

        let parent = match resolved.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let file_name = resolved
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "graph.db".to_string());
        let tmp_path = parent.join(format!(".{file_name}.compact.tmp"));

        let summary = db.compact_to_with_config(&tmp_path, compact_config)?;
        // Release the open file handle and OS lock before replacing the target file (required on Windows).
        drop(db);

        if let Err(e) = vfs.rename(&tmp_path, &resolved) {
            let _ = vfs.remove_file(&tmp_path);
            return Err(e.into());
        }
        vfs.sync_parent_dir(&resolved)?;
        Ok(summary)
    }

    fn same_file_path(&self, other: &Path) -> bool {
        #[cfg(feature = "os-fs")]
        if self.path != other
            && matches!(self.config.vfs, Vfs::Os)
            && let (Ok(a), Ok(b)) = (
                std::fs::canonicalize(&self.path),
                std::fs::canonicalize(other),
            )
        {
            return a == b;
        }
        self.path == other
    }

    /// Returns the filesystem path backing this database.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the active [`DatabaseConfig`].
    pub fn config(&self) -> &DatabaseConfig {
        &self.config
    }

    /// Returns `true` if this database was opened in read-only mode.
    pub fn is_read_only(&self) -> bool {
        self.config.read_only
    }

    /// Returns a reference to the underlying [`GraphCatalog`].
    pub fn catalog(&self) -> &Arc<GraphCatalog> {
        &self.catalog
    }

    pub(crate) fn acquire_read_permit_owned(&self) -> Result<OwnedReadPermit> {
        RwGate::acquire_read_owned(&self.rw_gate)
    }

    pub(crate) fn acquire_write_permit(&self) -> Result<WritePermit> {
        RwGate::acquire_write(&self.rw_gate)
    }

    pub(crate) fn graph_lease_arc(&self) -> Arc<GraphLease> {
        Arc::clone(&self.graph_lease)
    }

    /// Returns a reference to the underlying [`BufferManager`].
    pub fn buffer_manager(&self) -> &Arc<BufferManager> {
        &self.buffer_manager
    }

    /// Returns the `graph_id` assigned to this database within its [`BufferManager`].
    pub fn graph_id(&self) -> u32 {
        self.catalog.graph_id
    }

    /// Returns `true` if this database currently has any unflushed dirty pages in memory.
    pub fn has_dirty_pages(&self) -> bool {
        self.buffer_manager.has_dirty_pages(self.catalog.graph_id)
    }

    /// Returns the on-disk storage format version recorded in Page 0 of the database file.
    pub fn format_version(&self) -> FormatVersion {
        self.catalog.format_version()
    }

    /// Returns cumulative buffer pool I/O counters.
    pub fn buffer_pool_stats(&self) -> BufferPoolStats {
        self.buffer_manager.stats()
    }

    /// Returns a snapshot of catalog statistics.
    pub fn stats(&self) -> Result<DatabaseStats> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        let stats = self.catalog.stats.read().unwrap();
        let page_count = self.buffer_manager.page_count(self.catalog.graph_id)?;
        Ok(DatabaseStats {
            node_count: stats.node_count,
            edge_count: stats.edge_count,
            node_label_count: stats.node_label_count,
            node_key_count: stats.node_key_count,
            edge_key_count: stats.edge_key_count,
            label_count: stats.labels.len(),
            key_count: stats.keys.len(),
            secondary_index_count: stats.secondary_indexes.len(),
            page_count,
        })
    }

    /// Returns a deterministic snapshot of the graph's schema: format version, high-level stats,
    /// labels, property keys, tensor property types, and registered secondary indexes.
    pub fn schema_summary(&self) -> Result<SchemaSummary> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        let stats = self.catalog.stats.read().unwrap();
        let page_count = self.buffer_manager.page_count(self.catalog.graph_id)?;

        let db_stats = DatabaseStats {
            node_count: stats.node_count,
            edge_count: stats.edge_count,
            node_label_count: stats.node_label_count,
            node_key_count: stats.node_key_count,
            edge_key_count: stats.edge_key_count,
            label_count: stats.labels.len(),
            key_count: stats.keys.len(),
            secondary_index_count: stats.secondary_indexes.len(),
            page_count,
        };

        let mut labels: Vec<LabelSchema> = stats
            .labels
            .iter()
            .map(|(name, info)| LabelSchema {
                id: info.id,
                name: name.clone(),
                node_count: info.node_count,
                edge_count: info.edge_count,
            })
            .collect();
        labels.sort_by_key(|l| l.id);

        let mut property_keys: Vec<PropertyKeySchema> = stats
            .keys
            .iter()
            .map(|(name, info)| PropertyKeySchema {
                id: info.id,
                name: name.clone(),
                node_count: info.node_count,
                edge_count: info.edge_count,
            })
            .collect();
        property_keys.sort_by_key(|k| k.id);

        let tensors: Vec<TensorPropertySchema> = stats
            .tensor_types
            .values()
            .map(|meta| {
                let key_name = stats
                    .keys_vec
                    .get(meta.key_id as usize)
                    .cloned()
                    .unwrap_or_else(|| format!("<key:{}>", meta.key_id));
                Ok(TensorPropertySchema {
                    key_id: meta.key_id,
                    key_name,
                    dtype: meta.ty.dtype,
                    dim: meta.ty.dim,
                    node_count: self.catalog.tensor_count(meta, false)?,
                    edge_count: self.catalog.tensor_count(meta, true)?,
                })
            })
            .collect::<Result<_>>()?;

        let mut secondary_indexes: Vec<SecondaryIndexMeta> =
            stats.secondary_indexes.values().cloned().collect();
        secondary_indexes.sort_by_key(|m| m.id);

        Ok(SchemaSummary {
            format_version: self.catalog.format_version(),
            stats: db_stats,
            labels,
            property_keys,
            tensors,
            secondary_indexes,
        })
    }

    /// Checks the structure of the whole database file: every B+tree, the agreement of
    /// paired trees, the stored statistics, the ownership of every page and the free list, and
    /// the text and BM25 indexes' document frequencies. Returns the problems found, empty when
    /// the database is intact. It reads every page, so it costs a full scan.
    pub fn check_integrity(&self) -> Result<Vec<String>> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        self.catalog.check_integrity()
    }

    /// Executes `f` while holding a shared read permit, preventing concurrent writers from
    /// modifying the database files while allowing concurrent readers to proceed.
    pub fn with_read_lock<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        f()
    }

    /// Resolves a `NodeId` to its typed [`NodeName`] (useful for displaying or exporting nodes).
    pub fn node_name(&self, node_id: NodeId) -> Result<Option<NodeName>> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        self.catalog.get_node_name_typed(node_id)
    }

    /// Registers a named secondary index in the catalog, durably: the metadata is written in
    /// its own write transaction, so it is committed when this returns `Ok` (S13).
    pub fn register_secondary_index(&self, meta: SecondaryIndexMeta) -> Result<SecondaryIndexMeta> {
        if self.config.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot register a secondary index on a read-only database",
            )));
        }
        let tx = self.begin_write()?;
        let registered = self.catalog.register_secondary_index(meta)?;
        tx.commit()?;
        Ok(registered)
    }

    /// Looks up a registered secondary index by name.
    pub fn secondary_index(&self, name: &str) -> Option<SecondaryIndexMeta> {
        let _guard = self.rw_gate.acquire_read_or_reentrant();
        self.catalog.get_secondary_index(name)
    }

    /// Lists all registered secondary indexes sorted by ID.
    pub fn secondary_indexes(&self) -> Vec<SecondaryIndexMeta> {
        let _guard = self.rw_gate.acquire_read_or_reentrant();
        self.catalog.list_secondary_indexes()
    }

    /// Unregisters a secondary index by name, durably (in its own write transaction, S13).
    pub fn unregister_secondary_index(&self, name: &str) -> Result<Option<SecondaryIndexMeta>> {
        if self.config.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot unregister a secondary index on a read-only database",
            )));
        }
        let tx = self.begin_write()?;
        let removed = self.catalog.unregister_secondary_index(name)?;
        tx.commit()?;
        Ok(removed)
    }

    /// Attaches a live secondary index hook to receive incremental `MutationEvent` notifications.
    pub fn attach_index_hook(&self, hook: Arc<dyn SecondaryIndex>) {
        self.catalog.attach_index_hook(hook);
    }

    /// Detaches a live secondary index hook by name.
    pub fn detach_index_hook(&self, name: &str) -> Option<Arc<dyn SecondaryIndex>> {
        self.catalog.detach_index_hook(name)
    }

    /// Creates, populates, and registers a persistent text search index inside an atomic write
    /// transaction.
    pub fn create_text_index(
        &self,
        name: &str,
        target: IndexTarget,
        property_key: &str,
        config: TextIndexConfig,
    ) -> Result<(SecondaryIndexMeta, TextIndexBuildSummary)> {
        let tx = self.begin_write()?;
        let res = tx.create_text_index(name, target, property_key, config)?;
        tx.commit()?;
        Ok(res)
    }

    /// Drops a named text search index inside an atomic write transaction and recycles all of
    /// its allocated pages back to the catalog free list.
    pub fn drop_text_index(&self, name: &str) -> Result<bool> {
        let tx = self.begin_write()?;
        let dropped = tx.drop_text_index(name)?;
        tx.commit()?;
        Ok(dropped)
    }

    /// Executes a direct text search against a named text index.
    pub fn text_search(
        &self,
        index_name: &str,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TextSearchHit>> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        self.catalog
            .search_text_index(index_name, query, search_type, max_errors)
    }

    fn begin_write_permit(&self) -> Result<WritePermit> {
        if self.config.read_only {
            return Err(DatabaseError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cannot begin a write transaction on a read-only database",
            )));
        }
        let write_permit = RwGate::acquire_write(&self.rw_gate)?;
        self.buffer_manager.begin_write_tx(self.catalog.graph_id)?;
        self.catalog.begin_tensor_tx();
        Ok(write_permit)
    }

    /// Begins an explicit atomic write transaction backed by the page-level rollback journal.
    ///
    /// Changes become durable only when [`WriteTransaction::commit`] is called. If the
    /// transaction is dropped without committing (or [`WriteTransaction::rollback`] is called),
    /// all modified pages, catalog statistics, and secondary index hooks are rolled back cleanly.
    pub fn begin_write(&self) -> Result<WriteTransaction<'_>> {
        let write_permit = self.begin_write_permit()?;
        Ok(WriteTransaction {
            db: self,
            _write_permit: write_permit,
            completed: false,
        })
    }

    /// Begins an explicit atomic write transaction that owns an [`Arc<Database>`] handle,
    /// allowing `'static` storage in FFI bindings (Python / Node.js) or cross-thread handoff.
    pub fn begin_write_owned(self: &Arc<Self>) -> Result<OwnedWriteTransaction> {
        let write_permit = self.begin_write_permit()?;
        Ok(OwnedWriteTransaction {
            db: Arc::clone(self),
            _write_permit: write_permit,
            completed: false,
        })
    }

    /// Executes an MQL update statement (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`) inside an
    /// auto-committed atomic write transaction.
    pub fn execute(&self, mql: &str) -> Result<MutationSummary> {
        self.execute_with_params(mql, &Params::new())
    }

    /// Executes a parameterized MQL update statement inside an auto-committed atomic write transaction.
    pub fn execute_with_params(&self, mql: &str, params: &Params) -> Result<MutationSummary> {
        self.execute_with_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Executes a parameterized, cancellable MQL update statement inside an auto-committed atomic
    /// write transaction.
    pub fn execute_with_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<MutationSummary> {
        self.execute_with_cancel_and_hook(mql, params, cancel_token, None)
    }

    /// Executes a parameterized, cancellable MQL update statement with an optional external
    /// [`InterruptHook`] inside an auto-committed atomic write transaction.
    pub fn execute_with_cancel_and_hook(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        interrupt_hook: Option<InterruptHook>,
    ) -> Result<MutationSummary> {
        let mut tx = self.begin_write()?;
        let summary = tx.execute_with_cancel_and_hook(mql, params, cancel_token, interrupt_hook)?;
        tx.commit()?;
        Ok(summary)
    }

    /// Persists catalog statistics/metadata and flushes all dirty buffer pages to disk.
    ///
    /// Runs as an (otherwise empty) write transaction: `save_stats` can reallocate catalog and
    /// stats continuation pages and the free list, so its writes go through the rollback
    /// journal like any commit, and a crash mid-flush cannot tear them (S5).
    pub fn flush(&self) -> Result<()> {
        if self.config.read_only {
            return Ok(());
        }
        let _permit = self.begin_write_permit()?;
        self.commit_tx_unlocked()
    }

    /// Executes an MQL query without parameters and collects all resulting rows.
    pub fn query(&self, mql: &str) -> Result<QueryResult> {
        self.query_with_params(mql, &Params::new())
    }

    /// Executes an MQL query with bound `$param` values and collects all resulting rows.
    pub fn query_with_params(&self, mql: &str, params: &Params) -> Result<QueryResult> {
        self.query_stream(mql, params)?.collect_all()
    }

    /// Executes a parameterized MQL query with an externally controlled cancellation token and
    /// collects all resulting rows.
    pub fn query_with_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<QueryResult> {
        self.query_stream_with_cancel(mql, params, cancel_token)?
            .collect_all()
    }

    /// Parses and optimizes an MQL query, returning a lazy, cancellable [`RowStream`].
    pub fn query_stream(&self, mql: &str, params: &Params) -> Result<RowStream> {
        self.query_stream_with_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Parses and optimizes an MQL query with an externally controlled cancellation token.
    pub fn query_stream_with_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<RowStream> {
        let permit = RwGate::acquire_read_owned(&self.rw_gate)?;
        self.query_stream_unlocked(mql, params, cancel_token, Some(permit))
    }

    fn query_stream_unlocked(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        read_permit: Option<OwnedReadPermit>,
    ) -> Result<RowStream> {
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        let mut var_mgr = VarManager::new();
        let op = parse_query_with_params(mql, &mut var_mgr, self.catalog.clone(), params)
            .map_err(DatabaseError::ParseError)?;

        if matches!(op, Op::Explain { .. }) {
            return Err(DatabaseError::QueryExecution(
                "EXPLAIN queries must be executed via Database::explain()".into(),
            ));
        }
        if matches!(op, Op::Update { .. }) {
            return Err(DatabaseError::QueryExecution(
                "Update queries must be executed via Database::execute() or WriteTransaction::execute()".into(),
            ));
        }

        // Fail fast if any `$param` referenced in expressions is missing from `params`
        for param_name in op.get_all_params() {
            if !params.contains(&param_name) {
                return Err(DatabaseError::MissingParameter(param_name));
            }
        }

        let mut optimizer = Optimizer::new(self.catalog.clone(), var_mgr);
        let plan = optimizer.optimize_with_params(&op, params)?;

        let (col_names, proj_vars) = compute_projection(&op, &optimizer);
        let ctx = optimizer
            .create_context()
            .with_params(Arc::new(params.clone()))
            .with_cancel_token(cancel_token);

        Ok(RowStream {
            columns: Arc::from(col_names),
            proj_vars,
            plan: Some(plan),
            ctx,
            started: false,
            finished: false,
            _read_permit: read_permit,
            _graph_lease: Some(Arc::clone(&self.graph_lease)),
        })
    }

    /// Executes a read query and encodes the result as a TucoDB Columnar IPC (`TIPC`) byte buffer.
    pub fn query_ipc(&self, mql: &str, params: &Params, batch_size: usize) -> Result<Vec<u8>> {
        self.query_ipc_with_cancel(mql, params, batch_size, Arc::new(AtomicBool::new(false)))
    }

    /// Like [`Self::query_ipc`], with cooperative cancellation via `cancel_token`.
    pub fn query_ipc_with_cancel(
        &self,
        mql: &str,
        params: &Params,
        batch_size: usize,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        self.query_ipc_to_writer(mql, params, batch_size, cancel_token, &mut buf)?;
        Ok(buf)
    }

    /// Like [`Self::query_ipc_with_cancel`], optionally tagging every resolved edge and path with
    /// `graph_name` provenance (`COL_FLAG_HAS_GRAPH` / `QUALIFIED_EDGE` / `QUALIFIED_PATH`) while
    /// leaving `STREAM_FLAG_MULTI_GRAPH` unset. Used by `tucodb serve` so multi-tab UI clients
    /// always know which database owns an edge without changing single-graph `_e0` formatting.
    pub fn query_ipc_with_graph_name_and_cancel(
        &self,
        mql: &str,
        params: &Params,
        batch_size: usize,
        graph_name: Option<&str>,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        self.query_ipc_to_writer_with_graph_name(
            mql,
            params,
            batch_size,
            graph_name,
            cancel_token,
            &mut buf,
        )?;
        Ok(buf)
    }

    /// Streams a read query directly into `writer` as framed TIPC columnar `RecordBatch`es.
    ///
    /// Returns the total number of rows written.
    pub fn query_ipc_to_writer<W: io::Write>(
        &self,
        mql: &str,
        params: &Params,
        batch_size: usize,
        cancel_token: Arc<AtomicBool>,
        writer: &mut W,
    ) -> Result<u64> {
        self.query_ipc_to_writer_with_graph_name(
            mql,
            params,
            batch_size,
            None,
            cancel_token,
            writer,
        )
    }

    fn query_ipc_to_writer_with_graph_name<W: io::Write>(
        &self,
        mql: &str,
        params: &Params,
        batch_size: usize,
        graph_name: Option<&str>,
        cancel_token: Arc<AtomicBool>,
        writer: &mut W,
    ) -> Result<u64> {
        let started = Instant::now();
        let batch_size = if batch_size == 0 {
            DEFAULT_IPC_BATCH_SIZE
        } else {
            batch_size.clamp(1, 65_536)
        };
        let mut stream = self.query_stream_with_cancel(mql, params, cancel_token)?;
        let cols: Vec<String> = stream.columns().to_vec();
        let num_cols = cols.len();
        let mut ipc = IpcStreamWriter::new(writer);
        ipc.write_schema(&cols)?;

        let mut resolver = match graph_name {
            Some(name) => ValueResolver::with_graph_name(&self.catalog, Arc::from(name)),
            None => ValueResolver::new(&self.catalog),
        };
        let mut batch = crate::query::ipc::IpcBatchBuffer::new(num_cols, batch_size);
        let mut total_rows: u64 = 0;

        while let Some(row) = stream.next_row()? {
            batch.push_row(row.into_values(), &mut resolver)?;
            total_rows += 1;
            if batch.num_rows() >= batch_size {
                ipc.write_batch_buffer(&batch)?;
                batch.clear();
            }
        }
        if !batch.is_empty() {
            ipc.write_batch_buffer(&batch)?;
        }
        drop(stream);
        ipc.write_eos(total_rows, started.elapsed().as_secs_f64() * 1000.0)?;
        ipc.flush()?;
        Ok(total_rows)
    }

    /// Parses `mql` to tell what it does, without running it: for callers that must decide first
    /// whether to allow it.
    pub fn statement_kind(&self, mql: &str, params: &Params) -> Result<StatementKind> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        let mut var_mgr = VarManager::new();
        let op = parse_query_with_params(mql, &mut var_mgr, self.catalog.clone(), params)
            .map_err(DatabaseError::ParseError)?;
        Ok(match op {
            Op::Explain { .. } => StatementKind::Explain,
            Op::Update { .. } => StatementKind::Update,
            _ => StatementKind::Query,
        })
    }

    /// Executes an arbitrary MQL statement — a read query, an auto-committed transactional
    /// update, or an `EXPLAIN [ANALYZE]` statement — with cooperative cancellation support.
    pub fn execute_statement_with_cancel(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<StatementOutput> {
        self.execute_statement_with_cancel_and_hook(mql, params, cancel_token, None)
    }

    /// Like [`Self::execute_statement_with_cancel`], with an optional external [`InterruptHook`]
    /// for read queries and updates.
    pub fn execute_statement_with_cancel_and_hook(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        interrupt_hook: Option<InterruptHook>,
    ) -> Result<StatementOutput> {
        let permit = RwGate::acquire_read_owned(&self.rw_gate)?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;

        let mut var_mgr = VarManager::new();
        let parse_start = Instant::now();
        let op = parse_query_with_params(mql, &mut var_mgr, self.catalog.clone(), params)
            .map_err(DatabaseError::ParseError)?;
        let parse_time = parse_start.elapsed();

        if let Op::Explain {
            op: inner_op,
            analyze,
        } = op
        {
            for param_name in inner_op.get_all_params() {
                if !params.contains(&param_name) {
                    return Err(DatabaseError::MissingParameter(param_name));
                }
            }
            let report = run_explain_with_params(
                self.catalog.clone(),
                var_mgr,
                *inner_op,
                Arc::new(params.clone()),
                analyze,
                parse_time,
            )
            .map_err(DatabaseError::QueryExecution)?;
            return Ok(StatementOutput::Explain(Box::new(report)));
        }

        if matches!(op, Op::Update { .. }) {
            // Release the read permit before acquiring the exclusive write permit.
            drop(permit);
            let summary =
                self.execute_with_cancel_and_hook(mql, params, cancel_token, interrupt_hook)?;
            return Ok(StatementOutput::Update(summary));
        }

        for param_name in op.get_all_params() {
            if !params.contains(&param_name) {
                return Err(DatabaseError::MissingParameter(param_name));
            }
        }

        let mut optimizer = Optimizer::new(self.catalog.clone(), var_mgr);
        let plan = optimizer.optimize_with_params(&op, params)?;

        let (col_names, proj_vars) = compute_projection(&op, &optimizer);
        let ctx = optimizer
            .create_context()
            .with_params(Arc::new(params.clone()))
            .with_cancel_token(cancel_token);

        let mut stream = RowStream {
            columns: Arc::from(col_names),
            proj_vars,
            plan: Some(plan),
            ctx,
            started: false,
            finished: false,
            _read_permit: Some(permit),
            _graph_lease: Some(Arc::clone(&self.graph_lease)),
        };
        if interrupt_hook.is_some() {
            stream.set_interrupt_hook(interrupt_hook);
        }
        Ok(StatementOutput::Query(stream))
    }

    /// Generates an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query without parameters.
    pub fn explain(&self, mql: &str, analyze: bool) -> Result<ExplainReport> {
        self.explain_with_params(mql, &Params::new(), analyze)
    }

    /// Generates an `EXPLAIN` or `EXPLAIN ANALYZE` report for an MQL query with bound parameters.
    pub fn explain_with_params(
        &self,
        mql: &str,
        params: &Params,
        default_analyze: bool,
    ) -> Result<ExplainReport> {
        let _guard = self.rw_gate.acquire_read()?;
        self.buffer_manager.check_usable(self.catalog.graph_id)?;
        let mut var_mgr = VarManager::new();
        let parse_start = Instant::now();
        let op = parse_query_with_params(mql, &mut var_mgr, self.catalog.clone(), params)
            .map_err(DatabaseError::ParseError)?;
        let parse_time = parse_start.elapsed();

        let (inner_op, analyze) = match op {
            Op::Explain { op, analyze } => (*op, analyze),
            other => (other, default_analyze),
        };

        for param_name in inner_op.get_all_params() {
            if !params.contains(&param_name) {
                return Err(DatabaseError::MissingParameter(param_name));
            }
        }

        run_explain_with_params(
            self.catalog.clone(),
            var_mgr,
            inner_op,
            Arc::new(params.clone()),
            analyze,
            parse_time,
        )
        .map_err(DatabaseError::QueryExecution)
    }
    fn execute_update_unlocked(
        &self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        interrupt_hook: Option<InterruptHook>,
    ) -> Result<MutationSummary> {
        let mut var_mgr = VarManager::new();
        let op = parse_query_with_params(mql, &mut var_mgr, self.catalog.clone(), params)
            .map_err(DatabaseError::ParseError)?;

        if !matches!(op, Op::Update { .. }) {
            return Err(DatabaseError::QueryExecution(
                "Expected an update statement (INSERT, SET, REMOVE, DELETE); use query() for read queries".into(),
            ));
        }

        for param_name in op.get_all_params() {
            if !params.contains(&param_name) {
                return Err(DatabaseError::MissingParameter(param_name));
            }
        }

        let Op::Update { input, actions } = op else {
            unreachable!()
        };

        execute_update_with_hook(
            self.catalog.clone(),
            var_mgr,
            input.as_deref(),
            &actions,
            Arc::new(params.clone()),
            cancel_token,
            interrupt_hook,
        )
    }

    pub(crate) fn begin_write_tx_unlocked(&self) -> Result<()> {
        self.buffer_manager.begin_write_tx(self.catalog.graph_id)?;
        self.catalog.begin_tensor_tx();
        Ok(())
    }

    pub(crate) fn commit_tx_unlocked(&self) -> Result<()> {
        let commit_res = (|| -> Result<()> {
            self.catalog.prepare_tensor_commit()?;
            self.catalog.save_stats()?;
            self.catalog.notify_hooks_commit()?;
            self.buffer_manager.commit_write_tx(self.catalog.graph_id)?;
            self.catalog.finish_tensor_commit();
            Ok(())
        })();

        if let Err(err) = commit_res {
            let _ = self.rollback_tx_unlocked();
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn rollback_tx_unlocked(&self) -> Result<()> {
        self.buffer_manager
            .rollback_write_tx(self.catalog.graph_id)?;
        self.catalog.reload_in_memory_state()?;
        self.catalog.notify_hooks_rollback()?;
        Ok(())
    }
}

pub(crate) fn compute_projection(op: &Op, optimizer: &Optimizer) -> (Vec<String>, Vec<Var>) {
    match op {
        Op::GraphScope { op: inner, .. } => compute_projection(inner, optimizer),
        Op::Union {
            headers, out_vars, ..
        }
        | Op::ShowIndexes { headers, out_vars }
        | Op::ShowTextIndexes { headers, out_vars }
        | Op::ShowBm25Indexes { headers, out_vars }
        | Op::Describe {
            headers, out_vars, ..
        } => (headers.clone(), out_vars.clone()),
        Op::Return { projection, .. } => {
            let mut headers = Vec::with_capacity(projection.len());
            let mut vars = Vec::with_capacity(projection.len());
            for (expr, var) in projection {
                let header = if !var.is_anonymous() {
                    format!("?{}", var.name)
                } else {
                    format!("{}", expr)
                };
                headers.push(header);
                vars.push(var.clone());
            }
            (headers, vars)
        }
        _ => {
            let mut vars: Vec<Var> = op
                .get_all_vars()
                .into_iter()
                .filter(|v| !v.is_anonymous())
                .collect();
            vars.sort_by_key(|v| v.id);

            let mut headers: Vec<String> = vars.iter().map(|v| format!("?{}", v.name)).collect();

            for derived in op.get_all_derived_exprs() {
                match derived {
                    DerivedExpr::Property { var, key } => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(prop_var) = optimizer.get_property_var(&var, &key)
                            && !vars.contains(prop_var)
                        {
                            headers.push(format!("?{}.{}", var.name, key));
                            vars.push(prop_var.clone());
                        }
                    }
                    DerivedExpr::Labels(var) => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(labels_var) = optimizer.get_labels_var(&var)
                            && !vars.contains(labels_var)
                        {
                            headers.push(format!("?.LABELS({})", var));
                            vars.push(labels_var.clone());
                        }
                    }
                    DerivedExpr::Properties(var) => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(props_var) = optimizer.get_entity_properties_var(&var)
                            && !vars.contains(props_var)
                        {
                            headers.push(format!("?.PROPERTIES({})", var));
                            vars.push(props_var.clone());
                        }
                    }
                    DerivedExpr::QualifiedProperty { .. }
                    | DerivedExpr::QualifiedLabels { .. }
                    | DerivedExpr::QualifiedProperties { .. } => {}
                }
            }
            (headers, vars)
        }
    }
}

/// Exclusive, ACID write transaction backed by the page-level rollback journal.
///
/// Automatically rolls back all changes if dropped without calling [`WriteTransaction::commit`].
pub struct WriteTransaction<'a> {
    db: &'a Database,
    _write_permit: WritePermit,
    completed: bool,
}

impl<'a> WriteTransaction<'a> {
    /// Returns direct access to the underlying [`GraphCatalog`] for programmatic mutations
    /// inside this transaction.
    pub fn catalog(&self) -> &Arc<GraphCatalog> {
        &self.db.catalog
    }

    /// Executes an MQL update statement (`INSERT`, `SET`, `REMOVE`, `[DETACH] DELETE`) within
    /// this transaction without committing yet.
    pub fn execute(&mut self, mql: &str) -> Result<MutationSummary> {
        self.execute_with_params(mql, &Params::new())
    }

    /// Executes a parameterized MQL update statement within this transaction without committing yet.
    pub fn execute_with_params(&mut self, mql: &str, params: &Params) -> Result<MutationSummary> {
        self.execute_with_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Executes a parameterized, cancellable MQL update statement within this transaction.
    pub fn execute_with_cancel(
        &mut self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<MutationSummary> {
        self.execute_with_cancel_and_hook(mql, params, cancel_token, None)
    }

    /// Executes a parameterized, cancellable MQL update statement with an optional external
    /// [`InterruptHook`] within this transaction.
    pub fn execute_with_cancel_and_hook(
        &mut self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        interrupt_hook: Option<InterruptHook>,
    ) -> Result<MutationSummary> {
        self.db
            .execute_update_unlocked(mql, params, cancel_token, interrupt_hook)
    }

    /// Runs a read query inside this open transaction (supports read-your-own-writes).
    pub fn query(&self, mql: &str) -> Result<QueryResult> {
        self.query_with_params(mql, &Params::new())
    }

    /// Runs a parameterized read query inside this open transaction (read-your-own-writes).
    pub fn query_with_params(&self, mql: &str, params: &Params) -> Result<QueryResult> {
        self.db
            .query_stream_unlocked(mql, params, Arc::new(AtomicBool::new(false)), None)?
            .collect_all()
    }

    /// Creates, populates, and registers a persistent text search index inside this transaction.
    pub fn create_text_index(
        &self,
        name: &str,
        target: IndexTarget,
        property_key: &str,
        config: TextIndexConfig,
    ) -> Result<(SecondaryIndexMeta, TextIndexBuildSummary)> {
        self.db
            .catalog
            .create_text_index(name, target, property_key, config)
    }

    /// Drops a named text search index inside this transaction.
    pub fn drop_text_index(&self, name: &str) -> Result<bool> {
        self.db.catalog.drop_text_index(name)
    }

    /// Commits all mutations performed in this transaction atomically to disk.
    pub fn commit(mut self) -> Result<()> {
        self.completed = true;
        self.db.commit_tx_unlocked()
    }

    /// Explicitly rolls back all mutations performed in this transaction.
    pub fn rollback(mut self) -> Result<()> {
        self.completed = true;
        self.db.rollback_tx_unlocked()
    }
}

impl Drop for WriteTransaction<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.db.rollback_tx_unlocked();
        }
    }
}

/// Owned exclusive ACID write transaction backed by the page-level rollback journal.
///
/// Functionally identical to [`WriteTransaction`], but owns an [`Arc<Database>`] handle so it
/// can be stored in `'static` FFI bindings (Python / Node.js) or moved across threads safely.
/// Automatically rolls back all changes if dropped without calling [`OwnedWriteTransaction::commit`].
pub struct OwnedWriteTransaction {
    db: Arc<Database>,
    _write_permit: WritePermit,
    completed: bool,
}

impl OwnedWriteTransaction {
    /// Returns the underlying [`GraphCatalog`] for programmatic inspection inside this transaction.
    pub fn catalog(&self) -> &Arc<GraphCatalog> {
        &self.db.catalog
    }

    /// Executes an MQL update statement within this transaction without committing yet.
    pub fn execute(&mut self, mql: &str) -> Result<MutationSummary> {
        self.execute_with_params(mql, &Params::new())
    }

    /// Executes a parameterized MQL update statement within this transaction without committing yet.
    pub fn execute_with_params(&mut self, mql: &str, params: &Params) -> Result<MutationSummary> {
        self.execute_with_cancel(mql, params, Arc::new(AtomicBool::new(false)))
    }

    /// Executes a parameterized, cancellable MQL update statement within this transaction.
    pub fn execute_with_cancel(
        &mut self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
    ) -> Result<MutationSummary> {
        self.execute_with_cancel_and_hook(mql, params, cancel_token, None)
    }

    /// Executes a parameterized, cancellable MQL update statement with an optional external
    /// [`InterruptHook`] within this transaction.
    pub fn execute_with_cancel_and_hook(
        &mut self,
        mql: &str,
        params: &Params,
        cancel_token: Arc<AtomicBool>,
        interrupt_hook: Option<InterruptHook>,
    ) -> Result<MutationSummary> {
        self.db
            .execute_update_unlocked(mql, params, cancel_token, interrupt_hook)
    }

    /// Runs a read query inside this open transaction (supports read-your-own-writes).
    pub fn query(&self, mql: &str) -> Result<QueryResult> {
        self.query_with_params(mql, &Params::new())
    }

    /// Runs a parameterized read query inside this open transaction (read-your-own-writes).
    pub fn query_with_params(&self, mql: &str, params: &Params) -> Result<QueryResult> {
        self.db
            .query_stream_unlocked(mql, params, Arc::new(AtomicBool::new(false)), None)?
            .collect_all()
    }

    /// Commits all mutations performed in this transaction atomically to disk.
    pub fn commit(mut self) -> Result<()> {
        self.completed = true;
        self.db.commit_tx_unlocked()
    }

    /// Explicitly rolls back all mutations performed in this transaction.
    pub fn rollback(mut self) -> Result<()> {
        self.completed = true;
        self.db.rollback_tx_unlocked()
    }
}

impl Drop for OwnedWriteTransaction {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self.db.rollback_tx_unlocked();
        }
    }
}

#[cfg(test)]
mod commit_point_tests {
    use super::*;
    use crate::storage::journal::tests::{FAIL_COMMIT, FAIL_REMOVE};

    fn value_of_v(db: &Database) -> Value {
        db.query("MATCH (?n :N) RETURN ?n.v").unwrap().rows()[0].values()[0].clone()
    }

    /// S10: if the commit point fails, the transaction is rolled back everywhere: the caller
    /// gets an error, memory shows the old value, and so does the database after reopening.
    #[test]
    fn failed_commit_point_rolls_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::create(&db_path).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();

        FAIL_COMMIT.with(|f| f.set(true));
        let res = db.execute("MATCH (?n :N) SET ?n.v = 2");
        FAIL_COMMIT.with(|f| f.set(false));
        assert!(res.is_err());
        assert_eq!(value_of_v(&db), Value::Int(1));
        drop(db);
        let db = Database::open(&db_path).unwrap();
        assert_eq!(value_of_v(&db), Value::Int(1));
    }

    /// S10: once the commit point succeeded, failing to delete the journal does not matter:
    /// the caller gets `Ok`, and reopening keeps the new value (the stale journal is ignored).
    #[test]
    fn journal_left_after_commit_keeps_commit() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::create(&db_path).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();

        FAIL_REMOVE.with(|f| f.set(true));
        let res = db.execute("MATCH (?n :N) SET ?n.v = 2");
        FAIL_REMOVE.with(|f| f.set(false));
        res.unwrap();
        let journal = crate::storage::journal::journal_path_for(&db_path);
        assert!(
            journal.exists(),
            "the test needs the journal to be left behind"
        );
        drop(db);
        let db = Database::open(&db_path).unwrap();
        assert_eq!(value_of_v(&db), Value::Int(2));
        assert!(!journal.exists());
    }

    /// S5: `flush` runs as a journaled transaction and leaves no journal behind.
    #[test]
    fn flush_is_a_journaled_transaction() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("test.db");
        let db = Database::create(&db_path).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();
        FAIL_COMMIT.with(|f| f.set(true));
        assert!(
            db.flush().is_err(),
            "flush must go through the journal's commit point"
        );
        FAIL_COMMIT.with(|f| f.set(false));
        db.flush().unwrap();
        let journal = crate::storage::journal::journal_path_for(&db_path);
        assert!(!journal.exists());
        drop(db);
        let db = Database::open(&db_path).unwrap();
        assert_eq!(value_of_v(&db), Value::Int(1));
    }
}

#[cfg(test)]
mod sim_fs_tests {
    use super::*;
    use crate::storage::vfs::sim::{CrashPolicy, SimFs};

    fn config(fs: &Arc<SimFs>) -> DatabaseConfig {
        DatabaseConfig {
            vfs: Vfs::Sim(fs.clone()),
            ..DatabaseConfig::default()
        }
    }

    fn value_of_v(db: &Database) -> Value {
        db.query("MATCH (?n :N) RETURN ?n.v").unwrap().rows()[0].values()[0].clone()
    }

    /// The whole engine runs on the simulated file system, and a committed transaction
    /// survives a power loss that flushed nothing it did not sync (the `DropAll` image).
    #[test]
    fn committed_data_survives_power_loss_on_sim_fs() {
        let fs = SimFs::new();
        let path = Path::new("/g/graph.db");
        let db = Database::create_with_config(path, config(&fs)).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();
        db.execute("MATCH (?n :N) SET ?n.v = 2").unwrap();
        assert!(fs.file_paths().contains(&path.to_path_buf()));

        for policy in CrashPolicy::all(1) {
            let image = fs.crash_image(policy);
            let db = Database::open_with_config(path, config(&image)).unwrap();
            assert_eq!(value_of_v(&db), Value::Int(2), "{policy:?}");
        }
        drop(db);
    }

    /// S10: the directory sync after a commit deletes its journal fails. The commit is
    /// reported, so it must survive a power loss that brings the journal back: the commit
    /// record written after `.db`'s last page tells recovery the journal is committed. The
    /// record is removed by the next transaction, and by recovery.
    #[test]
    fn commit_survives_journal_reappearing() {
        use crate::storage::journal::tests::FAIL_DIR_SYNC;
        use crate::storage::journal::{COMMIT_RECORD_SIZE, journal_path_for};
        use crate::storage::page::PAGE_SIZE;
        let fs = SimFs::new();
        let path = Path::new("/g/graph.db");
        let db = Database::create_with_config(path, config(&fs)).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();

        FAIL_DIR_SYNC.with(|f| f.set(true));
        let res = db.execute("MATCH (?n :N) SET ?n.v = 2");
        FAIL_DIR_SYNC.with(|f| f.set(false));
        res.unwrap();

        // Power loss now: the journal's deletion was never synced, so it comes back.
        let image = fs.crash_image(CrashPolicy::DropAll);
        assert!(
            image.file_paths().contains(&journal_path_for(path)),
            "the journal is back"
        );
        let reopened = Database::open_with_config(path, config(&image)).unwrap();
        assert_eq!(
            value_of_v(&reopened),
            Value::Int(2),
            "the reported commit was rolled back"
        );
        let len = fs.contents(path).unwrap().len();
        assert_eq!(
            len % PAGE_SIZE,
            COMMIT_RECORD_SIZE,
            "a commit record follows the pages"
        );
        assert_eq!(
            image.contents(path).unwrap().len() % PAGE_SIZE,
            0,
            "recovery removed the record"
        );
        assert!(!image.file_paths().contains(&journal_path_for(path)));
        drop(reopened);

        // Without a crash, the next transaction syncs the directory and removes the record.
        db.execute("MATCH (?n :N) SET ?n.v = 3").unwrap();
        assert_eq!(fs.contents(path).unwrap().len() % PAGE_SIZE, 0);
        assert_eq!(value_of_v(&db), Value::Int(3));
    }

    /// S12: an I/O error during a rollback poisons the handle instead of leaving the
    /// rolled-back changes in memory (and letting the next transaction truncate the journal
    /// that undoes them). Reopening recovers from the journal.
    #[test]
    fn failed_rollback_poisons_until_reopen() {
        let fs = SimFs::new();
        let path = Path::new("/g/graph.db");
        let db = Database::create_with_config(path, config(&fs)).unwrap();
        db.execute("INSERT (N1 :N {v: 1})").unwrap();

        let mut tx = db.begin_write().unwrap();
        tx.execute("MATCH (?n :N) SET ?n.v = 2").unwrap();
        tx.execute("INSERT (Z :Z)").unwrap();
        fs.set_fail_at(Some(fs.ops() + 1));
        assert!(tx.rollback().is_err());

        let needs_recovery = |r: Result<()>| matches!(r, Err(DatabaseError::NeedsRecovery(_)));
        assert!(needs_recovery(db.query("MATCH (?n) RETURN ?n").map(|_| ())));
        assert!(needs_recovery(db.execute("INSERT (Y :Y)").map(|_| ())));
        assert!(needs_recovery(db.begin_write().map(|_| ())));
        assert!(needs_recovery(db.flush()));
        drop(db);

        let db = Database::open_with_config(path, config(&fs)).unwrap();
        assert_eq!(value_of_v(&db), Value::Int(1));
        assert!(db.query("MATCH (?n :Z) RETURN ?n").unwrap().is_empty());
        db.execute("INSERT (Y :Y)").unwrap();
    }
}
