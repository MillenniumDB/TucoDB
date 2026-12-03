use std::cmp::min;
use std::sync::{Arc, Mutex};

use crate::catalog::header::{
    OFFSET_FIRST_STR_PAGE, OFFSET_GC_PAGE, OFFSET_LAST_STR_PAGE, read_u32, write_u32,
};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// Fast 64-bit hash for string deduplication in Ext2ID.
pub fn hash64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3u64);
    }
    hash
}

/// Encodes an integer size using variable-length LEB128 encoding.
pub fn write_size(mut val: usize, out: &mut Vec<u8>) {
    while val >= 0x80 {
        out.push((val as u8 & 0x7F) | 0x80);
        val >>= 7;
    }
    out.push(val as u8);
}

/// Decodes an integer size from bytes, returning (size, bytes_read).
pub fn read_size(bytes: &[u8]) -> (usize, usize) {
    let mut res = 0usize;
    let mut shift = 0;
    let mut count = 0;
    for &b in bytes {
        count += 1;
        res |= ((b & 0x7F) as usize) << shift;
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
        if count >= 10 {
            break;
        }
    }
    (res, count)
}

struct WriteCursor {
    current_page: u32,
    current_offset: usize,
}

/// Manages arbitrary-length string / byte blobs across chained 4096-byte pages.
pub struct StringManager {
    graph_id: u32,
    buffer_manager: Arc<BufferManager>,
    write_cursor: Mutex<WriteCursor>,
}

impl StringManager {
    pub fn new(
        graph_id: u32,
        buffer_manager: Arc<BufferManager>,
        last_str_page: u32,
    ) -> Result<Self> {
        let current_offset = if last_str_page != 0 {
            // Scan last page to find the current active write cursor
            let page = buffer_manager.get_page(PageId::new(graph_id, last_str_page))?;
            let data = page.read();
            let mut offset = 4usize; // Bytes 0..4 reserved for next_page pointer
            while offset < PAGE_SIZE {
                let (len, bytes_for_len) = read_size(&data[offset..]);
                if len == 0 && bytes_for_len == 1 && data[offset] == 0 {
                    // Empty / unwritten space reached
                    break;
                }
                offset += bytes_for_len + len;
            }
            offset.min(PAGE_SIZE)
        } else {
            4
        };

        Ok(Self {
            graph_id,
            buffer_manager,
            write_cursor: Mutex::new(WriteCursor {
                current_page: last_str_page,
                current_offset,
            }),
        })
    }

    /// Allocates a page, checking the free list (OFFSET_GC_PAGE) before appending to the file.
    pub fn allocate_page(&self, catalog_root: &PageGuard) -> Result<PageGuard> {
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

            // Update free list head in catalog root
            {
                let mut root_data = catalog_root.write();
                write_u32(&mut *root_data, OFFSET_GC_PAGE, next_free);
            }

            // Zero out recycled page
            {
                let mut data = page.write();
                data.fill(0);
            }

            Ok(page)
        } else {
            self.buffer_manager.append_page(self.graph_id)
        }
    }

    /// Recycles a deleted page by pushing it to the free-list stack (OFFSET_GC_PAGE).
    pub fn free_page(&self, page_number: u32, catalog_root: &PageGuard) -> Result<()> {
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

    /// Retrieves an external byte blob starting at `offset_id`, following continuation pages if needed.
    pub fn get_bytes(&self, offset_id: u64) -> Result<Vec<u8>> {
        let page_number = (offset_id / (PAGE_SIZE as u64)) as u32;
        let page_offset = (offset_id % (PAGE_SIZE as u64)) as usize;

        let mut current_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, page_number))?;

        let (len, bytes_for_len) = {
            let data = current_page.read();
            read_size(&data[page_offset..])
        };

        let mut result = Vec::with_capacity(len);
        let bytes_to_copy;
        let mut next_page_num;

        {
            let data = current_page.read();
            let start = page_offset + bytes_for_len;
            let left_in_page = PAGE_SIZE.saturating_sub(start);
            bytes_to_copy = min(len, left_in_page);
            result.extend_from_slice(&data[start..start + bytes_to_copy]);
            next_page_num = read_u32(&*data, 0);
        }

        let mut remaining = len - bytes_to_copy;

        // Traverse continuation pages
        while remaining > 0 {
            if next_page_num == 0 {
                return Err(DatabaseError::InvalidNodeFormat(
                    current_page.page_id(),
                    "Unexpected end of chained string pages (next_page is 0)".into(),
                ));
            }

            current_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, next_page_num))?;

            let data = current_page.read();
            // In continuation pages, payload starts immediately at offset 4
            let left_in_page = PAGE_SIZE - 4;
            let copy_now = min(remaining, left_in_page);
            result.extend_from_slice(&data[4..4 + copy_now]);

            remaining -= copy_now;
            next_page_num = read_u32(&*data, 0);
        }

        Ok(result)
    }

    /// Retrieves an external string starting at `offset_id`, following continuation pages if needed.
    pub fn get_string(&self, offset_id: u64) -> Result<String> {
        let result = self.get_bytes(offset_id)?;
        String::from_utf8(result).map_err(|e| {
            let page_number = (offset_id / (PAGE_SIZE as u64)) as u32;
            DatabaseError::InvalidNodeFormat(
                PageId::new(self.graph_id, page_number),
                format!("Invalid UTF-8 in external string: {}", e),
            )
        })
    }

    /// Checks if a byte blob already exists in the collection via Ext2ID index.
    pub fn find_bytes_offset(
        &self,
        bytes: &[u8],
        ext2id_bpt: &BPlusTree<16>,
    ) -> Result<Option<u64>> {
        let len16 = min(bytes.len(), u16::MAX as usize) as u16;
        let h = hash64(bytes);

        // Probe Ext2ID for existing deduplication
        let mut min_rec = [0u8; 16];
        min_rec[0..2].copy_from_slice(&len16.to_be_bytes());
        min_rec[2..10].copy_from_slice(&h.to_be_bytes());
        // Remaining 6 bytes zero for lower bound

        let mut max_rec = [0xFFu8; 16];
        max_rec[0..2].copy_from_slice(&len16.to_be_bytes());
        max_rec[2..10].copy_from_slice(&h.to_be_bytes());

        let min_record = Record::new(min_rec);
        let max_record = Record::new(max_rec);

        let iter = ext2id_bpt.get_range(&min_record, &max_record)?;
        for record_res in iter {
            let rec = record_res?;
            // Read 6-byte big-endian file_offset from bytes 10..16
            let existing_offset = ((rec[10] as u64) << 40)
                | ((rec[11] as u64) << 32)
                | ((rec[12] as u64) << 24)
                | ((rec[13] as u64) << 16)
                | ((rec[14] as u64) << 8)
                | (rec[15] as u64);

            if self
                .get_bytes(existing_offset)
                .is_ok_and(|existing_bytes| existing_bytes.as_slice() == bytes)
            {
                return Ok(Some(existing_offset));
            }
        }
        Ok(None)
    }

    /// Checks if a string already exists in the collection via Ext2ID index.
    pub fn find_string_offset(&self, s: &str, ext2id_bpt: &BPlusTree<16>) -> Result<Option<u64>> {
        self.find_bytes_offset(s.as_bytes(), ext2id_bpt)
    }

    /// Appends a new byte blob to the collection, using Ext2ID to deduplicate identical blobs.
    pub fn put_bytes(
        &self,
        bytes: &[u8],
        ext2id_bpt: &BPlusTree<16>,
        catalog_root: &PageGuard,
    ) -> Result<u64> {
        let len16 = min(bytes.len(), u16::MAX as usize) as u16;
        let h = hash64(bytes);

        // 1. Probe Ext2ID for existing deduplication
        if let Some(existing_offset) = self.find_bytes_offset(bytes, ext2id_bpt)? {
            return Ok(existing_offset);
        }

        // 2. Blob not found, append to collection
        let mut cursor = self.write_cursor.lock().unwrap();
        let mut len_prefix = Vec::with_capacity(4);
        write_size(bytes.len(), &mut len_prefix);

        // Ensure we have an active string page
        if cursor.current_page == 0 || cursor.current_offset + len_prefix.len() >= PAGE_SIZE {
            let new_page = self.allocate_page(catalog_root)?;
            let new_page_num = new_page.page_number();

            if cursor.current_page == 0 {
                let mut root_data = catalog_root.write();
                write_u32(&mut *root_data, OFFSET_FIRST_STR_PAGE, new_page_num);
                write_u32(&mut *root_data, OFFSET_LAST_STR_PAGE, new_page_num);
            } else {
                // Link previous last page to this new page
                let old_page = self
                    .buffer_manager
                    .get_page(PageId::new(self.graph_id, cursor.current_page))?;
                {
                    let mut old_data = old_page.write();
                    write_u32(&mut *old_data, 0, new_page_num);
                }
                let mut root_data = catalog_root.write();
                write_u32(&mut *root_data, OFFSET_LAST_STR_PAGE, new_page_num);
            }

            cursor.current_page = new_page_num;
            cursor.current_offset = 4;
        }

        let blob_file_offset =
            (cursor.current_page as u64) * (PAGE_SIZE as u64) + (cursor.current_offset as u64);

        // Write length prefix
        {
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, cursor.current_page))?;
            let mut data = page.write();
            data[cursor.current_offset..cursor.current_offset + len_prefix.len()]
                .copy_from_slice(&len_prefix);
        }
        cursor.current_offset += len_prefix.len();

        // Write payload, creating continuation pages as needed
        let mut written = 0;
        while written < bytes.len() {
            let left_in_page = PAGE_SIZE - cursor.current_offset;
            if left_in_page == 0 {
                let next_page = self.allocate_page(catalog_root)?;
                let next_page_num = next_page.page_number();

                let curr_page = self
                    .buffer_manager
                    .get_page(PageId::new(self.graph_id, cursor.current_page))?;
                {
                    let mut curr_data = curr_page.write();
                    write_u32(&mut *curr_data, 0, next_page_num);
                }

                {
                    let mut root_data = catalog_root.write();
                    write_u32(&mut *root_data, OFFSET_LAST_STR_PAGE, next_page_num);
                }

                cursor.current_page = next_page_num;
                cursor.current_offset = 4;
            }

            let can_write = min(bytes.len() - written, PAGE_SIZE - cursor.current_offset);
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, cursor.current_page))?;
            {
                let mut data = page.write();
                data[cursor.current_offset..cursor.current_offset + can_write]
                    .copy_from_slice(&bytes[written..written + can_write]);
            }
            cursor.current_offset += can_write;
            written += can_write;
        }

        // 3. Register blob in Ext2ID index
        let mut index_entry = [0u8; 16];
        index_entry[0..2].copy_from_slice(&len16.to_be_bytes());
        index_entry[2..10].copy_from_slice(&h.to_be_bytes());
        index_entry[10] = ((blob_file_offset >> 40) & 0xFF) as u8;
        index_entry[11] = ((blob_file_offset >> 32) & 0xFF) as u8;
        index_entry[12] = ((blob_file_offset >> 24) & 0xFF) as u8;
        index_entry[13] = ((blob_file_offset >> 16) & 0xFF) as u8;
        index_entry[14] = ((blob_file_offset >> 8) & 0xFF) as u8;
        index_entry[15] = (blob_file_offset & 0xFF) as u8;

        ext2id_bpt.insert(&Record::new(index_entry))?;

        Ok(blob_file_offset)
    }

    /// Appends a new string to the collection, using Ext2ID to deduplicate identical strings.
    pub fn put_string(
        &self,
        s: &str,
        ext2id_bpt: &BPlusTree<16>,
        catalog_root: &PageGuard,
    ) -> Result<u64> {
        self.put_bytes(s.as_bytes(), ext2id_bpt, catalog_root)
    }
}
