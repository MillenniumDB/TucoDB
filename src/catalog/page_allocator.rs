use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use crate::catalog::header::{OFFSET_GC_PAGE, read_u32, write_u32};
use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};

/// Unified page allocator backed by the catalog's intrusive free-list stack (`OFFSET_GC_PAGE`).
///
/// Shared across `StringManager`, `CatalogStats` continuation pages, `BPlusTree` splits,
/// and future secondary indexes (TextTrie, BM25, Vector ANN) so freed 4 KB pages are
/// recycled within the single `.db` file rather than leaked.
pub struct PageAllocator {
    graph_id: u32,
    buffer_manager: Arc<BufferManager>,
    lock: Mutex<()>,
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
            lock: Mutex::new(()),
        }
    }

    /// Allocates a zeroed 4 KB page, popping from the `OFFSET_GC_PAGE` free-list if non-empty
    /// or appending a new page at the end of the file.
    pub fn allocate_page(&self, catalog_root: &PageGuard) -> Result<PageGuard> {
        let _guard = self.lock.lock().unwrap();
        let free_head = {
            let data = catalog_root.read();
            read_u32(&*data, OFFSET_GC_PAGE)
        };

        if free_head != 0 {
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, free_head))?;
            let next_free = {
                let data = page.read();
                read_u32(&*data, 0)
            };

            {
                let mut root_data = catalog_root.write();
                write_u32(&mut *root_data, OFFSET_GC_PAGE, next_free);
            }

            {
                let mut data = page.write();
                data.fill(0);
            }

            Ok(page)
        } else {
            self.buffer_manager.append_page(self.graph_id)
        }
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

        let _guard = self.lock.lock().unwrap();
        let current_head = {
            let root_data = catalog_root.read();
            read_u32(&*root_data, OFFSET_GC_PAGE)
        };

        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, page_number))?;
        {
            let mut data = page.write();
            data.fill(0);
            write_u32(&mut *data, 0, current_head);
        }

        {
            let mut root_data = catalog_root.write();
            write_u32(&mut *root_data, OFFSET_GC_PAGE, page_number);
        }

        Ok(())
    }

    /// Counts the number of pages currently linked in the `OFFSET_GC_PAGE` free list.
    pub fn free_page_count(&self, catalog_root: &PageGuard) -> Result<u32> {
        let _guard = self.lock.lock().unwrap();
        let mut head = {
            let data = catalog_root.read();
            read_u32(&*data, OFFSET_GC_PAGE)
        };
        let mut seen = HashSet::new();
        let mut count = 0u32;

        while head != 0 {
            if !seen.insert(head) {
                return Err(DatabaseError::InvalidNodeFormat(
                    PageId::new(self.graph_id, head),
                    "Cycle detected in catalog free-page list".into(),
                ));
            }
            count += 1;
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, head))?;
            let data = page.read();
            head = read_u32(&*data, 0);
        }

        Ok(count)
    }
}
