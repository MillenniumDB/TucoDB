use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use crate::storage::buffer_manager::{BufferManager, BufferPoolStats};
use crate::storage::has_tucodb_magic;
use crate::storage::journal::journal_path_for;
use crate::{Database, DatabaseConfig, ImportConfig, ImportSummary};
use serde::Serialize;

use super::error::ApiError;
use super::snapshot::restore_snapshot_from_reader;
use super::storage::GraphStore;

/// Default graph name used in single-database mode and for `/v1/...` shorthand routes.
pub const DEFAULT_DB_NAME: &str = "default";

/// Maximum number of `/`-separated segments in a graph path (e.g. `org/team/prod/users`).
pub const MAX_PATH_DEPTH: usize = 8;
/// Maximum total byte length of a graph or namespace path.
pub const MAX_PATH_LEN: usize = 256;

/// Aggregated buffer pool counters across all shared shards (or the single database).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct BufferPoolMetrics {
    pub page_hits: u64,
    pub page_misses: u64,
    pub evictions: u64,
    pub dirty_flushes: u64,
}

impl BufferPoolMetrics {
    fn add(&mut self, stats: BufferPoolStats) {
        self.page_hits = self.page_hits.saturating_add(stats.page_hits);
        self.page_misses = self.page_misses.saturating_add(stats.page_misses);
        self.evictions = self.evictions.saturating_add(stats.evictions);
        self.dirty_flushes = self.dirty_flushes.saturating_add(stats.dirty_flushes);
    }
}

/// Runtime cache, storage, and buffer-pool observability snapshot returned by
/// [`DatabaseManager::metrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManagerMetrics {
    pub mode: &'static str,
    pub read_only: bool,
    pub loaded_graphs: usize,
    /// Total on-disk / `tmpfs` bytes occupied by currently loaded graph `.db` files.
    pub cached_bytes: u64,
    pub max_loaded_graphs: Option<usize>,
    pub max_cache_bytes: Option<u64>,
    pub shared_pool_shards: usize,
    pub hydrations: u64,
    pub hydration_errors: u64,
    pub evictions: u64,
    pub remote_pushes: u64,
    pub remote_push_errors: u64,
    pub buffer_pool: BufferPoolMetrics,
}

/// Summary entry returned by `GET /v1/dbs`.
#[derive(Debug, Clone, Serialize)]
pub struct DatabaseEntry {
    /// Full graph path (e.g. `"social"` or `"org/team/social"`).
    pub name: String,
    /// Parent namespace path (`""` for top-level graphs, `"org/team"` for `"org/team/social"`).
    pub namespace: String,
    pub loaded: bool,
    pub read_only: bool,
    /// Its file name, in single-database mode, where `name` is always `default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Summary entry returned by `GET /v1/namespaces`.
#[derive(Debug, Clone, Serialize)]
pub struct NamespaceEntry {
    pub name: String,
    /// Total graphs in this namespace and any nested sub-namespaces.
    pub graph_count: usize,
    /// Graphs directly inside this namespace (excluding nested sub-namespaces).
    pub direct_graph_count: usize,
}

/// Splits a full graph path into `(namespace, short_name)`.
pub fn split_namespace(full_name: &str) -> (&str, &str) {
    match full_name.rsplit_once('/') {
        Some((ns, leaf)) => (ns, leaf),
        None => ("", full_name),
    }
}

fn validate_segment(seg: &str, kind: &str) -> Result<(), ApiError> {
    let bytes = seg.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("{kind} segment must be between 1 and 64 characters"),
        ));
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("{kind} segment must start with an ASCII letter or digit"),
        ));
    }
    if seg.ends_with('.') || seg.contains("..") {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("{kind} segment may not end with '.' or contain '..'"),
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-' || *b == b'.')
    {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("{kind} segment may contain only ASCII letters, digits, '_', '-', and '.'"),
        ));
    }
    Ok(())
}

/// Validates a graph database path (`seg` or `ns1/ns2/.../seg`, up to 8 segments).
///
/// Each segment matches `[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}`, rejecting `.`, `..`, empty segments,
/// backslashes, and leading underscores (reserved for `_server`).
pub fn validate_db_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty() || name.len() > MAX_PATH_LEN {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("Database name must be between 1 and {MAX_PATH_LEN} characters"),
        ));
    }
    let segments: Vec<&str> = name.split('/').collect();
    if segments.len() > MAX_PATH_DEPTH {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            format!("Database path exceeds maximum depth of {MAX_PATH_DEPTH} segments"),
        ));
    }
    for seg in segments {
        validate_segment(seg, "Database name")?;
    }
    Ok(())
}

/// Validates a non-empty namespace path (`ns1` or `ns1/ns2/...`, up to 7 segments so a graph
/// placed inside it stays within [`MAX_PATH_DEPTH`]).
pub fn validate_namespace_name(ns: &str) -> Result<(), ApiError> {
    if ns.is_empty() || ns.len() > MAX_PATH_LEN {
        return Err(ApiError::bad_request(
            "INVALID_NAMESPACE",
            format!("Namespace must be between 1 and {MAX_PATH_LEN} characters"),
        ));
    }
    let segments: Vec<&str> = ns.split('/').collect();
    if segments.len() >= MAX_PATH_DEPTH {
        return Err(ApiError::bad_request(
            "INVALID_NAMESPACE",
            format!(
                "Namespace exceeds maximum depth of {} segments",
                MAX_PATH_DEPTH - 1
            ),
        ));
    }
    for seg in segments {
        validate_segment(seg, "Namespace")
            .map_err(|e| ApiError::bad_request("INVALID_NAMESPACE", e.message))?;
    }
    Ok(())
}

/// Combines an optional namespace and graph name into a validated full graph path.
pub fn join_db_name(namespace: Option<&str>, name: &str) -> Result<String, ApiError> {
    match namespace.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ns) => {
            validate_namespace_name(ns)?;
            validate_db_name(name)?;
            let full = format!("{ns}/{name}");
            validate_db_name(&full)?;
            Ok(full)
        }
        None => {
            validate_db_name(name)?;
            Ok(name.to_string())
        }
    }
}

fn path_for_segments(root: &Path, logical: &str) -> PathBuf {
    let mut out = root.to_path_buf();
    for seg in logical.split('/') {
        out.push(seg);
    }
    out
}

/// Canonical single-file path for server-created graphs (`org/team/social` -> `<root>/org/team/social.db`).
fn canonical_db_file(root: &Path, logical: &str) -> PathBuf {
    let (ns, leaf) = split_namespace(logical);
    let parent = if ns.is_empty() {
        root.to_path_buf()
    } else {
        path_for_segments(root, ns)
    };
    parent.join(format!("{leaf}.db"))
}

fn is_tucodb_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with("-journal") || n.starts_with('.'))
    {
        return false;
    }
    has_tucodb_magic(path).unwrap_or(false) || journal_path_for(path).is_file()
}

/// Resolves an existing single-file database for `logical` in `data_dir`.
///
/// Checks both the canonical `<ns>/<leaf>.db` path and the exact `<ns>/<leaf>` path (allowing
/// users to drop arbitrary-filename TucoDB files detected by magic number into `--data-dir`).
fn find_existing_db_file(data_dir: &Path, logical: &str) -> Option<PathBuf> {
    let canonical = canonical_db_file(data_dir, logical);
    if is_tucodb_file(&canonical) {
        return Some(canonical);
    }
    let exact = path_for_segments(data_dir, logical);
    if is_tucodb_file(&exact) {
        return Some(exact);
    }
    None
}

fn check_no_ancestor_is_graph(
    data_dir: &Path,
    loaded: &HashMap<String, Arc<LoadedGraph>>,
    store: Option<&dyn GraphStore>,
    logical: &str,
) -> Result<(), ApiError> {
    let mut prefix = String::new();
    let segs: Vec<&str> = logical.split('/').collect();
    for seg in &segs[..segs.len().saturating_sub(1)] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(seg);
        let exists_remote = match store {
            Some(s) => s.exists(&prefix)?,
            None => false,
        };
        if loaded.contains_key(&prefix)
            || find_existing_db_file(data_dir, &prefix).is_some()
            || exists_remote
        {
            return Err(ApiError::conflict(
                "PATH_CONFLICT",
                format!(
                    "Cannot use '{prefix}' as a namespace because a graph with that name already exists"
                ),
            ));
        }
    }
    Ok(())
}

fn walk_data_dir(
    root: &Path,
    rel: &str,
    depth: usize,
    graphs: &mut BTreeSet<String>,
    namespaces: &mut BTreeSet<String>,
) {
    if depth >= MAX_PATH_DEPTH {
        return;
    }
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        path_for_segments(root, rel)
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let Some(raw_name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let child_path = entry.path();

        if ft.is_file() {
            if !is_tucodb_file(&child_path) {
                continue;
            }
            let seg = raw_name.strip_suffix(".db").unwrap_or(&raw_name);
            if validate_segment(seg, "Database name").is_err() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                seg.to_string()
            } else {
                format!("{rel}/{seg}")
            };
            graphs.insert(child_rel);
        } else if ft.is_dir() {
            if validate_segment(&raw_name, "Namespace").is_err() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                raw_name
            } else {
                format!("{rel}/{raw_name}")
            };
            if depth + 1 < MAX_PATH_DEPTH {
                namespaces.insert(child_rel.clone());
            }
            walk_data_dir(root, &child_rel, depth + 1, graphs, namespaces);
        }
    }
}

fn ensure_default_graph(
    data_dir: &Path,
    db_config: &DatabaseConfig,
    ns: &str,
    skip_full_name: Option<&str>,
) -> Result<(), ApiError> {
    if db_config.read_only {
        return Ok(());
    }
    let default_name = if ns.is_empty() {
        DEFAULT_DB_NAME.to_string()
    } else {
        format!("{ns}/{DEFAULT_DB_NAME}")
    };
    if skip_full_name == Some(default_name.as_str()) {
        return Ok(());
    }
    if find_existing_db_file(data_dir, &default_name).is_some()
        || path_for_segments(data_dir, &default_name).is_dir()
    {
        return Ok(());
    }
    let default_file = canonical_db_file(data_dir, &default_name);
    // Create and immediately drop so the default graph opens lazily on first request.
    let db = Database::create_with_config(&default_file, db_config.clone())?;
    drop(db);
    Ok(())
}

fn ensure_namespace_chain_defaults(
    data_dir: &Path,
    db_config: &DatabaseConfig,
    ns: &str,
    skip_full_name: Option<&str>,
) -> Result<(), ApiError> {
    if ns.is_empty() || db_config.read_only {
        return Ok(());
    }
    let mut prefix = String::new();
    for seg in ns.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(seg);
        let ns_dir = path_for_segments(data_dir, &prefix);
        fs::create_dir_all(&ns_dir).map_err(|e| {
            ApiError::internal(format!(
                "Failed to create namespace directory '{}': {e}",
                ns_dir.display()
            ))
        })?;
        ensure_default_graph(data_dir, db_config, &prefix, skip_full_name)?;
    }
    Ok(())
}

/// Options controlling multi-graph [`DatabaseManager`] caching, buffer-pool sharing, eviction,
/// and remote storage separation.
#[derive(Debug, Clone)]
pub struct MultiDbOptions {
    /// Share a pooled set of [`BufferManager`] shards across all loaded graphs instead of
    /// allocating a separate buffer pool per database. Defaults to `true`.
    pub shared_buffer_pool: bool,
    /// Explicit total size (in bytes) across all shared [`BufferManager`] shards. When `None`,
    /// uses `db_config.buffer_pool_bytes`.
    pub shared_buffer_pool_bytes: Option<usize>,
    /// Number of independent [`BufferManager`] shards to partition the shared buffer pool into
    /// (reduces cross-tenant mutex contention and per-shard frame count). When `None`, defaults
    /// to `(total_bytes / 4 MiB).clamp(1, 16)`.
    pub shared_buffer_pool_shards: Option<usize>,
    /// Optional LRU cap on the number of graphs simultaneously open in memory.
    pub max_loaded_graphs: Option<usize>,
    /// Optional LRU byte budget on total local `.db` cache size across loaded graphs (critical
    /// on Cloud Run where `/tmp` is memory-backed `tmpfs`).
    pub max_cache_bytes: Option<u64>,
    /// Optional idle duration after which unused graphs are flushed, synced, and unloaded.
    pub idle_ttl: Option<Duration>,
    /// Optional remote durable storage backend (e.g. GCS + single-writer lease store).
    pub graph_store: Option<Arc<dyn GraphStore>>,
    /// When `graph_store` is set, automatically push a snapshot after writes (`execute`, `tx`,
    /// `flush`, `create`, `import`, `restore_snapshot`). Defaults to `true`.
    pub sync_on_write: bool,
    /// Automatically initialize a `default` graph in root and newly created namespaces. Defaults
    /// to `true` (set `false` for cloud multi-tenant pods).
    pub create_default_graph: bool,
}

impl Default for MultiDbOptions {
    fn default() -> Self {
        Self {
            shared_buffer_pool: true,
            shared_buffer_pool_bytes: None,
            shared_buffer_pool_shards: None,
            max_loaded_graphs: None,
            max_cache_bytes: None,
            idle_ttl: None,
            graph_store: None,
            sync_on_write: true,
            create_default_graph: true,
        }
    }
}

impl MultiDbOptions {
    pub fn with_shared_buffer_pool(mut self, enabled: bool) -> Self {
        self.shared_buffer_pool = enabled;
        self
    }

    pub fn with_shared_buffer_pool_bytes(mut self, bytes: usize) -> Self {
        self.shared_buffer_pool = true;
        self.shared_buffer_pool_bytes = Some(bytes);
        self
    }

    pub fn with_shared_buffer_pool_shards(mut self, shards: usize) -> Self {
        self.shared_buffer_pool = true;
        self.shared_buffer_pool_shards = Some(shards.max(1));
        self
    }

    pub fn with_max_loaded_graphs(mut self, max: usize) -> Self {
        self.max_loaded_graphs = Some(max.max(1));
        self
    }

    pub fn with_max_cache_bytes(mut self, bytes: u64) -> Self {
        self.max_cache_bytes = Some(bytes.max(4096));
        self
    }

    pub fn with_idle_ttl(mut self, ttl: Duration) -> Self {
        self.idle_ttl = Some(ttl);
        self
    }

    pub fn with_graph_store(mut self, store: Arc<dyn GraphStore>) -> Self {
        self.graph_store = Some(store);
        self
    }

    pub fn with_sync_on_write(mut self, sync: bool) -> Self {
        self.sync_on_write = sync;
        self
    }

    pub fn with_create_default_graph(mut self, create: bool) -> Self {
        self.create_default_graph = create;
        self
    }
}

fn shard_index_for(name: &str, shard_count: usize) -> usize {
    if shard_count <= 1 {
        return 0;
    }
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in name.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (hash as usize) % shard_count
}

struct LoadedGraph {
    db: Arc<Database>,
    last_accessed_ms: AtomicU64,
    file_bytes: AtomicU64,
    dirty: AtomicBool,
    generation: Mutex<Option<String>>,
}

impl LoadedGraph {
    fn new(
        db: Arc<Database>,
        now_ms: u64,
        file_bytes: u64,
        dirty: bool,
        generation: Option<String>,
    ) -> Self {
        Self {
            db,
            last_accessed_ms: AtomicU64::new(now_ms),
            file_bytes: AtomicU64::new(file_bytes),
            dirty: AtomicBool::new(dirty),
            generation: Mutex::new(generation),
        }
    }

    fn touch(&self, now_ms: u64) {
        self.last_accessed_ms.store(now_ms, Ordering::Relaxed);
    }

    fn last_accessed_ms(&self) -> u64 {
        self.last_accessed_ms.load(Ordering::Relaxed)
    }

    fn file_bytes(&self) -> u64 {
        self.file_bytes.load(Ordering::Relaxed)
    }

    fn is_busy(&self) -> bool {
        Arc::strong_count(&self.db) > 1
    }
}

fn file_size_bytes(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

type LoadedDbMap = RwLock<HashMap<String, Arc<LoadedGraph>>>;

struct MultiState {
    data_dir: PathBuf,
    db_config: DatabaseConfig,
    /// Sharded shared buffer pools (empty when `shared_buffer_pool == false`).
    shared_bms: Vec<Arc<BufferManager>>,
    /// Loaded graph map; lock is held ONLY for short in-memory map operations, never across disk
    /// or remote `GraphStore` I/O.
    loaded: LoadedDbMap,
    /// Per-graph lifecycle locks (singleflight for hydration, create, delete, unload).
    /// Lock order: ALWAYS acquire a per-graph lock before `loaded`.
    graph_locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
    max_loaded_graphs: Option<usize>,
    max_cache_bytes: Option<u64>,
    idle_ttl: Option<Duration>,
    graph_store: Option<Arc<dyn GraphStore>>,
    sync_on_write: bool,
    create_default_graph: bool,
    started_at: Instant,
    cached_bytes: AtomicU64,
    hydrations: AtomicU64,
    hydration_errors: AtomicU64,
    evictions: AtomicU64,
    remote_pushes: AtomicU64,
    remote_push_errors: AtomicU64,
}

impl MultiState {
    fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    fn add_cached_bytes(&self, bytes: u64) {
        if bytes > 0 {
            self.cached_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
    }

    fn sub_cached_bytes(&self, bytes: u64) {
        if bytes > 0 {
            let mut cur = self.cached_bytes.load(Ordering::Relaxed);
            while let Err(next) = self.cached_bytes.compare_exchange_weak(
                cur,
                cur.saturating_sub(bytes),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                cur = next;
            }
        }
    }

    fn refresh_entry_bytes(&self, entry: &LoadedGraph) {
        let new_bytes = file_size_bytes(entry.db.path());
        let old_bytes = entry.file_bytes.swap(new_bytes, Ordering::Relaxed);
        if new_bytes > old_bytes {
            self.add_cached_bytes(new_bytes - old_bytes);
        } else if old_bytes > new_bytes {
            self.sub_cached_bytes(old_bytes - new_bytes);
        }
    }

    fn lock_graph(&self, name: &str) -> Arc<Mutex<()>> {
        let mut map = self.graph_locks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(weak) = map.get(name)
            && let Some(existing) = weak.upgrade()
        {
            return existing;
        }
        if map.len() > 256 {
            map.retain(|_, w| w.strong_count() > 0);
        }
        let lock = Arc::new(Mutex::new(()));
        map.insert(name.to_string(), Arc::downgrade(&lock));
        lock
    }

    fn shard_for(&self, name: &str) -> Option<&Arc<BufferManager>> {
        if self.shared_bms.is_empty() {
            None
        } else {
            let idx = shard_index_for(name, self.shared_bms.len());
            Some(&self.shared_bms[idx])
        }
    }

    fn open_db(&self, name: &str, db_file: &Path) -> Result<Database, ApiError> {
        let db = match self.shard_for(name) {
            Some(bm) => {
                Database::open_with_buffer_manager(db_file, self.db_config.clone(), Arc::clone(bm))?
            }
            None => Database::open_with_config(db_file, self.db_config.clone())?,
        };
        Ok(db)
    }

    fn create_db(&self, name: &str, db_file: &Path) -> Result<Database, ApiError> {
        let db = match self.shard_for(name) {
            Some(bm) => Database::create_with_buffer_manager(
                db_file,
                self.db_config.clone(),
                Arc::clone(bm),
            )?,
            None => Database::create_with_config(db_file, self.db_config.clone())?,
        };
        Ok(db)
    }

    fn import_db<R: BufRead>(
        &self,
        name: &str,
        reader: &mut R,
        db_file: &Path,
        import_cfg: ImportConfig,
    ) -> Result<(Database, ImportSummary), ApiError> {
        let res = match self.shard_for(name) {
            Some(bm) => Database::import_from_reader_with_buffer_manager(
                reader,
                db_file,
                import_cfg,
                self.db_config.clone(),
                Arc::clone(bm),
            )?,
            None => {
                Database::import_from_reader(reader, db_file, import_cfg, self.db_config.clone())?
            }
        };
        Ok(res)
    }

    /// Pushes a consistent snapshot of `entry` to the configured [`GraphStore`].
    ///
    /// Only triggers a journaled `db.flush()` when the database actually has unflushed dirty
    /// frames in memory (avoiding a redundant second ACID transaction after `execute`/`tx.commit`).
    fn push_entry_exact(&self, name: &str, entry: &LoadedGraph) -> Result<(), ApiError> {
        let Some(store) = self.graph_store.as_deref() else {
            return Ok(());
        };
        if self.db_config.read_only {
            return Ok(());
        }
        let mut gen_guard = entry.generation.lock().unwrap_or_else(|e| e.into_inner());
        if entry.db.has_dirty_pages() {
            entry.db.flush()?;
        }
        let db_path = entry.db.path().to_path_buf();
        let expected = gen_guard.clone();
        let mut store_result: Option<Result<Option<String>, ApiError>> = None;
        entry.db.with_read_lock(|| {
            store_result = Some(store.push_graph(name, &db_path, expected.as_deref()));
            Ok(())
        })?;
        match store_result.expect("read lock closure always executes") {
            Ok(next_gen) => {
                *gen_guard = next_gen;
                entry.dirty.store(false, Ordering::Release);
                self.remote_pushes.fetch_add(1, Ordering::Relaxed);
                self.refresh_entry_bytes(entry);
                Ok(())
            }
            Err(err) => {
                self.remote_push_errors.fetch_add(1, Ordering::Relaxed);
                Err(err)
            }
        }
    }

    /// Unloads a single graph using only its per-graph lock so unrelated tenants never stall on
    /// flush, remote snapshot push, or lease release.
    fn unload_graph(&self, name: &str) -> Result<bool, ApiError> {
        let graph_lock = self.lock_graph(name);
        let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());

        let entry = {
            let mut guard = self.loaded.write().unwrap_or_else(|e| e.into_inner());
            let Some(entry_ref) = guard.get(name) else {
                return Ok(false);
            };
            if entry_ref.is_busy() || Arc::strong_count(entry_ref) > 1 {
                return Err(ApiError::conflict(
                    "DATABASE_BUSY",
                    format!(
                        "Database '{name}' has active operations; retry unload once they finish"
                    ),
                ));
            }
            let removed = guard.remove(name).expect("entry checked above");
            self.sub_cached_bytes(removed.file_bytes());
            removed
        };

        let db_path = entry.db.path().to_path_buf();
        if !self.db_config.read_only {
            if entry.db.has_dirty_pages()
                && let Err(err) = entry.db.flush()
            {
                self.add_cached_bytes(entry.file_bytes());
                self.loaded
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(name.to_string(), entry);
                return Err(ApiError::from(err));
            }
            if self.graph_store.is_some()
                && entry.dirty.load(Ordering::Acquire)
                && let Err(err) = self.push_entry_exact(name, &entry)
            {
                // Preserve dirty graph in memory so mutations are not lost on transient push failure.
                self.add_cached_bytes(entry.file_bytes());
                self.loaded
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(name.to_string(), entry);
                return Err(err);
            }
        }

        drop(entry);

        if let Some(store) = self.graph_store.as_deref() {
            // Remote storage holds the durable copy; reclaim local NVMe/tmpfs cache space.
            let _ = fs::remove_file(&db_path);
            let _ = fs::remove_file(journal_path_for(&db_path));
            store.release_lease(name)?;
        }
        Ok(true)
    }

    fn evict_lru(&self, protect: &str) {
        if self.max_loaded_graphs.is_none() && self.max_cache_bytes.is_none() {
            return;
        }
        let mut skipped = HashSet::new();
        loop {
            let victim = {
                let guard = self.loaded.read().unwrap_or_else(|e| e.into_inner());
                let over_count = self.max_loaded_graphs.is_some_and(|cap| guard.len() > cap);
                let over_bytes = self
                    .max_cache_bytes
                    .is_some_and(|cap| self.cached_bytes.load(Ordering::Relaxed) > cap);
                if !over_count && !over_bytes {
                    return;
                }
                guard
                    .iter()
                    .filter(|(k, e)| {
                        k.as_str() != protect
                            && !skipped.contains(k.as_str())
                            && !e.is_busy()
                            && Arc::strong_count(e) == 1
                    })
                    .min_by_key(|(_, e)| e.last_accessed_ms())
                    .map(|(k, _)| k.clone())
            };
            let Some(victim_name) = victim else {
                break;
            };
            match self.unload_graph(&victim_name) {
                Ok(true) => {
                    self.evictions.fetch_add(1, Ordering::Relaxed);
                }
                Ok(false) => {}
                Err(_) => {
                    skipped.insert(victim_name);
                }
            }
        }
    }
}

enum ManagerMode {
    Single {
        db: RwLock<Option<Arc<Database>>>,
        read_only: bool,
    },
    Multi(Box<MultiState>),
}

/// Manages either a single opened [`Database`] handle or a multi-graph `--data-dir` directory
/// supporting arbitrary nested namespaces (`org/team/graph`).
pub struct DatabaseManager {
    mode: ManagerMode,
}

impl DatabaseManager {
    /// Creates a single-database manager wrapping an already-opened [`Arc<Database>`].
    pub fn single(db: Arc<Database>) -> Self {
        let read_only = db.config().read_only;
        Self {
            mode: ManagerMode::Single {
                db: RwLock::new(Some(db)),
                read_only,
            },
        }
    }

    /// Creates a multi-graph manager backed by `data_dir` using default [`MultiDbOptions`].
    ///
    /// When writable, automatically ensures the default (root) namespace contains an empty
    /// `default` graph so `/v1/query` and the web UI work immediately on a fresh data directory.
    pub fn multi(data_dir: PathBuf, db_config: DatabaseConfig) -> Result<Self, ApiError> {
        Self::multi_with_options(data_dir, db_config, MultiDbOptions::default())
    }

    /// Creates a multi-graph manager backed by `data_dir` with explicit [`MultiDbOptions`]
    /// (shared buffer pool sizing, LRU/idle eviction, and optional remote [`GraphStore`]).
    pub fn multi_with_options(
        data_dir: PathBuf,
        db_config: DatabaseConfig,
        options: MultiDbOptions,
    ) -> Result<Self, ApiError> {
        if !db_config.read_only || options.graph_store.is_some() {
            fs::create_dir_all(&data_dir).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create data directory '{}': {e}",
                    data_dir.display()
                ))
            })?;
        } else if !data_dir.is_dir() {
            return Err(ApiError::not_found(
                "NOT_FOUND",
                format!("Data directory '{}' does not exist", data_dir.display()),
            ));
        }

        if !db_config.read_only && options.create_default_graph && options.graph_store.is_none() {
            ensure_default_graph(&data_dir, &db_config, "", None)?;
        }

        let shared_bms = if options.shared_buffer_pool {
            let total_bytes = options
                .shared_buffer_pool_bytes
                .unwrap_or(db_config.buffer_pool_bytes);
            let shard_count = options
                .shared_buffer_pool_shards
                .unwrap_or_else(|| (total_bytes / (4 * 1024 * 1024)).clamp(1, 16));
            let per_shard_bytes = (total_bytes / shard_count).max(4096);
            let mut bms = Vec::with_capacity(shard_count);
            for _ in 0..shard_count {
                bms.push(BufferManager::new_with_vfs(
                    per_shard_bytes,
                    db_config.vfs.clone(),
                )?);
            }
            bms
        } else {
            Vec::new()
        };

        Ok(Self {
            mode: ManagerMode::Multi(Box::new(MultiState {
                data_dir,
                db_config,
                shared_bms,
                loaded: RwLock::new(HashMap::new()),
                graph_locks: Mutex::new(HashMap::new()),
                max_loaded_graphs: options.max_loaded_graphs,
                max_cache_bytes: options.max_cache_bytes,
                idle_ttl: options.idle_ttl,
                graph_store: options.graph_store,
                sync_on_write: options.sync_on_write,
                create_default_graph: options.create_default_graph,
                started_at: Instant::now(),
                cached_bytes: AtomicU64::new(0),
                hydrations: AtomicU64::new(0),
                hydration_errors: AtomicU64::new(0),
                evictions: AtomicU64::new(0),
                remote_pushes: AtomicU64::new(0),
                remote_push_errors: AtomicU64::new(0),
            })),
        })
    }

    pub fn is_multi(&self) -> bool {
        matches!(self.mode, ManagerMode::Multi(_))
    }

    pub fn is_read_only(&self) -> bool {
        match &self.mode {
            ManagerMode::Single { read_only, .. } => *read_only,
            ManagerMode::Multi(m) => m.db_config.read_only,
        }
    }

    pub fn mode_name(&self) -> &'static str {
        if self.is_multi() { "multi" } else { "single" }
    }

    /// Returns the `_server/tmp` scratch directory in multi-graph mode (or system temp dir).
    pub fn scratch_dir(&self) -> PathBuf {
        match &self.mode {
            ManagerMode::Multi(m) => m.data_dir.join("_server").join("tmp"),
            ManagerMode::Single { .. } => std::env::temp_dir(),
        }
    }

    /// Returns the configured idle eviction TTL, if any.
    pub fn idle_ttl(&self) -> Option<Duration> {
        match &self.mode {
            ManagerMode::Multi(m) => m.idle_ttl,
            ManagerMode::Single { .. } => None,
        }
    }

    /// Returns the number of graphs currently loaded in memory.
    pub fn loaded_count(&self) -> usize {
        match &self.mode {
            ManagerMode::Single { db, .. } => {
                usize::from(db.read().unwrap_or_else(|e| e.into_inner()).is_some())
            }
            ManagerMode::Multi(m) => m.loaded.read().unwrap_or_else(|e| e.into_inner()).len(),
        }
    }

    /// Returns the first shared [`BufferManager`] shard when multi-graph shared pooling is enabled.
    pub fn shared_buffer_manager(&self) -> Option<&Arc<BufferManager>> {
        match &self.mode {
            ManagerMode::Multi(m) => m.shared_bms.first(),
            ManagerMode::Single { .. } => None,
        }
    }

    /// Returns all shared [`BufferManager`] shards when multi-graph shared pooling is enabled.
    pub fn shared_buffer_managers(&self) -> &[Arc<BufferManager>] {
        match &self.mode {
            ManagerMode::Multi(m) => &m.shared_bms,
            ManagerMode::Single { .. } => &[],
        }
    }

    /// Returns the total number of registered graphs across all shared [`BufferManager`] shards.
    pub fn active_shared_graph_count(&self) -> usize {
        self.shared_buffer_managers()
            .iter()
            .map(|bm| bm.active_graph_count())
            .sum()
    }

    /// Returns a snapshot of runtime cache, remote storage, and buffer-pool observability metrics.
    pub fn metrics(&self) -> ManagerMetrics {
        match &self.mode {
            ManagerMode::Single { db, read_only } => {
                let guard = db.read().unwrap_or_else(|e| e.into_inner());
                let (loaded_graphs, cached_bytes, mut buffer_pool) = match guard.as_ref() {
                    Some(d) => {
                        let mut bp = BufferPoolMetrics::default();
                        bp.add(d.buffer_pool_stats());
                        (1, file_size_bytes(d.path()), bp)
                    }
                    None => (0, 0, BufferPoolMetrics::default()),
                };
                let _ = &mut buffer_pool;
                ManagerMetrics {
                    mode: "single",
                    read_only: *read_only,
                    loaded_graphs,
                    cached_bytes,
                    max_loaded_graphs: None,
                    max_cache_bytes: None,
                    shared_pool_shards: 0,
                    hydrations: 0,
                    hydration_errors: 0,
                    evictions: 0,
                    remote_pushes: 0,
                    remote_push_errors: 0,
                    buffer_pool,
                }
            }
            ManagerMode::Multi(m) => {
                let loaded_guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
                let loaded_graphs = loaded_guard.len();
                let mut buffer_pool = BufferPoolMetrics::default();
                if !m.shared_bms.is_empty() {
                    for bm in &m.shared_bms {
                        buffer_pool.add(bm.stats());
                    }
                } else {
                    for entry in loaded_guard.values() {
                        buffer_pool.add(entry.db.buffer_pool_stats());
                    }
                }
                ManagerMetrics {
                    mode: "multi",
                    read_only: m.db_config.read_only,
                    loaded_graphs,
                    cached_bytes: m.cached_bytes.load(Ordering::Relaxed),
                    max_loaded_graphs: m.max_loaded_graphs,
                    max_cache_bytes: m.max_cache_bytes,
                    shared_pool_shards: m.shared_bms.len(),
                    hydrations: m.hydrations.load(Ordering::Relaxed),
                    hydration_errors: m.hydration_errors.load(Ordering::Relaxed),
                    evictions: m.evictions.load(Ordering::Relaxed),
                    remote_pushes: m.remote_pushes.load(Ordering::Relaxed),
                    remote_push_errors: m.remote_push_errors.load(Ordering::Relaxed),
                    buffer_pool,
                }
            }
        }
    }

    /// Lists all graphs known to this manager, sorted by full path.
    pub fn list(&self) -> Result<Vec<DatabaseEntry>, ApiError> {
        self.list_with_prefix(None)
    }

    /// Lists graphs known to this manager matching an optional logical prefix (e.g. `Some("acme/")`),
    /// forwarding the prefix to [`GraphStore::list_graphs_with_prefix`] to avoid full-bucket scans.
    pub fn list_with_prefix(&self, prefix: Option<&str>) -> Result<Vec<DatabaseEntry>, ApiError> {
        let norm_prefix = prefix.filter(|p| !p.is_empty());
        match &self.mode {
            ManagerMode::Single { db, read_only } => {
                if let Some(p) = norm_prefix
                    && !DEFAULT_DB_NAME.starts_with(p)
                {
                    return Ok(Vec::new());
                }
                let guard = db.read().unwrap_or_else(|e| e.into_inner());
                let loaded = guard.is_some();
                let file = guard
                    .as_ref()
                    .and_then(|db| db.path().file_name())
                    .map(|name| name.to_string_lossy().into_owned());
                Ok(vec![DatabaseEntry {
                    name: DEFAULT_DB_NAME.to_string(),
                    namespace: String::new(),
                    loaded,
                    read_only: *read_only,
                    file,
                }])
            }
            ManagerMode::Multi(m) => {
                let loaded_guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
                let mut names: BTreeSet<String> = loaded_guard
                    .keys()
                    .filter(|k| norm_prefix.is_none_or(|p| k.starts_with(p)))
                    .cloned()
                    .collect();
                let mut _namespaces = BTreeSet::new();
                if let Some(p) = norm_prefix {
                    let ns_dir = p.trim_end_matches('/');
                    if !ns_dir.is_empty() && path_for_segments(&m.data_dir, ns_dir).is_dir() {
                        let depth = ns_dir.split('/').count();
                        walk_data_dir(&m.data_dir, ns_dir, depth, &mut names, &mut _namespaces);
                    } else if find_existing_db_file(&m.data_dir, ns_dir).is_some() {
                        names.insert(ns_dir.to_string());
                    } else {
                        walk_data_dir(&m.data_dir, "", 0, &mut names, &mut _namespaces);
                    }
                    names.retain(|n| n.starts_with(p));
                } else {
                    walk_data_dir(&m.data_dir, "", 0, &mut names, &mut _namespaces);
                }
                if let Some(store) = m.graph_store.as_deref() {
                    for remote in store.list_graphs_with_prefix(norm_prefix)? {
                        if validate_db_name(&remote).is_ok()
                            && norm_prefix.is_none_or(|p| remote.starts_with(p))
                        {
                            names.insert(remote);
                        }
                    }
                }

                Ok(names
                    .into_iter()
                    .map(|name| {
                        let is_loaded = loaded_guard.contains_key(&name);
                        let (ns, _) = split_namespace(&name);
                        DatabaseEntry {
                            namespace: ns.to_string(),
                            name,
                            loaded: is_loaded,
                            read_only: m.db_config.read_only,
                            file: None,
                        }
                    })
                    .collect())
            }
        }
    }

    /// Lists all namespaces (including empty ones) with the count of graphs inside each
    /// namespace (including nested descendants).
    pub fn list_namespaces(&self) -> Result<Vec<NamespaceEntry>, ApiError> {
        match &self.mode {
            ManagerMode::Single { .. } => Ok(Vec::new()),
            ManagerMode::Multi(m) => {
                let loaded_guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
                let mut graphs: BTreeSet<String> = loaded_guard.keys().cloned().collect();
                let mut namespaces = BTreeSet::new();
                walk_data_dir(&m.data_dir, "", 0, &mut graphs, &mut namespaces);
                if let Some(store) = m.graph_store.as_deref() {
                    for remote in store.list_graphs()? {
                        if validate_db_name(&remote).is_ok() {
                            graphs.insert(remote);
                        }
                    }
                }

                // Ensure every ancestor namespace of a loaded/remote graph is included.
                for g in &graphs {
                    let mut prefix = String::new();
                    let segs: Vec<&str> = g.split('/').collect();
                    for seg in &segs[..segs.len().saturating_sub(1)] {
                        if !prefix.is_empty() {
                            prefix.push('/');
                        }
                        prefix.push_str(seg);
                        namespaces.insert(prefix.clone());
                    }
                }

                let mut counts: BTreeMap<String, (usize, usize)> =
                    namespaces.into_iter().map(|ns| (ns, (0, 0))).collect();
                for g in &graphs {
                    let (direct_ns, _) = split_namespace(g);
                    if let Some((_, direct)) = counts.get_mut(direct_ns) {
                        *direct += 1;
                    }
                    let mut prefix = String::new();
                    let segs: Vec<&str> = g.split('/').collect();
                    for seg in &segs[..segs.len().saturating_sub(1)] {
                        if !prefix.is_empty() {
                            prefix.push('/');
                        }
                        prefix.push_str(seg);
                        if let Some((total, _)) = counts.get_mut(&prefix) {
                            *total += 1;
                        }
                    }
                }

                Ok(counts
                    .into_iter()
                    .map(|(name, (graph_count, direct_graph_count))| NamespaceEntry {
                        name,
                        graph_count,
                        direct_graph_count,
                    })
                    .collect())
            }
        }
    }

    /// Creates an explicit (possibly nested) namespace directory in `--data-dir` mode and
    /// initializes an empty `default` graph inside each newly created namespace when
    /// `create_default_graph` is enabled.
    pub fn create_namespace(&self, ns: &str) -> Result<(), ApiError> {
        let m = self.require_multi_writable()?;
        validate_namespace_name(ns)?;

        let guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
        check_no_ancestor_is_graph(&m.data_dir, &guard, m.graph_store.as_deref(), ns)?;
        let ns_dir = path_for_segments(&m.data_dir, ns);
        let exists_remote = match m.graph_store.as_deref() {
            Some(s) => s.exists(ns)?,
            None => false,
        };
        if guard.contains_key(ns)
            || find_existing_db_file(&m.data_dir, ns).is_some()
            || exists_remote
        {
            return Err(ApiError::conflict(
                "PATH_CONFLICT",
                format!("Cannot create namespace '{ns}': a graph with that name already exists"),
            ));
        }
        if ns_dir.exists() {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Namespace '{ns}' already exists"),
            ));
        }
        if m.create_default_graph && m.graph_store.is_none() {
            ensure_namespace_chain_defaults(&m.data_dir, &m.db_config, ns, None)?;
        } else {
            fs::create_dir_all(&ns_dir).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create namespace directory '{}': {e}",
                    ns_dir.display()
                ))
            })?;
        }
        Ok(())
    }

    /// Deletes a namespace directory in `--data-dir` mode.
    ///
    /// When `force` is `false`, fails with `409 NAMESPACE_NOT_EMPTY` if the namespace contains any
    /// graphs or sub-namespaces. When `force` is `true`, closes and deletes all graphs inside the
    /// namespace (failing with `409 DATABASE_BUSY` without deleting anything if any graph has
    /// active operations). Returns the number of deleted graphs.
    pub fn delete_namespace(&self, ns: &str, force: bool) -> Result<usize, ApiError> {
        let m = self.require_multi_writable()?;
        validate_namespace_name(ns)?;

        let ns_dir = path_for_segments(&m.data_dir, ns);
        let prefix = format!("{ns}/");
        let base_depth = ns.split('/').count();

        // Snapshot candidate graph keys before taking per-graph locks in deterministic sorted
        // order (lock order: `graph_locks` -> `loaded`), preventing races with concurrent
        // singleflight `get()`/`create()` calls under this namespace.
        let mut candidate_keys = BTreeSet::new();
        {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            if guard.contains_key(ns) {
                return Err(ApiError::bad_request(
                    "NOT_A_NAMESPACE",
                    format!("'{ns}' is a graph, not a namespace; use DELETE /v1/dbs/{ns}"),
                ));
            }
            for key in guard.keys() {
                if key.starts_with(&prefix) {
                    candidate_keys.insert(key.clone());
                }
            }
        }
        if ns_dir.is_dir() {
            let mut tmp_ns = BTreeSet::new();
            walk_data_dir(
                &m.data_dir,
                ns,
                base_depth,
                &mut candidate_keys,
                &mut tmp_ns,
            );
        }
        if let Some(store) = m.graph_store.as_deref() {
            for g in store.list_graphs()? {
                if g.starts_with(&prefix) {
                    candidate_keys.insert(g);
                }
            }
        }

        let per_graph_arcs: Vec<Arc<Mutex<()>>> =
            candidate_keys.iter().map(|k| m.lock_graph(k)).collect();
        let _per_graph_guards: Vec<_> = per_graph_arcs
            .iter()
            .map(|l| l.lock().unwrap_or_else(|e| e.into_inner()))
            .collect();

        let exists_remote_graph = match m.graph_store.as_deref() {
            Some(s) => s.exists(ns)?,
            None => false,
        };

        let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
        if guard.contains_key(ns)
            || find_existing_db_file(&m.data_dir, ns).is_some()
            || exists_remote_graph
        {
            return Err(ApiError::bad_request(
                "NOT_A_NAMESPACE",
                format!("'{ns}' is a graph, not a namespace; use DELETE /v1/dbs/{ns}"),
            ));
        }

        let mut all_graphs = BTreeSet::new();
        let mut child_ns = BTreeSet::new();
        if ns_dir.is_dir() {
            walk_data_dir(&m.data_dir, ns, base_depth, &mut all_graphs, &mut child_ns);
        }
        for key in guard.keys() {
            if key.starts_with(&prefix) {
                all_graphs.insert(key.clone());
            }
        }
        let mut remote_graphs = Vec::new();
        if let Some(store) = m.graph_store.as_deref() {
            for g in store.list_graphs()? {
                if g.starts_with(&prefix) {
                    all_graphs.insert(g.clone());
                    remote_graphs.push(g);
                }
            }
        }

        if !ns_dir.is_dir() && all_graphs.is_empty() {
            return Err(ApiError::not_found(
                "NAMESPACE_NOT_FOUND",
                format!("Namespace '{ns}' does not exist"),
            ));
        }

        if !force && (!all_graphs.is_empty() || !child_ns.is_empty()) {
            return Err(ApiError::conflict(
                "NAMESPACE_NOT_EMPTY",
                format!(
                    "Namespace '{ns}' is not empty ({} graph(s)); pass ?force=true to delete recursively",
                    all_graphs.len()
                ),
            ));
        }

        // Check none of the loaded graphs under this namespace are currently busy.
        let loaded_keys: Vec<String> = guard
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for key in &loaded_keys {
            if let Some(entry) = guard.get(key)
                && (entry.is_busy() || Arc::strong_count(entry) > 1)
            {
                return Err(ApiError::conflict(
                    "DATABASE_BUSY",
                    format!(
                        "Database '{key}' has active operations; retry deletion once they finish"
                    ),
                ));
            }
        }

        // Unload all graphs under the namespace so OS file locks are released before removal.
        let removed_entries: Vec<Arc<LoadedGraph>> = loaded_keys
            .iter()
            .filter_map(|key| {
                let removed = guard.remove(key)?;
                m.sub_cached_bytes(removed.file_bytes());
                Some(removed)
            })
            .collect();
        drop(guard);
        drop(removed_entries);

        if let Some(store) = m.graph_store.as_deref() {
            for g in &remote_graphs {
                store.delete_graph(g)?;
            }
            for key in &loaded_keys {
                let _ = store.release_lease(key);
            }
        }

        if ns_dir.is_dir() {
            fs::remove_dir_all(&ns_dir).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to delete namespace directory '{}': {e}",
                    ns_dir.display()
                ))
            })?;
        }

        Ok(all_graphs.len())
    }

    /// Resolves and (in multi-graph mode) lazily opens or hydrates the named [`Database`].
    pub fn get(&self, name: &str) -> Result<Arc<Database>, ApiError> {
        match &self.mode {
            ManagerMode::Single { db, .. } => {
                if name != DEFAULT_DB_NAME {
                    return Err(ApiError::not_found(
                        "DATABASE_NOT_FOUND",
                        format!(
                            "Database '{name}' not found (server is running in single-database mode; use '{DEFAULT_DB_NAME}')"
                        ),
                    ));
                }
                let guard = db.read().unwrap_or_else(|e| e.into_inner());
                guard.as_ref().map(Arc::clone).ok_or_else(|| {
                    ApiError::service_unavailable("SHUTTING_DOWN", "Server is shutting down")
                })
            }
            ManagerMode::Multi(m) => {
                validate_db_name(name)?;
                // Fast path: already loaded in memory (shared read lock, never blocked by other
                // tenants' hydration or eviction I/O).
                {
                    let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get(name) {
                        entry.touch(m.now_ms());
                        return Ok(Arc::clone(&entry.db));
                    }
                }

                // Cold path: per-graph singleflight lock so concurrent requests for the same
                // cold graph coalesce while all other tenants proceed unblocked.
                let graph_lock = m.lock_graph(name);
                let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());
                {
                    let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = guard.get(name) {
                        entry.touch(m.now_ms());
                        return Ok(Arc::clone(&entry.db));
                    }
                }

                let (db_file, generation, hydrated) =
                    if let Some(existing) = find_existing_db_file(&m.data_dir, name) {
                        (existing, None, false)
                    } else if let Some(store) = m.graph_store.as_deref() {
                        let dest = canonical_db_file(&m.data_dir, name);
                        if let Some(parent) = dest.parent() {
                            fs::create_dir_all(parent).map_err(|e| {
                                ApiError::internal(format!(
                                    "Failed to create cache directory '{}': {e}",
                                    parent.display()
                                ))
                            })?;
                        }
                        match store.pull_graph(name, &dest, m.db_config.read_only) {
                            Ok(Some(pulled)) => {
                                m.hydrations.fetch_add(1, Ordering::Relaxed);
                                (dest, pulled.generation, true)
                            }
                            Ok(None) => {
                                let _ = fs::remove_file(&dest);
                                return Err(ApiError::not_found(
                                    "DATABASE_NOT_FOUND",
                                    format!("Database '{name}' does not exist"),
                                ));
                            }
                            Err(err) => {
                                m.hydration_errors.fetch_add(1, Ordering::Relaxed);
                                let _ = fs::remove_file(&dest);
                                return Err(err);
                            }
                        }
                    } else {
                        return Err(ApiError::not_found(
                            "DATABASE_NOT_FOUND",
                            format!("Database '{name}' does not exist"),
                        ));
                    };

                let opened = match m.open_db(name, &db_file) {
                    Ok(db) => Arc::new(db),
                    Err(err) => {
                        if hydrated {
                            m.hydration_errors.fetch_add(1, Ordering::Relaxed);
                        }
                        if let Some(store) = m.graph_store.as_deref() {
                            let _ = fs::remove_file(&db_file);
                            let _ = store.release_lease(name);
                        }
                        return Err(err);
                    }
                };
                let bytes = file_size_bytes(&db_file);
                let entry = Arc::new(LoadedGraph::new(
                    Arc::clone(&opened),
                    m.now_ms(),
                    bytes,
                    false,
                    generation,
                ));
                {
                    let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
                    guard.insert(name.to_string(), entry);
                    m.add_cached_bytes(bytes);
                }
                drop(_g);
                m.evict_lru(name);
                Ok(opened)
            }
        }
    }

    /// Marks `name` as having committed local mutations and, when a remote [`GraphStore`] is
    /// configured with `sync_on_write`, immediately pushes a consistent snapshot to remote storage.
    pub fn notify_write(&self, name: &str) -> Result<(), ApiError> {
        let ManagerMode::Multi(m) = &self.mode else {
            return Ok(());
        };
        let entry = {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = guard.get(name) else {
                return Ok(());
            };
            entry.touch(m.now_ms());
            entry.dirty.store(true, Ordering::Release);
            Arc::clone(entry)
        };
        if m.graph_store.is_some() && m.sync_on_write {
            m.push_entry_exact(name, &entry)?;
        } else {
            m.refresh_entry_bytes(&entry);
        }
        Ok(())
    }

    /// Flushes `name` and pushes a consistent snapshot to the configured [`GraphStore`] (no-op
    /// when no remote store is configured or `name` is not loaded).
    pub fn sync_graph(&self, name: &str) -> Result<(), ApiError> {
        let ManagerMode::Multi(m) = &self.mode else {
            return Ok(());
        };
        let entry = {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            guard.get(name).map(Arc::clone)
        };
        if let Some(entry) = entry {
            m.push_entry_exact(name, &entry)?;
        }
        Ok(())
    }

    /// Flushes, syncs (if dirty with a remote [`GraphStore`]), and unloads `name` from memory,
    /// releasing its frames from the shared [`BufferManager`] and its OS file lock.
    ///
    /// When a remote [`GraphStore`] is configured, also removes the local cache file and releases
    /// the remote compute lease. Returns `Ok(true)` if the graph was unloaded, `Ok(false)` if it
    /// was not loaded, or `409 DATABASE_BUSY` if active operations still hold a handle.
    pub fn unload(&self, name: &str) -> Result<bool, ApiError> {
        let ManagerMode::Multi(m) = &self.mode else {
            return Err(ApiError::bad_request(
                "SINGLE_DB_MODE",
                "Graph unloading requires multi-database (--data-dir) mode",
            ));
        };
        validate_db_name(name)?;
        m.unload_graph(name)
    }

    /// Unloads all idle graphs whose last access exceeds the configured `idle_ttl` (skipping any
    /// graph currently busy with active operations). Returns the number of evicted graphs.
    pub fn evict_idle(&self) -> Result<usize, ApiError> {
        let ManagerMode::Multi(m) = &self.mode else {
            return Ok(0);
        };
        let Some(ttl) = m.idle_ttl else {
            return Ok(0);
        };
        let ttl_ms = ttl.as_millis() as u64;
        let now = m.now_ms();

        let candidates: Vec<String> = {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|(_, e)| {
                    !e.is_busy()
                        && Arc::strong_count(e) == 1
                        && now.saturating_sub(e.last_accessed_ms()) >= ttl_ms
                })
                .map(|(k, _)| k.clone())
                .collect()
        };

        let mut evicted = 0usize;
        let mut first_err: Option<ApiError> = None;
        for name in candidates {
            match m.unload_graph(&name) {
                Ok(true) => {
                    m.evictions.fetch_add(1, Ordering::Relaxed);
                    evicted += 1;
                }
                Ok(false) => {}
                Err(err) if err.code == "DATABASE_BUSY" => {}
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(evicted)
    }

    /// Creates a new empty graph in `--data-dir` mode (auto-creating parent namespace dirs).
    pub fn create(&self, name: &str) -> Result<Arc<Database>, ApiError> {
        let m = self.require_multi_writable()?;
        validate_db_name(name)?;

        let graph_lock = m.lock_graph(name);
        let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            check_no_ancestor_is_graph(&m.data_dir, &guard, m.graph_store.as_deref(), name)?;
            if guard.contains_key(name) {
                return Err(ApiError::conflict(
                    "ALREADY_EXISTS",
                    format!("Database or namespace '{name}' already exists"),
                ));
            }
        }
        let ns_conflict_dir = path_for_segments(&m.data_dir, name);
        let db_file = canonical_db_file(&m.data_dir, name);
        let exists_remote = match m.graph_store.as_deref() {
            Some(s) => s.exists(name)?,
            None => false,
        };
        if find_existing_db_file(&m.data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
            || exists_remote
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        if m.create_default_graph && m.graph_store.is_none() {
            ensure_namespace_chain_defaults(&m.data_dir, &m.db_config, ns, Some(name))?;
        } else if let Some(parent) = db_file.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }

        let created = Arc::new(m.create_db(name, &db_file)?);
        let bytes = file_size_bytes(&db_file);
        let entry = Arc::new(LoadedGraph::new(
            Arc::clone(&created),
            m.now_ms(),
            bytes,
            true,
            None,
        ));
        if m.graph_store.is_some()
            && m.sync_on_write
            && let Err(err) = m.push_entry_exact(name, &entry)
        {
            drop(entry);
            drop(created);
            let _ = fs::remove_file(&db_file);
            let _ = fs::remove_file(journal_path_for(&db_file));
            return Err(err);
        }
        {
            let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
            m.add_cached_bytes(entry.file_bytes());
            guard.insert(name.to_string(), entry);
        }
        drop(_g);
        m.evict_lru(name);
        Ok(created)
    }

    /// Bulk-imports a Quad Model (`.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz`) stream
    /// into a brand-new named graph (auto-creating parent namespace dirs).
    pub fn import_qm_from_reader<R: BufRead>(
        &self,
        name: &str,
        reader: &mut R,
    ) -> Result<ImportSummary, ApiError> {
        let m = self.require_multi_writable()?;
        validate_db_name(name)?;

        let graph_lock = m.lock_graph(name);
        let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            check_no_ancestor_is_graph(&m.data_dir, &guard, m.graph_store.as_deref(), name)?;
            if guard.contains_key(name) {
                return Err(ApiError::conflict(
                    "ALREADY_EXISTS",
                    format!("Database or namespace '{name}' already exists"),
                ));
            }
        }
        let ns_conflict_dir = path_for_segments(&m.data_dir, name);
        let db_file = canonical_db_file(&m.data_dir, name);
        let exists_remote = match m.graph_store.as_deref() {
            Some(s) => s.exists(name)?,
            None => false,
        };
        if find_existing_db_file(&m.data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
            || exists_remote
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        if m.create_default_graph && m.graph_store.is_none() {
            ensure_namespace_chain_defaults(&m.data_dir, &m.db_config, ns, Some(name))?;
        } else if let Some(parent) = db_file.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }

        let spill_dir = m.data_dir.join("_server").join("tmp");
        let _ = fs::create_dir_all(&spill_dir);
        let import_cfg = ImportConfig {
            temp_dir: Some(spill_dir),
            ..Default::default()
        };

        let import_res = m.import_db(name, reader, &db_file, import_cfg);

        match import_res {
            Ok((db, summary)) => {
                let bytes = file_size_bytes(&db_file);
                let entry = Arc::new(LoadedGraph::new(
                    Arc::new(db),
                    m.now_ms(),
                    bytes,
                    true,
                    None,
                ));
                if m.graph_store.is_some()
                    && m.sync_on_write
                    && let Err(err) = m.push_entry_exact(name, &entry)
                {
                    drop(entry);
                    let _ = fs::remove_file(&db_file);
                    let _ = fs::remove_file(journal_path_for(&db_file));
                    return Err(err);
                }
                {
                    let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
                    m.add_cached_bytes(entry.file_bytes());
                    guard.insert(name.to_string(), entry);
                }
                drop(_g);
                m.evict_lru(name);
                Ok(summary)
            }
            Err(err) => {
                let _ = fs::remove_file(&db_file);
                let _ = fs::remove_file(journal_path_for(&db_file));
                Err(err)
            }
        }
    }

    /// Bulk-imports an in-memory Quad Model (`.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz`)
    /// payload into a brand-new named graph.
    pub fn import_qm(&self, name: &str, qm_bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        let mut cursor = Cursor::new(qm_bytes);
        self.import_qm_from_reader(name, &mut cursor)
    }

    /// Restores a graph snapshot stream (raw TucoDB database file or legacy `.tar`) into a
    /// brand-new named graph (auto-creating parent namespace dirs).
    pub fn restore_snapshot_from_reader<R: Read>(
        &self,
        name: &str,
        reader: &mut R,
        max_bytes: u64,
    ) -> Result<Arc<Database>, ApiError> {
        let m = self.require_multi_writable()?;
        validate_db_name(name)?;

        let graph_lock = m.lock_graph(name);
        let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let guard = m.loaded.read().unwrap_or_else(|e| e.into_inner());
            check_no_ancestor_is_graph(&m.data_dir, &guard, m.graph_store.as_deref(), name)?;
            if guard.contains_key(name) {
                return Err(ApiError::conflict(
                    "ALREADY_EXISTS",
                    format!("Database or namespace '{name}' already exists"),
                ));
            }
        }
        let ns_conflict_dir = path_for_segments(&m.data_dir, name);
        let db_file = canonical_db_file(&m.data_dir, name);
        let exists_remote = match m.graph_store.as_deref() {
            Some(s) => s.exists(name)?,
            None => false,
        };
        if find_existing_db_file(&m.data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
            || exists_remote
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        if m.create_default_graph && m.graph_store.is_none() {
            ensure_namespace_chain_defaults(&m.data_dir, &m.db_config, ns, Some(name))?;
        } else if let Some(parent) = db_file.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create parent directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }

        if let Err(err) = restore_snapshot_from_reader(reader, &db_file, max_bytes) {
            let _ = fs::remove_file(&db_file);
            return Err(err);
        }

        match m.open_db(name, &db_file) {
            Ok(db) => {
                let db = Arc::new(db);
                let bytes = file_size_bytes(&db_file);
                let entry = Arc::new(LoadedGraph::new(
                    Arc::clone(&db),
                    m.now_ms(),
                    bytes,
                    true,
                    None,
                ));
                if m.graph_store.is_some()
                    && m.sync_on_write
                    && let Err(err) = m.push_entry_exact(name, &entry)
                {
                    drop(entry);
                    drop(db);
                    let _ = fs::remove_file(&db_file);
                    let _ = fs::remove_file(journal_path_for(&db_file));
                    return Err(err);
                }
                {
                    let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
                    m.add_cached_bytes(entry.file_bytes());
                    guard.insert(name.to_string(), entry);
                }
                drop(_g);
                m.evict_lru(name);
                Ok(db)
            }
            Err(err) => {
                let _ = fs::remove_file(&db_file);
                let _ = fs::remove_file(journal_path_for(&db_file));
                Err(err)
            }
        }
    }

    /// Restores an in-memory graph snapshot (raw TucoDB database file or legacy `.tar`) into a
    /// brand-new named graph.
    pub fn restore_snapshot(
        &self,
        name: &str,
        snapshot_bytes: &[u8],
    ) -> Result<Arc<Database>, ApiError> {
        let mut cursor = Cursor::new(snapshot_bytes);
        self.restore_snapshot_from_reader(name, &mut cursor, 0)
    }

    /// Closes, unlocks, and deletes a graph in `--data-dir` mode (and in remote [`GraphStore`]
    /// if configured).
    pub fn delete(&self, name: &str) -> Result<(), ApiError> {
        let m = self.require_multi_writable()?;
        validate_db_name(name)?;

        let graph_lock = m.lock_graph(name);
        let _g = graph_lock.lock().unwrap_or_else(|e| e.into_inner());

        let removed = {
            let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
            if let Some(entry_ref) = guard.get(name)
                && (entry_ref.is_busy() || Arc::strong_count(entry_ref) > 1)
            {
                return Err(ApiError::conflict(
                    "DATABASE_BUSY",
                    format!(
                        "Database '{name}' has active operations; retry deletion once they finish"
                    ),
                ));
            }
            let removed = guard.remove(name);
            if let Some(ref e) = removed {
                m.sub_cached_bytes(e.file_bytes());
            }
            removed
        };
        let existing_file = removed
            .as_ref()
            .map(|e| e.db.path().to_path_buf())
            .or_else(|| find_existing_db_file(&m.data_dir, name));
        let exists_remote = match m.graph_store.as_deref() {
            Some(s) => s.exists(name)?,
            None => false,
        };

        if existing_file.is_none() && !exists_remote {
            let maybe_dir = path_for_segments(&m.data_dir, name);
            if maybe_dir.is_dir() {
                return Err(ApiError::bad_request(
                    "IS_NAMESPACE",
                    format!(
                        "'{name}' is a namespace, not a graph; use DELETE /v1/namespaces/{name}"
                    ),
                ));
            }
            return Err(ApiError::not_found(
                "DATABASE_NOT_FOUND",
                format!("Database '{name}' does not exist"),
            ));
        }

        drop(removed);

        if let Some(db_file) = existing_file {
            if db_file.exists() {
                fs::remove_file(&db_file).map_err(|e| {
                    ApiError::internal(format!(
                        "Failed to delete database file '{}': {e}",
                        db_file.display()
                    ))
                })?;
            }
            let journal = journal_path_for(&db_file);
            if journal.exists() {
                let _ = fs::remove_file(&journal);
            }
        }

        if let Some(store) = m.graph_store.as_deref() {
            if exists_remote {
                store.delete_graph(name)?;
            }
            let _ = store.release_lease(name);
        }

        Ok(())
    }

    /// Flushes and releases all cached [`Database`] handles so OS file locks are cleanly released.
    pub fn shutdown_all(&self) {
        self.shutdown_all_with_flush(true);
    }

    /// Releases all cached [`Database`] handles, optionally flushing dirty pages and pushing
    /// dirty graphs to the configured [`GraphStore`] first. Pass `flush = false` when an external
    /// owner shares the handle and controls durability (flushing acquires the exclusive write gate
    /// and would block on an owner-held write transaction).
    pub fn shutdown_all_with_flush(&self, flush: bool) {
        match &self.mode {
            ManagerMode::Single { db, .. } => {
                let handle = db.write().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(handle) = handle {
                    if flush {
                        let _ = handle.flush();
                    }
                    drop(handle);
                }
            }
            ManagerMode::Multi(m) => {
                let entries: Vec<(String, Arc<LoadedGraph>)> = {
                    let mut guard = m.loaded.write().unwrap_or_else(|e| e.into_inner());
                    let drained: Vec<_> = guard.drain().collect();
                    m.cached_bytes.store(0, Ordering::Relaxed);
                    drained
                };
                for (name, entry) in entries {
                    let db_path = entry.db.path().to_path_buf();
                    let mut synced = m.db_config.read_only;
                    if flush && !m.db_config.read_only {
                        if entry.db.has_dirty_pages() {
                            let _ = entry.db.flush();
                        }
                        if m.graph_store.is_some() {
                            if entry.dirty.load(Ordering::Acquire) {
                                synced = m.push_entry_exact(&name, &entry).is_ok();
                            } else {
                                synced = true;
                            }
                        }
                    }
                    drop(entry);
                    if let Some(store) = m.graph_store.as_deref() {
                        if synced {
                            let _ = fs::remove_file(&db_path);
                            let _ = fs::remove_file(journal_path_for(&db_path));
                        }
                        let _ = store.release_lease(&name);
                    }
                }
            }
        }
    }

    /// Returns the backing database file path for `db` (used by snapshot export).
    pub fn db_file_for(&self, db: &Database) -> PathBuf {
        db.path().to_path_buf()
    }

    fn require_multi_writable(&self) -> Result<&MultiState, ApiError> {
        if self.is_read_only() {
            return Err(ApiError::forbidden(
                "READ_ONLY",
                "Server is running in read-only mode",
            ));
        }
        match &self.mode {
            ManagerMode::Multi(m) => Ok(m),
            ManagerMode::Single { .. } => Err(ApiError::bad_request(
                "SINGLE_DB_MODE",
                "Database lifecycle operations require multi-database (--data-dir) mode",
            )),
        }
    }
}
