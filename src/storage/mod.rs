pub mod bplus_tree;
pub mod buffer_manager;
pub mod file;
pub mod journal;
pub mod lock;
pub mod page;
pub mod sparse_search;
pub mod tensor_store;
pub mod text_search;
pub mod vfs;

pub use buffer_manager::BufferManager;
#[cfg(feature = "os-fs")]
pub use file::resolve_existing_graph_folder;
pub use file::{FileLockError, MAIN_DB_FILENAME, resolve_graph_paths, resolve_graph_paths_in};
pub use page::{PAGE_SIZE, PageGuard, PageId};
pub use sparse_search::{
    Bm25BuildSummary, Bm25Config, Bm25Index, Bm25IndexHook, Bm25SearchHit, DEFAULT_BM25_B,
    DEFAULT_BM25_K1, EntityFilter, PostingCursor, PostingPayload, StopwordList,
};
pub use tensor_store::{
    META_RECORD_SIZE, TensorFileStore, TensorStoreManager, tensor_meta_path, tensor_vec_path,
};
pub use text_search::{
    NormalizeType, PagedTrie, SearchType, TextIndex, TextIndexBuildSummary, TextIndexConfig,
    TextIndexHook, TextSearchHit, TokenizeType,
};
pub use vfs::{DbFile, FileBackend, MemFile, MemFs, OpenMode, Vfs, VfsBackend};
