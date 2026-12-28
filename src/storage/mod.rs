pub mod bplus_tree;
pub mod buffer_manager;
pub mod extent;
pub mod file;
pub mod journal;
pub mod lock;
pub mod page;
pub mod sparse_search;
pub mod tensor_store;
pub mod text_search;
pub mod vfs;

pub use buffer_manager::BufferManager;
pub use file::{
    FileLockError, has_tucodb_magic_bytes, has_tucodb_magic_in, resolve_db_path, resolve_db_path_in,
};
#[cfg(feature = "os-fs")]
pub use file::{has_tucodb_magic, resolve_existing_db_file};
pub use page::{PAGE_SIZE, PageGuard, PageId};
pub use sparse_search::{
    Bm25BuildSummary, Bm25Config, Bm25Index, Bm25IndexHook, Bm25SearchHit, DEFAULT_BM25_B,
    DEFAULT_BM25_K1, EntityFilter, PostingCursor, PostingPayload, StopwordList,
};
pub use tensor_store::{TensorStore, TensorStoreManager};
pub use text_search::{
    NormalizeType, PagedTrie, SearchType, TextIndex, TextIndexBuildSummary, TextIndexConfig,
    TextIndexHook, TextSearchHit, TokenizeType,
};
pub use vfs::{DbFile, FileBackend, MemFile, MemFs, OpenMode, Vfs, VfsBackend};
