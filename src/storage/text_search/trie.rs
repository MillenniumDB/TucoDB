use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::catalog::page_allocator::PageAllocator;
use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PAGE_SIZE, PageGuard, PageId};

/// Search mode for querying the text index trie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchType {
    /// Exact token match (optionally allowing up to `max_errors` Levenshtein edits).
    Match,
    /// Prefix token match (optionally allowing up to `max_errors` Levenshtein edits on the prefix).
    Prefix,
}

impl SearchType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Prefix => "prefix",
        }
    }
}

impl fmt::Display for SearchType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// A matched terminal node returned by a [`PagedTrie`] search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrieMatch {
    pub trie_id: u32,
    pub doc_count: u32,
    pub errors: u8,
    pub matched_chars: u16,
}

/// 6-byte pointer `(page_num: u32, offset: u16)` to a node slot inside the single `.db` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TriePtr {
    pub page_num: u32,
    pub offset: u16,
}

impl TriePtr {
    pub const SIZE: usize = 6;
    pub const NULL: Self = Self {
        page_num: 0,
        offset: 0,
    };

    #[inline]
    pub fn is_null(self) -> bool {
        self.page_num == 0
    }

    #[inline]
    pub fn write_to(self, dst: &mut [u8]) {
        dst[0..4].copy_from_slice(&self.page_num.to_le_bytes());
        dst[4..6].copy_from_slice(&self.offset.to_le_bytes());
    }

    #[inline]
    pub fn read_from(src: &[u8]) -> Self {
        Self {
            page_num: u32::from_le_bytes(src[0..4].try_into().unwrap()),
            offset: u16::from_le_bytes(src[4..6].try_into().unwrap()),
        }
    }
}

// Header page byte offsets
const TRIE_MAGIC: [u8; 4] = *b"TRIE";
const TRIE_VERSION: u32 = 1;
const HDR_MAGIC: usize = 0;
const HDR_VERSION: usize = 4;
const HDR_FIRST_DATA_PAGE: usize = 8;
const HDR_LAST_DATA_PAGE: usize = 12;
const HDR_LAST_PAGE_OFFSET: usize = 16;
const HDR_NEXT_TRIE_ID: usize = 20;
const HDR_ROOT_PTR: usize = 24; // 6 bytes
const HDR_INDEXED_ELEMENTS: usize = 32; // 8 bytes
const HDR_INDEXED_TOKENS: usize = 40; // 8 bytes
const HDR_FREE_BINS: usize = 48; // 8 * 6 = 48 bytes -> ends at 96

// Data page header
const DATA_PAGE_NEXT_OFFSET: usize = 0;
const DATA_PAGE_START: usize = 4;
const DATA_PAGE_USABLE: usize = PAGE_SIZE - DATA_PAGE_START; // 4092

// Node binary layout
const NODE_HEADER_SIZE: usize = 13; // trie_id(4) + doc_count(4) + capacity(2) + str_len(1) + child_count(2)
const CHILD_ENTRY_SIZE: usize = 1 + TriePtr::SIZE; // 7 bytes
const MAX_STR_LEN: usize = 255;

// Power-of-2 slot size classes (plus full usable page for the theoretical max)
const NUM_SIZE_CLASSES: usize = 8;
const SLOT_SIZES: [u16; NUM_SIZE_CLASSES] =
    [32, 64, 128, 256, 512, 1024, 2048, DATA_PAGE_USABLE as u16];

fn size_class_for_needed(needed: usize) -> usize {
    for (idx, &sz) in SLOT_SIZES.iter().enumerate() {
        if (sz as usize) >= needed {
            return idx;
        }
    }
    NUM_SIZE_CLASSES - 1
}

fn size_class_for_exact(cap: u16) -> Option<usize> {
    SLOT_SIZES.iter().position(|&sz| sz == cap)
}

#[derive(Debug, Clone)]
struct NodeData {
    trie_id: u32,
    doc_count: u32,
    capacity: u16,
    str_bytes: Vec<u8>,
    /// Sorted by `child_byte` for binary search.
    children: Vec<(u8, TriePtr)>,
}

impl NodeData {
    fn serialized_size(&self) -> usize {
        NODE_HEADER_SIZE + self.str_bytes.len() + self.children.len() * CHILD_ENTRY_SIZE
    }

    fn read_from_slice(buf: &[u8], offset: usize, page_id: PageId) -> Result<Self> {
        if offset + NODE_HEADER_SIZE > PAGE_SIZE {
            return Err(DatabaseError::InvalidNodeFormat(
                page_id,
                format!("Trie node header out of bounds at offset {}", offset),
            ));
        }
        let trie_id = u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap());
        let doc_count = u32::from_le_bytes(buf[offset + 4..offset + 8].try_into().unwrap());
        let capacity = u16::from_le_bytes(buf[offset + 8..offset + 10].try_into().unwrap());
        let str_len = buf[offset + 10] as usize;
        let child_count =
            u16::from_le_bytes(buf[offset + 11..offset + 13].try_into().unwrap()) as usize;

        let total_needed = NODE_HEADER_SIZE + str_len + child_count * CHILD_ENTRY_SIZE;
        if offset + total_needed > PAGE_SIZE || total_needed > capacity as usize {
            return Err(DatabaseError::InvalidNodeFormat(
                page_id,
                format!(
                    "Corrupted trie node at offset {}: needed {} bytes, cap {}",
                    offset, total_needed, capacity
                ),
            ));
        }

        let str_start = offset + NODE_HEADER_SIZE;
        let str_bytes = buf[str_start..str_start + str_len].to_vec();

        let mut children = Vec::with_capacity(child_count);
        let mut pos = str_start + str_len;
        for _ in 0..child_count {
            let b = buf[pos];
            let ptr = TriePtr::read_from(&buf[pos + 1..pos + 1 + TriePtr::SIZE]);
            children.push((b, ptr));
            pos += CHILD_ENTRY_SIZE;
        }

        Ok(Self {
            trie_id,
            doc_count,
            capacity,
            str_bytes,
            children,
        })
    }

    fn write_to_slice(&self, dst: &mut [u8], offset: usize) {
        debug_assert!(self.str_bytes.len() <= MAX_STR_LEN);
        debug_assert!(self.serialized_size() <= self.capacity as usize);
        debug_assert!(offset + self.capacity as usize <= PAGE_SIZE);

        dst[offset..offset + 4].copy_from_slice(&self.trie_id.to_le_bytes());
        dst[offset + 4..offset + 8].copy_from_slice(&self.doc_count.to_le_bytes());
        dst[offset + 8..offset + 10].copy_from_slice(&self.capacity.to_le_bytes());
        dst[offset + 10] = self.str_bytes.len() as u8;
        dst[offset + 11..offset + 13].copy_from_slice(&(self.children.len() as u16).to_le_bytes());

        let str_start = offset + NODE_HEADER_SIZE;
        dst[str_start..str_start + self.str_bytes.len()].copy_from_slice(&self.str_bytes);

        let mut pos = str_start + self.str_bytes.len();
        for &(b, ptr) in &self.children {
            dst[pos] = b;
            ptr.write_to(&mut dst[pos + 1..pos + 1 + TriePtr::SIZE]);
            pos += CHILD_ENTRY_SIZE;
        }
    }

    fn find_child(&self, byte: u8) -> std::result::Result<usize, usize> {
        self.children.binary_search_by_key(&byte, |&(b, _)| b)
    }
}

/// Single-file paged compact radix trie backed by [`BufferManager`] 4 KB pages.
///
/// Every modification flows through `PageGuard::write()` so transactions, rollback,
/// and crash recovery work automatically with zero custom undo logging.
#[derive(Debug)]
pub struct PagedTrie {
    buffer_manager: Arc<BufferManager>,
    graph_id: u32,
    header_page_num: u32,
    write_lock: Mutex<()>,
}

impl PagedTrie {
    /// Creates a brand new empty `PagedTrie`, allocating its header page and first data page.
    pub fn create(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        let header_page = buffer_manager.allocate_page(graph_id)?;
        let header_page_num = header_page.page_number();

        let first_data_page = buffer_manager.allocate_page(graph_id)?;
        let first_data_page_num = first_data_page.page_number();

        // Initialize first data page with next_data_page = 0 and root node at offset 4 (cap 64)
        let root_ptr = TriePtr {
            page_num: first_data_page_num,
            offset: DATA_PAGE_START as u16,
        };
        let root_cap: u16 = SLOT_SIZES[1]; // 64 bytes initial root slot
        let root_node = NodeData {
            trie_id: 0,
            doc_count: 0,
            capacity: root_cap,
            str_bytes: Vec::new(),
            children: Vec::new(),
        };
        {
            let mut data = first_data_page.write();
            data.fill(0);
            data[DATA_PAGE_NEXT_OFFSET..DATA_PAGE_NEXT_OFFSET + 4]
                .copy_from_slice(&0u32.to_le_bytes());
            root_node.write_to_slice(&mut *data, DATA_PAGE_START);
        }

        // Write header page
        {
            let mut hdr = header_page.write();
            hdr.fill(0);
            hdr[HDR_MAGIC..HDR_MAGIC + 4].copy_from_slice(&TRIE_MAGIC);
            hdr[HDR_VERSION..HDR_VERSION + 4].copy_from_slice(&TRIE_VERSION.to_le_bytes());
            hdr[HDR_FIRST_DATA_PAGE..HDR_FIRST_DATA_PAGE + 4]
                .copy_from_slice(&first_data_page_num.to_le_bytes());
            hdr[HDR_LAST_DATA_PAGE..HDR_LAST_DATA_PAGE + 4]
                .copy_from_slice(&first_data_page_num.to_le_bytes());
            let next_off = (DATA_PAGE_START as u16) + root_cap;
            hdr[HDR_LAST_PAGE_OFFSET..HDR_LAST_PAGE_OFFSET + 2]
                .copy_from_slice(&next_off.to_le_bytes());
            hdr[HDR_NEXT_TRIE_ID..HDR_NEXT_TRIE_ID + 4].copy_from_slice(&1u32.to_le_bytes());
            root_ptr.write_to(&mut hdr[HDR_ROOT_PTR..HDR_ROOT_PTR + TriePtr::SIZE]);
        }

        Ok(Self {
            buffer_manager,
            graph_id,
            header_page_num,
            write_lock: Mutex::new(()),
        })
    }

    /// Opens an existing `PagedTrie` rooted at `header_page_num`.
    pub fn open(
        buffer_manager: Arc<BufferManager>,
        graph_id: u32,
        header_page_num: u32,
    ) -> Result<Self> {
        let header_page = buffer_manager.get_page(PageId::new(graph_id, header_page_num))?;
        {
            let hdr = header_page.read();
            if hdr[HDR_MAGIC..HDR_MAGIC + 4] != TRIE_MAGIC {
                return Err(DatabaseError::InvalidNodeFormat(
                    header_page.page_id(),
                    "Invalid PagedTrie header magic".into(),
                ));
            }
            let ver = u32::from_le_bytes(hdr[HDR_VERSION..HDR_VERSION + 4].try_into().unwrap());
            if ver != TRIE_VERSION {
                return Err(DatabaseError::InvalidNodeFormat(
                    header_page.page_id(),
                    format!("Unsupported PagedTrie version: {}", ver),
                ));
            }
        }
        Ok(Self {
            buffer_manager,
            graph_id,
            header_page_num,
            write_lock: Mutex::new(()),
        })
    }

    pub fn header_page_num(&self) -> u32 {
        self.header_page_num
    }

    pub fn stats(&self) -> Result<(u64, u64)> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let hdr = hdr_page.read();
        let elems = u64::from_le_bytes(
            hdr[HDR_INDEXED_ELEMENTS..HDR_INDEXED_ELEMENTS + 8]
                .try_into()
                .unwrap(),
        );
        let tokens = u64::from_le_bytes(
            hdr[HDR_INDEXED_TOKENS..HDR_INDEXED_TOKENS + 8]
                .try_into()
                .unwrap(),
        );
        Ok((elems, tokens))
    }

    pub fn adjust_stats(&self, delta_elements: i64, delta_tokens: i64) -> Result<()> {
        let _guard = self.write_lock.lock().unwrap();
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let mut hdr = hdr_page.write();
        let elems = u64::from_le_bytes(
            hdr[HDR_INDEXED_ELEMENTS..HDR_INDEXED_ELEMENTS + 8]
                .try_into()
                .unwrap(),
        );
        let tokens = u64::from_le_bytes(
            hdr[HDR_INDEXED_TOKENS..HDR_INDEXED_TOKENS + 8]
                .try_into()
                .unwrap(),
        );
        let new_elems = if delta_elements >= 0 {
            elems.saturating_add(delta_elements as u64)
        } else {
            elems.saturating_sub(delta_elements.unsigned_abs())
        };
        let new_tokens = if delta_tokens >= 0 {
            tokens.saturating_add(delta_tokens as u64)
        } else {
            tokens.saturating_sub(delta_tokens.unsigned_abs())
        };
        hdr[HDR_INDEXED_ELEMENTS..HDR_INDEXED_ELEMENTS + 8]
            .copy_from_slice(&new_elems.to_le_bytes());
        hdr[HDR_INDEXED_TOKENS..HDR_INDEXED_TOKENS + 8].copy_from_slice(&new_tokens.to_le_bytes());
        Ok(())
    }

    fn read_root_ptr(&self) -> Result<TriePtr> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let hdr = hdr_page.read();
        Ok(TriePtr::read_from(
            &hdr[HDR_ROOT_PTR..HDR_ROOT_PTR + TriePtr::SIZE],
        ))
    }

    fn write_root_ptr(&self, ptr: TriePtr) -> Result<()> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let mut hdr = hdr_page.write();
        ptr.write_to(&mut hdr[HDR_ROOT_PTR..HDR_ROOT_PTR + TriePtr::SIZE]);
        Ok(())
    }

    fn alloc_trie_id(&self) -> Result<u32> {
        let hdr_page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, self.header_page_num))?;
        let mut hdr = hdr_page.write();
        let id = u32::from_le_bytes(
            hdr[HDR_NEXT_TRIE_ID..HDR_NEXT_TRIE_ID + 4]
                .try_into()
                .unwrap(),
        );
        let next_id = id.checked_add(1).ok_or_else(|| {
            DatabaseError::InvalidNodeFormat(
                hdr_page.page_id(),
                "PagedTrie exceeded maximum unique token count (u32::MAX)".into(),
            )
        })?;
        hdr[HDR_NEXT_TRIE_ID..HDR_NEXT_TRIE_ID + 4].copy_from_slice(&next_id.to_le_bytes());
        Ok(id)
    }

    fn read_node(&self, ptr: TriePtr) -> Result<NodeData> {
        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, ptr.page_num))?;
        let data = page.read();
        NodeData::read_from_slice(&*data, ptr.offset as usize, page.page_id())
    }

    fn write_node_in_place(&self, ptr: TriePtr, node: &NodeData) -> Result<()> {
        let page = self
            .buffer_manager
            .get_page(PageId::new(self.graph_id, ptr.page_num))?;
        let mut data = page.write();
        node.write_to_slice(&mut *data, ptr.offset as usize);
        Ok(())
    }

    fn push_free_slot(&self, ptr: TriePtr, capacity: u16) -> Result<()> {
        let Some(class) = size_class_for_exact(capacity) else {
            return Ok(());
        };
        let bin_off = HDR_FREE_BINS + class * TriePtr::SIZE;

        let prev_head = {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let hdr = hdr_page.read();
            TriePtr::read_from(&hdr[bin_off..bin_off + TriePtr::SIZE])
        };

        // Write intrusive next pointer into freed slot
        {
            let slot_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, ptr.page_num))?;
            let mut data = slot_page.write();
            let off = ptr.offset as usize;
            prev_head.write_to(&mut data[off..off + TriePtr::SIZE]);
        }

        // Update bin head in header page
        {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let mut hdr = hdr_page.write();
            ptr.write_to(&mut hdr[bin_off..bin_off + TriePtr::SIZE]);
        }

        Ok(())
    }

    fn alloc_slot(&self, needed_bytes: usize) -> Result<(TriePtr, u16)> {
        let class = size_class_for_needed(needed_bytes);
        let cap = SLOT_SIZES[class];
        let bin_off = HDR_FREE_BINS + class * TriePtr::SIZE;

        // 1. Try intrusive free list for this size class
        let free_head = {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let hdr = hdr_page.read();
            TriePtr::read_from(&hdr[bin_off..bin_off + TriePtr::SIZE])
        };
        if !free_head.is_null() {
            let next_free = {
                let slot_page = self
                    .buffer_manager
                    .get_page(PageId::new(self.graph_id, free_head.page_num))?;
                let data = slot_page.read();
                let off = free_head.offset as usize;
                TriePtr::read_from(&data[off..off + TriePtr::SIZE])
            };
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let mut hdr = hdr_page.write();
            next_free.write_to(&mut hdr[bin_off..bin_off + TriePtr::SIZE]);
            return Ok((free_head, cap));
        }

        // 2. Bump-allocate in last_data_page (or allocate a fresh data page)
        let (last_page_num, last_offset) = {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let hdr = hdr_page.read();
            let lp = u32::from_le_bytes(
                hdr[HDR_LAST_DATA_PAGE..HDR_LAST_DATA_PAGE + 4]
                    .try_into()
                    .unwrap(),
            );
            let lo = u16::from_le_bytes(
                hdr[HDR_LAST_PAGE_OFFSET..HDR_LAST_PAGE_OFFSET + 2]
                    .try_into()
                    .unwrap(),
            );
            (lp, lo)
        };

        if (last_offset as usize) + (cap as usize) <= PAGE_SIZE {
            let new_off = last_offset + cap;
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let mut hdr = hdr_page.write();
            hdr[HDR_LAST_PAGE_OFFSET..HDR_LAST_PAGE_OFFSET + 2]
                .copy_from_slice(&new_off.to_le_bytes());
            return Ok((
                TriePtr {
                    page_num: last_page_num,
                    offset: last_offset,
                },
                cap,
            ));
        }

        // Recycle usable tail space of `last_page_num` into free bins before moving on
        let mut rem_off = last_offset as usize;
        for &sz in SLOT_SIZES.iter().rev() {
            let sz_usize = sz as usize;
            while rem_off + sz_usize <= PAGE_SIZE {
                self.push_free_slot(
                    TriePtr {
                        page_num: last_page_num,
                        offset: rem_off as u16,
                    },
                    sz,
                )?;
                rem_off += sz_usize;
            }
        }

        // Allocate a new data page and link it at the tail of the data page chain
        let new_page = self.buffer_manager.allocate_page(self.graph_id)?;
        let new_page_num = new_page.page_number();
        {
            let mut data = new_page.write();
            data.fill(0);
            data[DATA_PAGE_NEXT_OFFSET..DATA_PAGE_NEXT_OFFSET + 4]
                .copy_from_slice(&0u32.to_le_bytes());
        }

        // Link previous last_data_page -> new_page_num
        {
            let prev_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, last_page_num))?;
            let mut data = prev_page.write();
            data[DATA_PAGE_NEXT_OFFSET..DATA_PAGE_NEXT_OFFSET + 4]
                .copy_from_slice(&new_page_num.to_le_bytes());
        }

        // Update header page pointers
        {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let mut hdr = hdr_page.write();
            hdr[HDR_LAST_DATA_PAGE..HDR_LAST_DATA_PAGE + 4]
                .copy_from_slice(&new_page_num.to_le_bytes());
            let next_off = (DATA_PAGE_START as u16) + cap;
            hdr[HDR_LAST_PAGE_OFFSET..HDR_LAST_PAGE_OFFSET + 2]
                .copy_from_slice(&next_off.to_le_bytes());
        }

        Ok((
            TriePtr {
                page_num: new_page_num,
                offset: DATA_PAGE_START as u16,
            },
            cap,
        ))
    }

    fn write_or_relocate_node(
        &self,
        ptr: TriePtr,
        node: &mut NodeData,
        parent: Option<(TriePtr, u8)>,
    ) -> Result<TriePtr> {
        let needed = node.serialized_size();
        if needed <= node.capacity as usize {
            self.write_node_in_place(ptr, node)?;
            return Ok(ptr);
        }

        let old_cap = node.capacity;
        let (new_ptr, new_cap) = self.alloc_slot(needed)?;
        node.capacity = new_cap;
        self.write_node_in_place(new_ptr, node)?;

        // Update parent (or root pointer) to point to new_ptr
        if let Some((parent_ptr, edge_byte)) = parent {
            self.update_child_ptr(parent_ptr, edge_byte, new_ptr)?;
        } else {
            self.write_root_ptr(new_ptr)?;
        }

        self.push_free_slot(ptr, old_cap)?;
        Ok(new_ptr)
    }

    fn update_child_ptr(
        &self,
        parent_ptr: TriePtr,
        edge_byte: u8,
        new_child: TriePtr,
    ) -> Result<()> {
        let mut parent_node = self.read_node(parent_ptr)?;
        let idx = parent_node.find_child(edge_byte).map_err(|_| {
            DatabaseError::InvalidNodeFormat(
                PageId::new(self.graph_id, parent_ptr.page_num),
                format!("Missing child edge byte {} during trie update", edge_byte),
            )
        })?;
        parent_node.children[idx].1 = new_child;
        self.write_node_in_place(parent_ptr, &parent_node)
    }

    /// Inserts `token` into the trie, incrementing its terminal `doc_count`, and returns its
    /// unique `trie_id`.
    pub fn insert_string(&self, token: &str) -> Result<u32> {
        let _guard = self.write_lock.lock().unwrap();
        let bytes = token.as_bytes();
        let mut cur_ptr = self.read_root_ptr()?;
        let mut parent: Option<(TriePtr, u8)> = None;
        let mut rem = bytes;

        loop {
            let mut node = self.read_node(cur_ptr)?;
            let lcp = node
                .str_bytes
                .iter()
                .zip(rem.iter())
                .take_while(|(a, b)| a == b)
                .count();

            if lcp < node.str_bytes.len() {
                // Split `node` at `lcp`:
                // new_mid(str = node.str_bytes[..lcp]) --[split_byte]--> node(str = node.str_bytes[lcp+1..])
                let split_byte = node.str_bytes[lcp];
                let mid_prefix = node.str_bytes[..lcp].to_vec();
                let old_suffix = node.str_bytes[lcp + 1..].to_vec();

                node.str_bytes = old_suffix;
                self.write_node_in_place(cur_ptr, &node)?;

                let mid_id = self.alloc_trie_id()?;
                let mut mid_node = NodeData {
                    trie_id: mid_id,
                    doc_count: 0,
                    capacity: 0,
                    str_bytes: mid_prefix,
                    children: vec![(split_byte, cur_ptr)],
                };
                let (mid_ptr, mid_cap) = self.alloc_slot(mid_node.serialized_size())?;
                mid_node.capacity = mid_cap;
                self.write_node_in_place(mid_ptr, &mid_node)?;

                if let Some((p_ptr, p_byte)) = parent {
                    self.update_child_ptr(p_ptr, p_byte, mid_ptr)?;
                } else {
                    self.write_root_ptr(mid_ptr)?;
                }

                // Re-enter loop at `mid_ptr` with the same `rem` so `lcp == mid_node.str_bytes.len()`.
                cur_ptr = mid_ptr;
                continue;
            }

            rem = &rem[lcp..];
            if rem.is_empty() {
                node.doc_count = node.doc_count.saturating_add(1);
                self.write_node_in_place(cur_ptr, &node)?;
                return Ok(node.trie_id);
            }

            let edge_byte = rem[0];
            let tail = &rem[1..];
            match node.find_child(edge_byte) {
                Ok(idx) => {
                    let child_ptr = node.children[idx].1;
                    parent = Some((cur_ptr, edge_byte));
                    cur_ptr = child_ptr;
                    rem = tail;
                }
                Err(insert_idx) => {
                    let chunk_len = tail.len().min(MAX_STR_LEN);
                    let is_final = chunk_len == tail.len();
                    let child_id = self.alloc_trie_id()?;
                    let mut child_node = NodeData {
                        trie_id: child_id,
                        doc_count: if is_final { 1 } else { 0 },
                        capacity: 0,
                        str_bytes: tail[..chunk_len].to_vec(),
                        children: Vec::new(),
                    };
                    let (child_ptr, child_cap) = self.alloc_slot(child_node.serialized_size())?;
                    child_node.capacity = child_cap;
                    self.write_node_in_place(child_ptr, &child_node)?;

                    node.children.insert(insert_idx, (edge_byte, child_ptr));
                    let updated_cur_ptr =
                        self.write_or_relocate_node(cur_ptr, &mut node, parent)?;

                    if is_final {
                        return Ok(child_id);
                    }

                    parent = Some((updated_cur_ptr, edge_byte));
                    cur_ptr = child_ptr;
                    rem = tail;
                }
            }
        }
    }

    /// Inserts `token` once and sets its terminal `doc_count` to exactly `df`.
    /// Bulk-build path: document frequencies are counted in memory, so each term is
    /// inserted once with its final df instead of once per posting.
    pub fn insert_string_with_df(&self, token: &str, df: u32) -> Result<u32> {
        let id = self.insert_string(token)?;
        let _guard = self.write_lock.lock().unwrap();
        let ptr = self
            .find_exact_ptr(token.as_bytes())?
            .expect("token was just inserted");
        let mut node = self.read_node(ptr)?;
        node.doc_count = df;
        self.write_node_in_place(ptr, &node)?;
        Ok(id)
    }

    /// Exact lookup returning `Some((trie_id, doc_count))` if the token exists in the trie.
    pub fn find_exact(&self, token: &str) -> Result<Option<(u32, u32)>> {
        let Some(ptr) = self.find_exact_ptr(token.as_bytes())? else {
            return Ok(None);
        };
        let node = self.read_node(ptr)?;
        Ok(Some((node.trie_id, node.doc_count)))
    }

    fn find_exact_ptr(&self, mut rem: &[u8]) -> Result<Option<TriePtr>> {
        let mut cur_ptr = self.read_root_ptr()?;
        loop {
            let node = self.read_node(cur_ptr)?;
            if rem.len() < node.str_bytes.len()
                || &rem[..node.str_bytes.len()] != node.str_bytes.as_slice()
            {
                return Ok(None);
            }
            rem = &rem[node.str_bytes.len()..];
            if rem.is_empty() {
                return Ok(Some(cur_ptr));
            }
            let edge_byte = rem[0];
            match node.find_child(edge_byte) {
                Ok(idx) => {
                    cur_ptr = node.children[idx].1;
                    rem = &rem[1..];
                }
                Err(_) => return Ok(None),
            }
        }
    }

    /// Decrements `doc_count` on the terminal node for `token` (saturating at 0) and returns
    /// `Some(trie_id)` if found.
    pub fn decrement_doc_count(&self, token: &str) -> Result<Option<u32>> {
        let _guard = self.write_lock.lock().unwrap();
        let Some(ptr) = self.find_exact_ptr(token.as_bytes())? else {
            return Ok(None);
        };
        let mut node = self.read_node(ptr)?;
        node.doc_count = node.doc_count.saturating_sub(1);
        self.write_node_in_place(ptr, &node)?;
        Ok(Some(node.trie_id))
    }

    /// Looks `token` up once; if found, calls `remove(trie_id)`, and decrements the token's
    /// `doc_count` only if that returns `true` (the caller really removed a posting). Returns
    /// what `remove` returned, or `false` if the token is not in the trie.
    pub fn remove_posting_with(
        &self,
        token: &str,
        remove: impl FnOnce(u32) -> Result<bool>,
    ) -> Result<bool> {
        let _guard = self.write_lock.lock().unwrap();
        let Some(ptr) = self.find_exact_ptr(token.as_bytes())? else {
            return Ok(false);
        };
        let mut node = self.read_node(ptr)?;
        if !remove(node.trie_id)? {
            return Ok(false);
        }
        node.doc_count = node.doc_count.saturating_sub(1);
        self.write_node_in_place(ptr, &node)?;
        Ok(true)
    }

    /// Searches the trie for normalized `query` using `search_type` (`Match` or `Prefix`) and
    /// allowing at most `max_errors` character-level Levenshtein edits.
    ///
    /// Returned matches are ordered by `(errors ASC, matched_chars ASC, trie_id ASC)`.
    pub fn search(
        &self,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TrieMatch>> {
        if max_errors == 0 {
            match search_type {
                SearchType::Match => self.search_exact_zero_errors(query),
                SearchType::Prefix => self.search_prefix_zero_errors(query),
            }
        } else {
            self.search_fuzzy(query, search_type, max_errors)
        }
    }

    fn search_exact_zero_errors(&self, query: &str) -> Result<Vec<TrieMatch>> {
        let Some((trie_id, doc_count)) = self.find_exact(query)? else {
            return Ok(Vec::new());
        };
        if doc_count == 0 {
            return Ok(Vec::new());
        }
        let matched_chars = query.chars().count().min(u16::MAX as usize) as u16;
        Ok(vec![TrieMatch {
            trie_id,
            doc_count,
            errors: 0,
            matched_chars,
        }])
    }

    fn search_prefix_zero_errors(&self, query: &str) -> Result<Vec<TrieMatch>> {
        let mut cur_ptr = self.read_root_ptr()?;
        let mut rem = query.as_bytes();
        let mut prefix_bytes_consumed = 0usize;

        // 1. Descend until `rem` is completely consumed (possibly ending inside a node's str_bytes)
        let start_node = loop {
            let node = self.read_node(cur_ptr)?;
            let common = node
                .str_bytes
                .iter()
                .zip(rem.iter())
                .take_while(|(a, b)| a == b)
                .count();

            if common == rem.len() {
                // Entire query prefix matched!
                prefix_bytes_consumed += node.str_bytes.len();
                break node;
            }
            if common < node.str_bytes.len() {
                // Diverged before finishing query
                return Ok(Vec::new());
            }
            // Matched all of `node.str_bytes`, still have remaining query bytes
            prefix_bytes_consumed += node.str_bytes.len();
            rem = &rem[common..];
            let edge_byte = rem[0];
            match node.find_child(edge_byte) {
                Ok(idx) => {
                    cur_ptr = node.children[idx].1;
                    prefix_bytes_consumed += 1;
                    rem = &rem[1..];
                }
                Err(_) => return Ok(Vec::new()),
            }
        };

        // 2. Traverse subtree under `start_node` collecting all terminals with doc_count > 0
        // Track exact char count via UTF-8 lead-byte counting (non-continuation bytes).
        // `prefix_bytes_consumed` is accurate for `start_node` if we count lead bytes properly;
        // compute exact starting char count from `query` + remaining slice of `start_node.str_bytes`.
        let extra_slice = &start_node.str_bytes[rem.len()..];
        let start_chars = (count_utf8_lead_bytes(query.as_bytes())
            + count_utf8_lead_bytes(extra_slice))
        .min(u16::MAX as usize) as u16;
        let _ = prefix_bytes_consumed;

        let mut results = Vec::new();
        let mut queue: VecDeque<(NodeData, u16)> = VecDeque::new();
        queue.push_back((start_node, start_chars));

        while let Some((node, chars_so_far)) = queue.pop_front() {
            if node.doc_count > 0 {
                results.push(TrieMatch {
                    trie_id: node.trie_id,
                    doc_count: node.doc_count,
                    errors: 0,
                    matched_chars: chars_so_far,
                });
            }
            for &(edge_byte, child_ptr) in &node.children {
                let child = self.read_node(child_ptr)?;
                let delta =
                    count_utf8_lead_bytes(&[edge_byte]) + count_utf8_lead_bytes(&child.str_bytes);
                let next_chars = chars_so_far.saturating_add(delta as u16);
                queue.push_back((child, next_chars));
            }
        }

        results.sort_by_key(|m| (m.errors, m.matched_chars, m.trie_id));
        Ok(results)
    }

    fn search_fuzzy(
        &self,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TrieMatch>> {
        let query_chars: Vec<char> = query.chars().collect();
        let m = query_chars.len();
        let max_err_u16 = max_errors as u16;

        let initial_row: Vec<u16> = (0..=m).map(|j| j as u16).collect();
        let initial_prefix_best = if search_type == SearchType::Prefix && m <= max_errors as usize {
            Some(m as u8)
        } else {
            None
        };

        struct DfsFrame {
            ptr: TriePtr,
            dp_row: Vec<u16>,
            matched_chars: u16,
            utf8_buf: [u8; 4],
            utf8_len: u8,
            prefix_best_err: Option<u8>,
        }

        let root_ptr = self.read_root_ptr()?;
        let mut stack = vec![DfsFrame {
            ptr: root_ptr,
            dp_row: initial_row,
            matched_chars: 0,
            utf8_buf: [0; 4],
            utf8_len: 0,
            prefix_best_err: initial_prefix_best,
        }];

        let mut results = Vec::new();

        while let Some(mut frame) = stack.pop() {
            let node = self.read_node(frame.ptr)?;

            // Fast path for Prefix mode when we already matched with 0 errors:
            // every descendant is guaranteed to match with 0 errors.
            if search_type == SearchType::Prefix && frame.prefix_best_err == Some(0) {
                let extra_chars = feed_bytes_count_only(
                    &node.str_bytes,
                    &mut frame.utf8_buf,
                    &mut frame.utf8_len,
                );
                frame.matched_chars = frame.matched_chars.saturating_add(extra_chars);
                if node.doc_count > 0 && frame.utf8_len == 0 {
                    results.push(TrieMatch {
                        trie_id: node.trie_id,
                        doc_count: node.doc_count,
                        errors: 0,
                        matched_chars: frame.matched_chars,
                    });
                }
                for &(edge_byte, child_ptr) in node.children.iter().rev() {
                    let mut child_buf = frame.utf8_buf;
                    let mut child_len = frame.utf8_len;
                    let d = feed_bytes_count_only(&[edge_byte], &mut child_buf, &mut child_len);
                    stack.push(DfsFrame {
                        ptr: child_ptr,
                        dp_row: Vec::new(),
                        matched_chars: frame.matched_chars.saturating_add(d),
                        utf8_buf: child_buf,
                        utf8_len: child_len,
                        prefix_best_err: Some(0),
                    });
                }
                continue;
            }

            let survived = feed_bytes_dp(
                &node.str_bytes,
                &query_chars,
                search_type,
                max_err_u16,
                &mut frame.dp_row,
                &mut frame.matched_chars,
                &mut frame.utf8_buf,
                &mut frame.utf8_len,
                &mut frame.prefix_best_err,
            );
            if !survived {
                continue;
            }

            if node.doc_count > 0 && frame.utf8_len == 0 {
                let row_end = frame.dp_row[m];
                match search_type {
                    SearchType::Match => {
                        if row_end <= max_err_u16 {
                            results.push(TrieMatch {
                                trie_id: node.trie_id,
                                doc_count: node.doc_count,
                                errors: row_end as u8,
                                matched_chars: frame.matched_chars,
                            });
                        }
                    }
                    SearchType::Prefix => {
                        let best = match (frame.prefix_best_err, row_end <= max_err_u16) {
                            (Some(p), true) => Some(p.min(row_end as u8)),
                            (Some(p), false) => Some(p),
                            (None, true) => Some(row_end as u8),
                            (None, false) => None,
                        };
                        if let Some(err) = best {
                            results.push(TrieMatch {
                                trie_id: node.trie_id,
                                doc_count: node.doc_count,
                                errors: err,
                                matched_chars: frame.matched_chars,
                            });
                        }
                    }
                }
            }

            for &(edge_byte, child_ptr) in node.children.iter().rev() {
                let mut child_row = frame.dp_row.clone();
                let mut child_chars = frame.matched_chars;
                let mut child_buf = frame.utf8_buf;
                let mut child_len = frame.utf8_len;
                let mut child_prefix_best = frame.prefix_best_err;

                if feed_bytes_dp(
                    &[edge_byte],
                    &query_chars,
                    search_type,
                    max_err_u16,
                    &mut child_row,
                    &mut child_chars,
                    &mut child_buf,
                    &mut child_len,
                    &mut child_prefix_best,
                ) {
                    stack.push(DfsFrame {
                        ptr: child_ptr,
                        dp_row: child_row,
                        matched_chars: child_chars,
                        utf8_buf: child_buf,
                        utf8_len: child_len,
                        prefix_best_err: child_prefix_best,
                    });
                }
            }
        }

        results.sort_by_key(|r| (r.errors, r.matched_chars, r.trie_id));
        Ok(results)
    }

    /// Lists all active `(token, trie_id, doc_count)` entries stored in the trie (useful for
    /// diagnostics and testing).
    pub fn list_entries(&self) -> Result<Vec<(String, u32, u32)>> {
        let root_ptr = self.read_root_ptr()?;
        let mut out = Vec::new();
        let mut stack: Vec<(TriePtr, Vec<u8>)> = vec![(root_ptr, Vec::new())];

        while let Some((ptr, mut prefix)) = stack.pop() {
            let node = self.read_node(ptr)?;
            prefix.extend_from_slice(&node.str_bytes);
            if node.doc_count > 0 {
                let s = String::from_utf8_lossy(&prefix).into_owned();
                out.push((s, node.trie_id, node.doc_count));
            }
            for &(edge_byte, child_ptr) in node.children.iter().rev() {
                let mut child_prefix = prefix.clone();
                child_prefix.push(edge_byte);
                stack.push((child_ptr, child_prefix));
            }
        }
        Ok(out)
    }

    /// Collects all page numbers owned by this trie (header page + all chained data pages).
    pub fn collect_all_pages(&self) -> Result<Vec<u32>> {
        let mut pages = vec![self.header_page_num];
        let mut cur = {
            let hdr_page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, self.header_page_num))?;
            let hdr = hdr_page.read();
            u32::from_le_bytes(
                hdr[HDR_FIRST_DATA_PAGE..HDR_FIRST_DATA_PAGE + 4]
                    .try_into()
                    .unwrap(),
            )
        };
        while cur != 0 {
            pages.push(cur);
            let page = self
                .buffer_manager
                .get_page(PageId::new(self.graph_id, cur))?;
            let data = page.read();
            cur = u32::from_le_bytes(
                data[DATA_PAGE_NEXT_OFFSET..DATA_PAGE_NEXT_OFFSET + 4]
                    .try_into()
                    .unwrap(),
            );
        }
        Ok(pages)
    }

    /// Frees every page owned by this trie back to `page_allocator` (`OFFSET_GC_PAGE`).
    pub fn free_all_pages(
        &self,
        page_allocator: &PageAllocator,
        catalog_root: &PageGuard,
    ) -> Result<usize> {
        let pages = self.collect_all_pages()?;
        let count = pages.len();
        for pg in pages {
            page_allocator.free_page(pg, catalog_root)?;
        }
        Ok(count)
    }
}

#[inline]
fn count_utf8_lead_bytes(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .filter(|&&b| (b & 0b1100_0000) != 0b1000_0000)
        .count()
}

#[inline]
fn utf8_expected_len(first: u8) -> u8 {
    if first < 0x80 {
        1
    } else if first < 0xE0 {
        2
    } else if first < 0xF0 {
        3
    } else {
        4
    }
}

fn feed_bytes_count_only(bytes: &[u8], utf8_buf: &mut [u8; 4], utf8_len: &mut u8) -> u16 {
    let mut chars = 0u16;
    for &b in bytes {
        if (*utf8_len as usize) < 4 {
            utf8_buf[*utf8_len as usize] = b;
            *utf8_len += 1;
        }
        let expected = utf8_expected_len(utf8_buf[0]);
        if *utf8_len >= expected {
            *utf8_len = 0;
            chars = chars.saturating_add(1);
        }
    }
    chars
}

#[allow(clippy::too_many_arguments)]
fn feed_bytes_dp(
    bytes: &[u8],
    query_chars: &[char],
    search_type: SearchType,
    max_errors: u16,
    dp_row: &mut [u16],
    matched_chars: &mut u16,
    utf8_buf: &mut [u8; 4],
    utf8_len: &mut u8,
    prefix_best_err: &mut Option<u8>,
) -> bool {
    let m = query_chars.len();
    for &b in bytes {
        if (*utf8_len as usize) < 4 {
            utf8_buf[*utf8_len as usize] = b;
            *utf8_len += 1;
        }
        let expected = utf8_expected_len(utf8_buf[0]);
        if *utf8_len < expected {
            continue;
        }
        let ch = std::str::from_utf8(&utf8_buf[..*utf8_len as usize])
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        *utf8_len = 0;
        *matched_chars = matched_chars.saturating_add(1);

        // If already matched with 0 errors in Prefix mode, no need to update DP further
        if search_type == SearchType::Prefix && *prefix_best_err == Some(0) {
            continue;
        }

        let mut prev_diag = dp_row[0];
        dp_row[0] = dp_row[0].saturating_add(1);
        let mut min_in_row = dp_row[0];

        for j in 1..=m {
            let old_up = dp_row[j];
            let sub_cost = if query_chars[j - 1] == ch { 0 } else { 1 };
            let del = old_up.saturating_add(1);
            let ins = dp_row[j - 1].saturating_add(1);
            let sub = prev_diag.saturating_add(sub_cost);
            let cell = del.min(ins).min(sub);
            dp_row[j] = cell;
            prev_diag = old_up;
            if cell < min_in_row {
                min_in_row = cell;
            }
        }

        if search_type == SearchType::Prefix && dp_row[m] <= max_errors {
            let err_u8 = dp_row[m] as u8;
            *prefix_best_err = Some(prefix_best_err.map_or(err_u8, |e| e.min(err_u8)));
        }

        if min_in_row > max_errors && prefix_best_err.is_none() {
            return false;
        }
    }
    true
}
