use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::storage::has_tucodb_magic;
use crate::storage::journal::journal_path_for;
use crate::{Database, DatabaseConfig, ImportConfig, ImportSummary};
use serde::Serialize;

use super::error::ApiError;
use super::snapshot::restore_snapshot_from_reader;

/// Default graph name used in single-database mode and for `/v1/...` shorthand routes.
pub const DEFAULT_DB_NAME: &str = "default";

/// Maximum number of `/`-separated segments in a graph path (e.g. `org/team/prod/users`).
pub const MAX_PATH_DEPTH: usize = 8;
/// Maximum total byte length of a graph or namespace path.
pub const MAX_PATH_LEN: usize = 256;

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
    loaded: &HashMap<String, Arc<Database>>,
    logical: &str,
) -> Result<(), ApiError> {
    let mut prefix = String::new();
    let segs: Vec<&str> = logical.split('/').collect();
    for seg in &segs[..segs.len().saturating_sub(1)] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(seg);
        if loaded.contains_key(&prefix) || find_existing_db_file(data_dir, &prefix).is_some() {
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

type LoadedDbMap = RwLock<HashMap<String, Arc<Database>>>;

enum ManagerMode {
    Single {
        db: RwLock<Option<Arc<Database>>>,
        read_only: bool,
    },
    Multi {
        data_dir: PathBuf,
        db_config: DatabaseConfig,
        loaded: LoadedDbMap,
    },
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

    /// Creates a multi-graph manager backed by `data_dir`.
    ///
    /// When writable, automatically ensures the default (root) namespace contains an empty
    /// `default` graph so `/v1/query` and the web UI work immediately on a fresh data directory.
    pub fn multi(data_dir: PathBuf, db_config: DatabaseConfig) -> Result<Self, ApiError> {
        if !db_config.read_only {
            fs::create_dir_all(&data_dir).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to create data directory '{}': {e}",
                    data_dir.display()
                ))
            })?;
            ensure_default_graph(&data_dir, &db_config, "", None)?;
        } else if !data_dir.is_dir() {
            return Err(ApiError::not_found(
                "NOT_FOUND",
                format!("Data directory '{}' does not exist", data_dir.display()),
            ));
        }

        Ok(Self {
            mode: ManagerMode::Multi {
                data_dir,
                db_config,
                loaded: RwLock::new(HashMap::new()),
            },
        })
    }

    pub fn is_multi(&self) -> bool {
        matches!(self.mode, ManagerMode::Multi { .. })
    }

    pub fn is_read_only(&self) -> bool {
        match &self.mode {
            ManagerMode::Single { read_only, .. } => *read_only,
            ManagerMode::Multi { db_config, .. } => db_config.read_only,
        }
    }

    pub fn mode_name(&self) -> &'static str {
        if self.is_multi() { "multi" } else { "single" }
    }

    /// Returns the `_server/tmp` scratch directory in multi-graph mode (or system temp dir).
    pub fn scratch_dir(&self) -> PathBuf {
        match &self.mode {
            ManagerMode::Multi { data_dir, .. } => data_dir.join("_server").join("tmp"),
            ManagerMode::Single { .. } => std::env::temp_dir(),
        }
    }

    /// Lists all graphs known to this manager, sorted by full path.
    pub fn list(&self) -> Result<Vec<DatabaseEntry>, ApiError> {
        match &self.mode {
            ManagerMode::Single { db, read_only } => {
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
            ManagerMode::Multi {
                data_dir,
                db_config,
                loaded,
            } => {
                let loaded_guard = loaded.read().unwrap_or_else(|e| e.into_inner());
                let mut names: BTreeSet<String> = loaded_guard.keys().cloned().collect();
                let mut _namespaces = BTreeSet::new();
                walk_data_dir(data_dir, "", 0, &mut names, &mut _namespaces);

                Ok(names
                    .into_iter()
                    .map(|name| {
                        let is_loaded = loaded_guard.contains_key(&name);
                        let (ns, _) = split_namespace(&name);
                        DatabaseEntry {
                            namespace: ns.to_string(),
                            name,
                            loaded: is_loaded,
                            read_only: db_config.read_only,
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
            ManagerMode::Multi {
                data_dir, loaded, ..
            } => {
                let loaded_guard = loaded.read().unwrap_or_else(|e| e.into_inner());
                let mut graphs: BTreeSet<String> = loaded_guard.keys().cloned().collect();
                let mut namespaces = BTreeSet::new();
                walk_data_dir(data_dir, "", 0, &mut graphs, &mut namespaces);

                // Ensure every ancestor namespace of a loaded graph is included.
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
    /// initializes an empty `default` graph inside each newly created namespace.
    pub fn create_namespace(&self, ns: &str) -> Result<(), ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_namespace_name(ns)?;

        let guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        check_no_ancestor_is_graph(data_dir, &guard, ns)?;
        let ns_dir = path_for_segments(data_dir, ns);
        if guard.contains_key(ns) || find_existing_db_file(data_dir, ns).is_some() {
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
        ensure_namespace_chain_defaults(data_dir, db_config, ns, None)?;
        Ok(())
    }

    /// Deletes a namespace directory in `--data-dir` mode.
    ///
    /// When `force` is `false`, fails with `409 NAMESPACE_NOT_EMPTY` if the namespace contains any
    /// graphs or sub-namespaces. When `force` is `true`, closes and deletes all graphs inside the
    /// namespace (failing with `409 DATABASE_BUSY` without deleting anything if any graph has
    /// active operations). Returns the number of deleted graphs.
    pub fn delete_namespace(&self, ns: &str, force: bool) -> Result<usize, ApiError> {
        let (data_dir, _db_config, loaded) = self.require_multi_writable()?;
        validate_namespace_name(ns)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let ns_dir = path_for_segments(data_dir, ns);
        if guard.contains_key(ns) || find_existing_db_file(data_dir, ns).is_some() {
            return Err(ApiError::bad_request(
                "NOT_A_NAMESPACE",
                format!("'{ns}' is a graph, not a namespace; use DELETE /v1/dbs/{ns}"),
            ));
        }
        if !ns_dir.is_dir() {
            return Err(ApiError::not_found(
                "NAMESPACE_NOT_FOUND",
                format!("Namespace '{ns}' does not exist"),
            ));
        }

        let prefix = format!("{ns}/");
        let mut disk_graphs = BTreeSet::new();
        let mut child_ns = BTreeSet::new();
        let base_depth = ns.split('/').count();
        walk_data_dir(data_dir, ns, base_depth, &mut disk_graphs, &mut child_ns);
        for key in guard.keys() {
            if key.starts_with(&prefix) {
                disk_graphs.insert(key.clone());
            }
        }

        if !force && (!disk_graphs.is_empty() || !child_ns.is_empty()) {
            return Err(ApiError::conflict(
                "NAMESPACE_NOT_EMPTY",
                format!(
                    "Namespace '{ns}' is not empty ({} graph(s)); pass ?force=true to delete recursively",
                    disk_graphs.len()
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
            if let Some(db_arc) = guard.get(key)
                && Arc::strong_count(db_arc) > 1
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
        for key in loaded_keys {
            if let Some(db_arc) = guard.remove(&key) {
                drop(db_arc);
            }
        }

        fs::remove_dir_all(&ns_dir).map_err(|e| {
            ApiError::internal(format!(
                "Failed to delete namespace directory '{}': {e}",
                ns_dir.display()
            ))
        })?;

        Ok(disk_graphs.len())
    }

    /// Resolves and (in multi-graph mode) lazily opens the named [`Database`].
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
            ManagerMode::Multi {
                data_dir,
                db_config,
                loaded,
            } => {
                validate_db_name(name)?;
                {
                    let guard = loaded.read().unwrap_or_else(|e| e.into_inner());
                    if let Some(db) = guard.get(name) {
                        return Ok(Arc::clone(db));
                    }
                }

                let Some(db_file) = find_existing_db_file(data_dir, name) else {
                    return Err(ApiError::not_found(
                        "DATABASE_NOT_FOUND",
                        format!("Database '{name}' does not exist"),
                    ));
                };

                let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
                if let Some(db) = guard.get(name) {
                    return Ok(Arc::clone(db));
                }

                let opened = Arc::new(Database::open_with_config(&db_file, db_config.clone())?);
                guard.insert(name.to_string(), Arc::clone(&opened));
                Ok(opened)
            }
        }
    }

    /// Creates a new empty graph in `--data-dir` mode (auto-creating parent namespace dirs).
    pub fn create(&self, name: &str) -> Result<Arc<Database>, ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        check_no_ancestor_is_graph(data_dir, &guard, name)?;
        let ns_conflict_dir = path_for_segments(data_dir, name);
        let db_file = canonical_db_file(data_dir, name);
        if guard.contains_key(name)
            || find_existing_db_file(data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        ensure_namespace_chain_defaults(data_dir, db_config, ns, Some(name))?;

        let created = Arc::new(Database::create_with_config(&db_file, db_config.clone())?);
        guard.insert(name.to_string(), Arc::clone(&created));
        Ok(created)
    }

    /// Bulk-imports a Quad Model (`.qm`, `.qm.bz2`, `.qm.gz`, `.qm.zst`, or `.qm.xz`) stream
    /// into a brand-new named graph (auto-creating parent namespace dirs).
    pub fn import_qm_from_reader<R: BufRead>(
        &self,
        name: &str,
        reader: &mut R,
    ) -> Result<ImportSummary, ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        check_no_ancestor_is_graph(data_dir, &guard, name)?;
        let ns_conflict_dir = path_for_segments(data_dir, name);
        let db_file = canonical_db_file(data_dir, name);
        if guard.contains_key(name)
            || find_existing_db_file(data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        ensure_namespace_chain_defaults(data_dir, db_config, ns, Some(name))?;

        let spill_dir = data_dir.join("_server").join("tmp");
        let _ = fs::create_dir_all(&spill_dir);
        let import_cfg = ImportConfig {
            temp_dir: Some(spill_dir),
            ..Default::default()
        };

        let import_res =
            Database::import_from_reader(reader, &db_file, import_cfg, db_config.clone());

        match import_res {
            Ok((db, summary)) => {
                guard.insert(name.to_string(), Arc::new(db));
                Ok(summary)
            }
            Err(err) => {
                let _ = fs::remove_file(&db_file);
                let _ = fs::remove_file(journal_path_for(&db_file));
                Err(ApiError::from(err))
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
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        check_no_ancestor_is_graph(data_dir, &guard, name)?;
        let ns_conflict_dir = path_for_segments(data_dir, name);
        let db_file = canonical_db_file(data_dir, name);
        if guard.contains_key(name)
            || find_existing_db_file(data_dir, name).is_some()
            || db_file.exists()
            || ns_conflict_dir.is_dir()
        {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database or namespace '{name}' already exists"),
            ));
        }
        let (ns, _) = split_namespace(name);
        ensure_namespace_chain_defaults(data_dir, db_config, ns, Some(name))?;

        if let Err(err) = restore_snapshot_from_reader(reader, &db_file, max_bytes) {
            let _ = fs::remove_file(&db_file);
            return Err(err);
        }

        match Database::open_with_config(&db_file, db_config.clone()) {
            Ok(db) => {
                let db = Arc::new(db);
                guard.insert(name.to_string(), Arc::clone(&db));
                Ok(db)
            }
            Err(err) => {
                let _ = fs::remove_file(&db_file);
                let _ = fs::remove_file(journal_path_for(&db_file));
                Err(ApiError::from(err))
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

    /// Closes, unlocks, and deletes a graph in `--data-dir` mode.
    pub fn delete(&self, name: &str) -> Result<(), ApiError> {
        let (data_dir, _db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let removed = guard.remove(name);
        let existing_file = removed
            .as_ref()
            .map(|db| db.path().to_path_buf())
            .or_else(|| find_existing_db_file(data_dir, name));

        let Some(db_file) = existing_file else {
            let maybe_dir = path_for_segments(data_dir, name);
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
        };

        if let Some(db_arc) = removed {
            // Ensure no in-flight query still holds an Arc<Database> before deleting the file.
            match Arc::try_unwrap(db_arc) {
                Ok(db) => drop(db),
                Err(still_shared) => {
                    guard.insert(name.to_string(), still_shared);
                    return Err(ApiError::conflict(
                        "DATABASE_BUSY",
                        format!(
                            "Database '{name}' has active operations; retry deletion once they finish"
                        ),
                    ));
                }
            }
        }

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

        Ok(())
    }

    /// Flushes and releases all cached [`Database`] handles so OS file locks are cleanly released.
    pub fn shutdown_all(&self) {
        self.shutdown_all_with_flush(true);
    }

    /// Releases all cached [`Database`] handles, optionally flushing dirty pages first. Pass
    /// `flush = false` when an external owner shares the handle and controls durability (flushing
    /// acquires the exclusive write gate and would block on an owner-held write transaction).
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
            ManagerMode::Multi { loaded, .. } => {
                let handles: Vec<Arc<Database>> = {
                    let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
                    guard.drain().map(|(_, db)| db).collect()
                };
                for db in handles {
                    if flush {
                        let _ = db.flush();
                    }
                    drop(db);
                }
            }
        }
    }

    /// Returns the backing database file path for `db` (used by snapshot export).
    pub fn db_file_for(&self, db: &Database) -> PathBuf {
        db.path().to_path_buf()
    }

    fn require_multi_writable(
        &self,
    ) -> Result<(&PathBuf, &DatabaseConfig, &LoadedDbMap), ApiError> {
        if self.is_read_only() {
            return Err(ApiError::forbidden(
                "READ_ONLY",
                "Server is running in read-only mode",
            ));
        }
        match &self.mode {
            ManagerMode::Multi {
                data_dir,
                db_config,
                loaded,
            } => Ok((data_dir, db_config, loaded)),
            ManagerMode::Single { .. } => Err(ApiError::bad_request(
                "SINGLE_DB_MODE",
                "Database lifecycle operations require multi-database (--data-dir) mode",
            )),
        }
    }
}
