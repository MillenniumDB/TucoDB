use std::sync::Arc;

use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};

/// Unified page allocator backed by the catalog's intrusive free-list stack (`OFFSET_GC_PAGE`).
///
/// Shared across `StringManager`, `CatalogStats` continuation pages, `BPlusTree` splits,
/// and secondary indexes (TextTrie, BM25) so freed 4 KB pages are recycled within the single
/// `.db` file rather than leaked. The list itself is owned by the [`BufferManager`], which
/// serializes every operation on it under one lock, whichever `PageAllocator` instance or
/// `BufferManager::allocate_page` caller asks (S9).
pub struct PageAllocator {
    graph_id: u32,
    buffer_manager: Arc<BufferManager>,
}

impl std::fmt::Debug for PageAllocator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PageAllocator")
            .field("graph_id", &self.graph_id)
            .finish()
    }
}

impl PageAllocator {
    pub fn new(graph_id: u32, buffer_manager: Arc<BufferManager>) -> Self {
        Self {
            graph_id,
            buffer_manager,
        }
    }

    /// Allocates a zeroed 4 KB page, popping from the `OFFSET_GC_PAGE` free-list if non-empty
    /// or appending a new page at the end of the file.
    pub fn allocate_page(&self, catalog_root: &PageGuard) -> Result<PageGuard> {
        self.buffer_manager
            .pop_free_page(self.graph_id, catalog_root)
    }

    /// Pushes `page_number` onto the `OFFSET_GC_PAGE` free-list stack so it can be reused.
    /// Page 0 (the catalog root) can never be freed.
    pub fn free_page(&self, page_number: u32, catalog_root: &PageGuard) -> Result<()> {
        if page_number == 0 {
            return Err(DatabaseError::InvalidNodeFormat(
                PageId::new(self.graph_id, 0),
                "Cannot free catalog root page 0".into(),
            ));
        }
        self.buffer_manager
            .push_free_page(self.graph_id, page_number, catalog_root)
    }

    /// Counts the number of pages currently linked in the `OFFSET_GC_PAGE` free list.
    pub fn free_page_count(&self, catalog_root: &PageGuard) -> Result<u32> {
        self.buffer_manager
            .free_page_count(self.graph_id, catalog_root)
    }
}

#[cfg(test)]
mod tests {
    use crate::db::{Database, DatabaseConfig};
    use std::collections::HashSet;
    use std::sync::Arc;

    /// S9: the free list is popped from two paths, `BufferManager::allocate_page` (B+Tree
    /// splits, index headers) and `PageAllocator` (strings, stats, separately constructed
    /// instances included). Run concurrently, no page may be handed out twice.
    #[test]
    fn concurrent_pops_never_share_a_page() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::create_with_config(dir.path().join("g.db"), DatabaseConfig::default())
            .unwrap();
        let c = db.catalog();
        let bm = c.buffer_manager.clone();
        let gid = c.graph_id;
        for round in 0..20 {
            let per_thread = 200;
            let pages: Vec<u32> = (0..4 * per_thread)
                .map(|_| bm.append_page(gid).unwrap().page_id().page_number)
                .collect();
            for &p in &pages {
                c.page_allocator.free_page(p, &c.catalog_root).unwrap();
            }
            let other = Arc::new(super::PageAllocator::new(gid, bm.clone()));
            let got: Vec<u32> = std::thread::scope(|s| {
                let mut handles = Vec::new();
                for t in 0..4 {
                    let (bm, other) = (bm.clone(), other.clone());
                    let root = &c.catalog_root;
                    let shared = &c.page_allocator;
                    handles.push(s.spawn(move || {
                        (0..per_thread)
                            .map(|_| match t {
                                0 | 1 => bm.allocate_page(gid).unwrap(),
                                2 => shared.allocate_page(root).unwrap(),
                                _ => other.allocate_page(root).unwrap(),
                            })
                            .map(|g| g.page_id().page_number)
                            .collect::<Vec<_>>()
                    }));
                }
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap())
                    .collect()
            });
            let unique: HashSet<u32> = got.iter().copied().collect();
            assert_eq!(
                unique.len(),
                got.len(),
                "round {round}: a page was handed out twice"
            );
            assert_eq!(
                c.page_allocator.free_page_count(&c.catalog_root).unwrap(),
                0,
                "round {round}"
            );
        }
    }
}
