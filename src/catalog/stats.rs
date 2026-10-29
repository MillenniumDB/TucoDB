use std::collections::HashMap;
use std::sync::Arc;

use crate::catalog::header::{
    OFFSET_DELETED_EDGES, OFFSET_DELETED_NODES, OFFSET_EDGE_COUNT, OFFSET_EDGE_KEY_COUNT,
    OFFSET_NEXT_CATALOG_PAGE, OFFSET_NODE_COUNT, OFFSET_NODE_KEY_COUNT, OFFSET_NODE_LABEL_COUNT,
    OFFSET_START_STATS, read_u32, read_u64, write_u32, write_u64,
};
use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatType {
    PageEnd = 0,
    Label = 1,
    Key = 2,
}

impl TryFrom<u8> for StatType {
    type Error = DatabaseError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::PageEnd),
            1 => Ok(Self::Label),
            2 => Ok(Self::Key),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown StatType: {}", other),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatInfo {
    pub node_count: u64,
    pub edge_count: u64,
    pub id: u32,
}

/// In-memory catalog dictionaries and statistics.
pub struct CatalogStats {
    pub node_count: u64,
    pub edge_count: u64,
    pub node_label_count: u64,
    pub node_key_count: u64,
    pub edge_key_count: u64,
    pub deleted_nodes: u64,
    pub deleted_edges: u64,

    pub labels: HashMap<String, StatInfo>,
    pub keys: HashMap<String, StatInfo>,
    pub labels_vec: Vec<String>,
    pub keys_vec: Vec<String>,
}

impl Default for CatalogStats {
    fn default() -> Self {
        Self::new()
    }
}

impl CatalogStats {
    pub fn new() -> Self {
        Self {
            node_count: 0,
            edge_count: 0,
            node_label_count: 0,
            node_key_count: 0,
            edge_key_count: 0,
            deleted_nodes: 0,
            deleted_edges: 0,
            labels: HashMap::new(),
            keys: HashMap::new(),
            labels_vec: Vec::new(),
            keys_vec: Vec::new(),
        }
    }

    /// Loads statistics and dictionary entries starting from Page 0 and following continuation pages.
    pub fn load_from_pages(
        graph_id: u32,
        catalog_root: &PageGuard,
        buffer_manager: &Arc<BufferManager>,
    ) -> Result<Self> {
        let mut stats = Self::new();

        // 1. Read counters from Page 0
        {
            let data = catalog_root.read();
            stats.node_count = read_u64(&*data, OFFSET_NODE_COUNT);
            stats.edge_count = read_u64(&*data, OFFSET_EDGE_COUNT);
            stats.node_label_count = read_u64(&*data, OFFSET_NODE_LABEL_COUNT);
            stats.node_key_count = read_u64(&*data, OFFSET_NODE_KEY_COUNT);
            stats.edge_key_count = read_u64(&*data, OFFSET_EDGE_KEY_COUNT);
            stats.deleted_nodes = read_u64(&*data, OFFSET_DELETED_NODES);
            stats.deleted_edges = read_u64(&*data, OFFSET_DELETED_EDGES);
        }

        // 2. Read dictionary entries across Page 0 and continuation pages
        let mut current_page_num = 0u32;
        let mut current_offset = OFFSET_START_STATS;

        loop {
            let page = if current_page_num == 0 {
                buffer_manager.get_page(PageId::new(graph_id, 0))?
            } else {
                buffer_manager.get_page(PageId::new(graph_id, current_page_num))?
            };

            let data = page.read();

            while current_offset < OFFSET_NEXT_CATALOG_PAGE {
                let stat_type_byte = data[current_offset];
                let stat_type = StatType::try_from(stat_type_byte)?;

                if stat_type == StatType::PageEnd {
                    break;
                }

                let name_len = u16::from_le_bytes(
                    data[current_offset + 1..current_offset + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let name_bytes = &data[current_offset + 3..current_offset + 3 + name_len];
                let name = std::str::from_utf8(name_bytes)
                    .map_err(|e| {
                        DatabaseError::InvalidNodeFormat(
                            page.page_id(),
                            format!("Invalid UTF-8 in dictionary name: {}", e),
                        )
                    })?
                    .to_string();

                let id_offset = current_offset + 3 + name_len;
                let id = read_u32(&*data, id_offset);
                let n_count = read_u64(&*data, id_offset + 4);
                let e_count = read_u64(&*data, id_offset + 12);

                let info = StatInfo {
                    node_count: n_count,
                    edge_count: e_count,
                    id,
                };

                if stat_type == StatType::Label {
                    stats.labels.insert(name.clone(), info);
                    if stats.labels_vec.len() <= id as usize {
                        stats.labels_vec.resize(id as usize + 1, String::new());
                    }
                    stats.labels_vec[id as usize] = name;
                } else if stat_type == StatType::Key {
                    stats.keys.insert(name.clone(), info);
                    if stats.keys_vec.len() <= id as usize {
                        stats.keys_vec.resize(id as usize + 1, String::new());
                    }
                    stats.keys_vec[id as usize] = name;
                }

                current_offset += 1 + 2 + name_len + 4 + 8 + 8;
            }

            let next_page = read_u32(&*data, OFFSET_NEXT_CATALOG_PAGE);
            if next_page == 0 {
                break;
            }
            current_page_num = next_page;
            current_offset = 0;
        }

        Ok(stats)
    }

    /// Serializes dictionary entries and statistics back into Page 0 and continuation pages.
    pub fn save_to_pages(
        &self,
        graph_id: u32,
        catalog_root: &PageGuard,
        buffer_manager: &Arc<BufferManager>,
    ) -> Result<()> {
        // 1. Write counters into Page 0
        {
            let mut data = catalog_root.write();
            write_u64(&mut *data, OFFSET_NODE_COUNT, self.node_count);
            write_u64(&mut *data, OFFSET_EDGE_COUNT, self.edge_count);
            write_u64(&mut *data, OFFSET_NODE_LABEL_COUNT, self.node_label_count);
            write_u64(&mut *data, OFFSET_NODE_KEY_COUNT, self.node_key_count);
            write_u64(&mut *data, OFFSET_EDGE_KEY_COUNT, self.edge_key_count);
            write_u64(&mut *data, OFFSET_DELETED_NODES, self.deleted_nodes);
            write_u64(&mut *data, OFFSET_DELETED_EDGES, self.deleted_edges);
        }

        // 2. Serialize items
        let mut current_page_num = 0u32;
        let mut current_offset = OFFSET_START_STATS;

        let mut current_page = buffer_manager.get_page(PageId::new(graph_id, 0))?;

        let mut write_entry =
            |stat_type: StatType, name: &str, id: u32, n_count: u64, e_count: u64| -> Result<()> {
                let name_bytes = name.as_bytes();
                let item_size = 1 + 2 + name_bytes.len() + 4 + 8 + 8;

                if current_offset + item_size > OFFSET_NEXT_CATALOG_PAGE {
                    // Terminate current page with PageEnd and link to next continuation page
                    let next_page = buffer_manager.append_page(graph_id)?;
                    let next_page_num = next_page.page_number();

                    {
                        let mut data = current_page.write();
                        if current_offset < OFFSET_NEXT_CATALOG_PAGE {
                            data[current_offset] = StatType::PageEnd as u8;
                        }
                        write_u32(&mut *data, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                    }

                    current_page = next_page;
                    current_page_num = next_page_num;
                    current_offset = 0;
                }

                {
                    let mut data = current_page.write();
                    data[current_offset] = stat_type as u8;
                    let len_u16 = name_bytes.len() as u16;
                    data[current_offset + 1..current_offset + 3]
                        .copy_from_slice(&len_u16.to_le_bytes());
                    data[current_offset + 3..current_offset + 3 + name_bytes.len()]
                        .copy_from_slice(name_bytes);

                    let id_offset = current_offset + 3 + name_bytes.len();
                    write_u32(&mut *data, id_offset, id);
                    write_u64(&mut *data, id_offset + 4, n_count);
                    write_u64(&mut *data, id_offset + 12, e_count);
                }

                current_offset += item_size;
                Ok(())
            };

        // Write labels
        for (name, info) in &self.labels {
            write_entry(
                StatType::Label,
                name,
                info.id,
                info.node_count,
                info.edge_count,
            )?;
        }

        // Write keys
        for (name, info) in &self.keys {
            write_entry(
                StatType::Key,
                name,
                info.id,
                info.node_count,
                info.edge_count,
            )?;
        }

        // Finalize last page with PageEnd and next_page = 0
        {
            let mut data = current_page.write();
            if current_offset < OFFSET_NEXT_CATALOG_PAGE {
                data[current_offset] = StatType::PageEnd as u8;
            }
            write_u32(&mut *data, OFFSET_NEXT_CATALOG_PAGE, 0);
        }

        Ok(())
    }
}
