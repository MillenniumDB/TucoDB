use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::Serialize;
use tucodb::{Database, DatabaseConfig, ImportConfig, ImportSummary};

use crate::error::ApiError;
use crate::snapshot::extract_snapshot_tar;

/// Default graph name used in single-database mode and for `/v1/...` shorthand routes.
pub const DEFAULT_DB_NAME: &str = "default";

/// Summary entry returned by `GET /v1/dbs`.
#[derive(Debug, Clone, Serialize)]
pub struct DatabaseEntry {
    pub name: String,
    pub loaded: bool,
    pub read_only: bool,
}

/// Validates a graph database name (`[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}`).
///
/// Rejects path separators, dots, leading underscores (reserved for `_server`), and empty names.
pub fn validate_db_name(name: &str) -> Result<(), ApiError> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            "Database name must be between 1 and 64 characters",
        ));
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            "Database name must start with an ASCII letter or digit",
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return Err(ApiError::bad_request(
            "INVALID_DB_NAME",
            "Database name may contain only ASCII letters, digits, '_' and '-'",
        ));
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

/// Manages either a single opened [`Database`] handle or a multi-graph `--data-dir` directory.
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
    pub fn multi(data_dir: PathBuf, db_config: DatabaseConfig) -> Result<Self, ApiError> {
        if !db_config.read_only {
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

    /// Lists all graphs known to this manager, sorted by name.
    pub fn list(&self) -> Result<Vec<DatabaseEntry>, ApiError> {
        match &self.mode {
            ManagerMode::Single { db, read_only } => {
                let loaded = db.read().unwrap_or_else(|e| e.into_inner()).is_some();
                Ok(vec![DatabaseEntry {
                    name: DEFAULT_DB_NAME.to_string(),
                    loaded,
                    read_only: *read_only,
                }])
            }
            ManagerMode::Multi {
                data_dir,
                db_config,
                loaded,
            } => {
                let loaded_guard = loaded.read().unwrap_or_else(|e| e.into_inner());
                let mut names: BTreeSet<String> = loaded_guard.keys().cloned().collect();

                if let Ok(entries) = fs::read_dir(data_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if !path.is_dir() {
                            continue;
                        }
                        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                            continue;
                        };
                        if validate_db_name(&name).is_ok() && path.join("graph.db").is_file() {
                            names.insert(name);
                        }
                    }
                }

                Ok(names
                    .into_iter()
                    .map(|name| {
                        let is_loaded = loaded_guard.contains_key(&name);
                        DatabaseEntry {
                            name,
                            loaded: is_loaded,
                            read_only: db_config.read_only,
                        }
                    })
                    .collect())
            }
        }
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

                let db_dir = data_dir.join(name);
                if !db_dir.join("graph.db").is_file() {
                    return Err(ApiError::not_found(
                        "DATABASE_NOT_FOUND",
                        format!("Database '{name}' does not exist"),
                    ));
                }

                let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
                if let Some(db) = guard.get(name) {
                    return Ok(Arc::clone(db));
                }

                let opened = Arc::new(Database::open_with_config(&db_dir, db_config.clone())?);
                guard.insert(name.to_string(), Arc::clone(&opened));
                Ok(opened)
            }
        }
    }

    /// Creates a new empty graph in `--data-dir` mode.
    pub fn create(&self, name: &str) -> Result<Arc<Database>, ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let db_dir = data_dir.join(name);
        if guard.contains_key(name) || db_dir.exists() {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database '{name}' already exists"),
            ));
        }

        let created = Arc::new(Database::create_with_config(&db_dir, db_config.clone())?);
        guard.insert(name.to_string(), Arc::clone(&created));
        Ok(created)
    }

    /// Bulk-imports a Quad Model (`.qm`) payload into a brand-new named graph.
    pub fn import_qm(&self, name: &str, qm_bytes: Vec<u8>) -> Result<ImportSummary, ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let db_dir = data_dir.join(name);
        if guard.contains_key(name) || db_dir.exists() {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database '{name}' already exists"),
            ));
        }

        let mut cursor = Cursor::new(qm_bytes);
        let import_res = Database::import_from_reader(
            &mut cursor,
            &db_dir,
            ImportConfig::default(),
            db_config.clone(),
        );

        match import_res {
            Ok((db, summary)) => {
                guard.insert(name.to_string(), Arc::new(db));
                Ok(summary)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&db_dir);
                Err(ApiError::from(err))
            }
        }
    }

    /// Restores a `.tar` graph snapshot into a brand-new named graph.
    pub fn restore_snapshot(
        &self,
        name: &str,
        tar_bytes: &[u8],
    ) -> Result<Arc<Database>, ApiError> {
        let (data_dir, db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let db_dir = data_dir.join(name);
        if guard.contains_key(name) || db_dir.exists() {
            return Err(ApiError::conflict(
                "ALREADY_EXISTS",
                format!("Database '{name}' already exists"),
            ));
        }

        if let Err(err) = extract_snapshot_tar(tar_bytes, &db_dir) {
            let _ = fs::remove_dir_all(&db_dir);
            return Err(err);
        }

        match Database::open_with_config(&db_dir, db_config.clone()) {
            Ok(db) => {
                let db = Arc::new(db);
                guard.insert(name.to_string(), Arc::clone(&db));
                Ok(db)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&db_dir);
                Err(ApiError::from(err))
            }
        }
    }

    /// Closes, unlocks, and deletes a graph in `--data-dir` mode.
    pub fn delete(&self, name: &str) -> Result<(), ApiError> {
        let (data_dir, _db_config, loaded) = self.require_multi_writable()?;
        validate_db_name(name)?;

        let mut guard = loaded.write().unwrap_or_else(|e| e.into_inner());
        let db_dir = data_dir.join(name);
        let removed = guard.remove(name);

        if removed.is_none() && !db_dir.exists() {
            return Err(ApiError::not_found(
                "DATABASE_NOT_FOUND",
                format!("Database '{name}' does not exist"),
            ));
        }

        if let Some(db_arc) = removed {
            // Ensure no in-flight query still holds an Arc<Database> before deleting files.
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

        if db_dir.exists() {
            fs::remove_dir_all(&db_dir).map_err(|e| {
                ApiError::internal(format!(
                    "Failed to delete database directory '{}': {e}",
                    db_dir.display()
                ))
            })?;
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

    /// Returns the graph directory path for `name` (used by snapshot export).
    pub fn graph_dir_for(&self, db: &Database) -> PathBuf {
        let path = db.path();
        if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf()
        }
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
