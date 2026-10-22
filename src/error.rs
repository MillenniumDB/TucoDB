use std::path::PathBuf;
use thiserror::Error;

use crate::storage::page::PageId;

#[derive(Error, Debug)]
pub enum DatabaseError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Database file {0} is corrupted: {1}")]
    CorruptedDatabase(PathBuf, String),

    #[error("All buffer frames are currently pinned, no frame available for eviction")]
    BufferPoolFull,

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

    #[error("Interrupted")]
    Interrupted,
}

pub type Result<T> = std::result::Result<T, DatabaseError>;
