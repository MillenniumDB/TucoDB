use std::path::PathBuf;
use thiserror::Error;

use crate::catalog::header::FormatVersion;
use crate::storage::page::PageId;

#[derive(Error, Debug)]
#[non_exhaustive]
pub enum DatabaseError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Database file {0} is corrupted: {1}")]
    CorruptedDatabase(PathBuf, String),

    #[error(
        "Incompatible database format version {found} in {}: engine supports format {supported} (requires major {} and minor <= {})",
        path.display(),
        supported.major,
        supported.minor
    )]
    IncompatibleFormatVersion {
        path: PathBuf,
        found: FormatVersion,
        supported: FormatVersion,
    },

    #[error(
        "This database stores tensors in the format of an older version, which is no longer supported; import its data again"
    )]
    OldTensorFormat,

    #[error("All buffer frames are currently pinned, no frame available for eviction")]
    BufferPoolFull,

    /// A rollback failed part-way, so the in-memory state of the database can no longer be
    /// trusted. The rollback journal is still on disk; reopening the database recovers from
    /// it. Every operation on this handle fails until then.
    #[error("A rollback failed ({0}); reopen the database to recover")]
    NeedsRecovery(String),

    #[error("Invalid graph ID: {0}")]
    InvalidGraphId(u32),

    #[error("Page ID {0:?} is out of bounds (file has {1} pages)")]
    PageOutOfBounds(PageId, u32),

    #[error("Record already exists in B+tree")]
    DuplicateRecord,

    #[error("B+tree integrity error: {0}")]
    TreeIntegrity(String),

    #[error("Invalid node format at page {0:?}: {1}")]
    InvalidNodeFormat(PageId, String),

    #[error("Query parse error: {0}")]
    ParseError(String),

    #[error("Missing query parameter '${0}'")]
    MissingParameter(String),

    #[error("Invalid query parameter '${0}': {1}")]
    InvalidParameter(String, String),

    #[error("Secondary index '{0}' already exists")]
    DuplicateIndex(String),

    #[error("Query execution error: {0}")]
    QueryExecution(String),

    #[error("Database file {0} is already locked by another writer")]
    DatabaseLocked(PathBuf),

    #[error(
        "Cannot import into {0}: it already contains a database ({1}). Delete it or import into a new folder"
    )]
    ImportTargetExists(PathBuf, String),

    #[error("Cannot delete node {0} because it still has incident edges (use DETACH DELETE)")]
    NodeHasEdges(u64),

    #[error("Node with name '{0}' already exists")]
    DuplicateNode(String),

    #[error("Entity not found: {0}")]
    EntityNotFound(String),

    #[error("Schema error: {0}")]
    SchemaError(String),

    #[error("Interrupted")]
    Interrupted,

    #[error(
        "Page {0} was being modified when a panic occurred; roll back the write transaction (its contents cannot be written to disk)"
    )]
    TornPage(u32),
}

pub type Result<T> = std::result::Result<T, DatabaseError>;
