use std::sync::{Arc, RwLockReadGuard, RwLockWriteGuard};

use crate::storage::buffer_manager::BufferManager;

pub const PAGE_SIZE: usize = 4096;
pub const UNASSIGNED_GRAPH_ID: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageId {
    pub graph_id: u32,
    pub page_number: u32,
}

impl PageId {
    pub const fn new(graph_id: u32, page_number: u32) -> Self {
        Self {
            graph_id,
            page_number,
        }
    }

    pub const fn unassigned() -> Self {
        Self {
            graph_id: UNASSIGNED_GRAPH_ID,
            page_number: 0,
        }
    }

    pub const fn is_unassigned(&self) -> bool {
        self.graph_id == UNASSIGNED_GRAPH_ID
    }
}

/// An RAII guard representing a pinned page in the buffer pool.
/// When dropped, it automatically decrements the pin count of the corresponding frame.
pub struct PageGuard {
    buffer_manager: Arc<BufferManager>,
    frame_idx: usize,
    page_id: PageId,
}

impl PageGuard {
    pub(crate) fn new(
        buffer_manager: Arc<BufferManager>,
        frame_idx: usize,
        page_id: PageId,
    ) -> Self {
        Self {
            buffer_manager,
            frame_idx,
            page_id,
        }
    }

    pub fn page_id(&self) -> PageId {
        self.page_id
    }

    pub fn page_number(&self) -> u32 {
        self.page_id.page_number
    }

    pub fn graph_id(&self) -> u32 {
        self.page_id.graph_id
    }

    /// Acquires shared read access to the 4096-byte page contents.
    #[inline]
    pub fn read(&self) -> RwLockReadGuard<'_, [u8; PAGE_SIZE]> {
        self.buffer_manager.get_frame_read(self.frame_idx)
    }

    /// Acquires exclusive write access to the 4096-byte page contents,
    /// captures a rollback journal before-image if a write transaction is active,
    /// and automatically marks the frame as dirty.
    pub fn write(&self) -> RwLockWriteGuard<'_, [u8; PAGE_SIZE]> {
        let guard = self.buffer_manager.get_frame_write(self.frame_idx);
        self.buffer_manager.before_page_write(self.page_id, &guard);
        self.make_dirty();
        guard
    }

    /// Explicitly marks the page as dirty so it will be flushed to disk on eviction or shutdown.
    pub fn make_dirty(&self) {
        self.buffer_manager.mark_dirty(self.frame_idx);
    }
}

impl Clone for PageGuard {
    #[inline]
    fn clone(&self) -> Self {
        self.buffer_manager.pin_frame(self.frame_idx);
        Self {
            buffer_manager: self.buffer_manager.clone(),
            frame_idx: self.frame_idx,
            page_id: self.page_id,
        }
    }
}

impl Drop for PageGuard {
    fn drop(&mut self) {
        self.buffer_manager.unpin(self.frame_idx);
    }
}
