use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use crate::catalog::header::*;
use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::stats::{CatalogStats, SecondaryIndexMeta, StatInfo};
use crate::catalog::strings::StringManager;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};

/// Manages a single graph database catalog, holding its 14 predefined B+Trees,
/// string collection, and label/key dictionaries.
pub struct GraphCatalog {
    pub graph_id: u32,
    pub buffer_manager: Arc<BufferManager>,
    pub catalog_root: PageGuard,

    // 14 Predefined B+Trees
    pub node_name: BPlusTree<15>,
    pub name_node: BPlusTree<15>,
    pub node_label: BPlusTree<10>,
    pub label_node: BPlusTree<10>,
    pub node_key_value: BPlusTree<19>,
    pub key_value_node: BPlusTree<19>,
    pub edge_key_value: BPlusTree<19>,
    pub key_value_edge: BPlusTree<19>,
    pub edge_from_to_label: BPlusTree<22>,
    pub from_to_label_edge: BPlusTree<22>,
    pub to_label_from_edge: BPlusTree<22>,
    pub label_from_to_edge: BPlusTree<22>,
    pub label_to_from_edge: BPlusTree<22>,
    pub ext2id: BPlusTree<16>,

    pub strings: Arc<StringManager>,
    pub stats: RwLock<CatalogStats>,
}

impl std::fmt::Debug for GraphCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GraphCatalog(graph_id={})", self.graph_id)
    }
}

impl GraphCatalog {
    /// Initializes a brand new empty graph on Page 0, creating all 14 B+Trees.
    pub fn create(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        let catalog_root = buffer_manager.append_page(graph_id)?;
        assert_eq!(catalog_root.page_number(), 0, "Catalog root must be Page 0");

        // Write magic number and versions
        {
            let mut data = catalog_root.write();
            data[0..8].copy_from_slice(&MAGIC_NUMBER);
            data[8] = MAJOR_VERSION;
            data[9] = MINOR_VERSION;
            data[10] = PATCH_VERSION;
            data[11] = 0; // Unused padding
        }

        // Initialize 14 B+Trees
        let node_name = BPlusTree::<15>::create(buffer_manager.clone(), graph_id)?;
        let name_node = BPlusTree::<15>::create(buffer_manager.clone(), graph_id)?;
        let node_label = BPlusTree::<10>::create(buffer_manager.clone(), graph_id)?;
        let label_node = BPlusTree::<10>::create(buffer_manager.clone(), graph_id)?;
        let node_key_value = BPlusTree::<19>::create(buffer_manager.clone(), graph_id)?;
        let key_value_node = BPlusTree::<19>::create(buffer_manager.clone(), graph_id)?;
        let edge_key_value = BPlusTree::<19>::create(buffer_manager.clone(), graph_id)?;
        let key_value_edge = BPlusTree::<19>::create(buffer_manager.clone(), graph_id)?;
        let edge_from_to_label = BPlusTree::<22>::create(buffer_manager.clone(), graph_id)?;
        let from_to_label_edge = BPlusTree::<22>::create(buffer_manager.clone(), graph_id)?;
        let to_label_from_edge = BPlusTree::<22>::create(buffer_manager.clone(), graph_id)?;
        let label_from_to_edge = BPlusTree::<22>::create(buffer_manager.clone(), graph_id)?;
        let label_to_from_edge = BPlusTree::<22>::create(buffer_manager.clone(), graph_id)?;
        let ext2id = BPlusTree::<16>::create(buffer_manager.clone(), graph_id)?;

        // Record root page IDs in Page 0
        {
            let mut data = catalog_root.write();
            write_u32(
                &mut *data,
                OFFSET_BPT_NODE_NAME,
                node_name.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_NAME_NODE,
                name_node.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_NODE_LABEL,
                node_label.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_LABEL_NODE,
                label_node.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_NODE_KEY_VALUE,
                node_key_value.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_KEY_VALUE_NODE,
                key_value_node.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_EDGE_KEY_VALUE,
                edge_key_value.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_KEY_VALUE_EDGE,
                key_value_edge.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_EDGE_FROM_TO_LABEL,
                edge_from_to_label.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_FROM_TO_LABEL_EDGE,
                from_to_label_edge.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_TO_LABEL_FROM_EDGE,
                to_label_from_edge.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_LABEL_FROM_TO_EDGE,
                label_from_to_edge.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_LABEL_TO_FROM_EDGE,
                label_to_from_edge.root_page_id.page_number,
            );
            write_u32(
                &mut *data,
                OFFSET_BPT_EXT2ID,
                ext2id.root_page_id.page_number,
            );

            write_u32(&mut *data, OFFSET_FIRST_STR_PAGE, 0);
            write_u32(&mut *data, OFFSET_LAST_STR_PAGE, 0);
            write_u32(&mut *data, OFFSET_GC_PAGE, 0);

            write_u64(&mut *data, OFFSET_NODE_COUNT, 0);
            write_u64(&mut *data, OFFSET_EDGE_COUNT, 0);
            write_u64(&mut *data, OFFSET_NODE_LABEL_COUNT, 0);
            write_u64(&mut *data, OFFSET_NODE_KEY_COUNT, 0);
            write_u64(&mut *data, OFFSET_EDGE_KEY_COUNT, 0);
            write_u64(&mut *data, OFFSET_DELETED_NODES, 0);
            write_u64(&mut *data, OFFSET_DELETED_EDGES, 0);

            data[OFFSET_START_STATS] = 0; // StatType::PageEnd
            write_u32(&mut *data, OFFSET_NEXT_CATALOG_PAGE, 0);
        }

        let strings = Arc::new(StringManager::new(graph_id, buffer_manager.clone(), 0)?);

        Ok(Self {
            graph_id,
            buffer_manager,
            catalog_root,
            node_name,
            name_node,
            node_label,
            label_node,
            node_key_value,
            key_value_node,
            edge_key_value,
            key_value_edge,
            edge_from_to_label,
            from_to_label_edge,
            to_label_from_edge,
            label_from_to_edge,
            label_to_from_edge,
            ext2id,
            strings,
            stats: RwLock::new(CatalogStats::new()),
        })
    }

    /// Opens an existing graph catalog by reading Page 0 and restoring all structures.
    pub fn open(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        let catalog_root = buffer_manager.get_page(PageId::new(graph_id, 0))?;

        // Validate magic number
        {
            let data = catalog_root.read();
            if data[0..8] != MAGIC_NUMBER {
                return Err(DatabaseError::CorruptedDatabase(
                    std::path::PathBuf::from(format!("graph_{}", graph_id)),
                    "Invalid magic number in Page 0".into(),
                ));
            }
        }

        let (
            bpt_nn,
            bpt_nm,
            bpt_nl,
            bpt_ln,
            bpt_nkv,
            bpt_kvn,
            bpt_ekv,
            bpt_kve,
            bpt_eftl,
            bpt_ftle,
            bpt_tlfe,
            bpt_lfte,
            bpt_ltfe,
            bpt_ext,
            last_str_page,
        ) = {
            let data = catalog_root.read();
            (
                read_u32(&*data, OFFSET_BPT_NODE_NAME),
                read_u32(&*data, OFFSET_BPT_NAME_NODE),
                read_u32(&*data, OFFSET_BPT_NODE_LABEL),
                read_u32(&*data, OFFSET_BPT_LABEL_NODE),
                read_u32(&*data, OFFSET_BPT_NODE_KEY_VALUE),
                read_u32(&*data, OFFSET_BPT_KEY_VALUE_NODE),
                read_u32(&*data, OFFSET_BPT_EDGE_KEY_VALUE),
                read_u32(&*data, OFFSET_BPT_KEY_VALUE_EDGE),
                read_u32(&*data, OFFSET_BPT_EDGE_FROM_TO_LABEL),
                read_u32(&*data, OFFSET_BPT_FROM_TO_LABEL_EDGE),
                read_u32(&*data, OFFSET_BPT_TO_LABEL_FROM_EDGE),
                read_u32(&*data, OFFSET_BPT_LABEL_FROM_TO_EDGE),
                read_u32(&*data, OFFSET_BPT_LABEL_TO_FROM_EDGE),
                read_u32(&*data, OFFSET_BPT_EXT2ID),
                read_u32(&*data, OFFSET_LAST_STR_PAGE),
            )
        };

        let node_name =
            BPlusTree::<15>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_nn));
        let name_node =
            BPlusTree::<15>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_nm));
        let node_label =
            BPlusTree::<10>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_nl));
        let label_node =
            BPlusTree::<10>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_ln));
        let node_key_value =
            BPlusTree::<19>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_nkv));
        let key_value_node =
            BPlusTree::<19>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_kvn));
        let edge_key_value =
            BPlusTree::<19>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_ekv));
        let key_value_edge =
            BPlusTree::<19>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_kve));
        let edge_from_to_label =
            BPlusTree::<22>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_eftl));
        let from_to_label_edge =
            BPlusTree::<22>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_ftle));
        let to_label_from_edge =
            BPlusTree::<22>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_tlfe));
        let label_from_to_edge =
            BPlusTree::<22>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_lfte));
        let label_to_from_edge =
            BPlusTree::<22>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_ltfe));
        let ext2id = BPlusTree::<16>::open(buffer_manager.clone(), PageId::new(graph_id, bpt_ext));

        let strings = Arc::new(StringManager::new(
            graph_id,
            buffer_manager.clone(),
            last_str_page,
        )?);
        let stats = CatalogStats::load_from_pages(graph_id, &catalog_root, &buffer_manager)?;

        Ok(Self {
            graph_id,
            buffer_manager,
            catalog_root,
            node_name,
            name_node,
            node_label,
            label_node,
            node_key_value,
            key_value_node,
            edge_key_value,
            key_value_edge,
            edge_from_to_label,
            from_to_label_edge,
            to_label_from_edge,
            label_from_to_edge,
            label_to_from_edge,
            ext2id,
            strings,
            stats: RwLock::new(stats),
        })
    }

    /// Looks up a LabelId by name. Returns an invalid LabelId if not found.
    pub fn get_label_id(&self, label: &str) -> LabelId {
        let stats = self.stats.read().unwrap();
        if let Some(info) = stats.labels.get(label) {
            LabelId::new(info.id, self.graph_id)
        } else {
            LabelId::new(LabelId::INVALID, self.graph_id)
        }
    }

    /// Resolves a LabelId back to its string name using in-memory catalog metadata.
    pub fn get_label_name(&self, label_id: LabelId) -> Option<String> {
        if !label_id.is_valid() {
            return None;
        }
        let stats = self.stats.read().unwrap();
        stats
            .labels_vec
            .get(label_id.id as usize)
            .filter(|s| !s.is_empty())
            .cloned()
    }

    /// Looks up a LabelId, or registers it if it doesn't exist yet.
    pub fn get_or_create_label_id(&self, label: &str) -> Result<LabelId> {
        {
            let stats = self.stats.read().unwrap();
            if let Some(info) = stats.labels.get(label) {
                return Ok(LabelId::new(info.id, self.graph_id));
            }
        }

        let mut stats = self.stats.write().unwrap();
        if let Some(info) = stats.labels.get(label) {
            return Ok(LabelId::new(info.id, self.graph_id));
        }

        let id = stats.labels.len() as u32;
        let info = StatInfo {
            node_count: 0,
            edge_count: 0,
            id,
        };

        stats.labels.insert(label.to_string(), info);
        if stats.labels_vec.len() <= id as usize {
            stats.labels_vec.resize(id as usize + 1, String::new());
        }
        stats.labels_vec[id as usize] = label.to_string();

        stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        Ok(LabelId::new(id, self.graph_id))
    }

    /// Looks up a KeyId by name. Returns an invalid KeyId if not found.
    pub fn get_key_id(&self, key: &str) -> KeyId {
        let stats = self.stats.read().unwrap();
        if let Some(info) = stats.keys.get(key) {
            KeyId::new(info.id, self.graph_id)
        } else {
            KeyId::new(KeyId::INVALID, self.graph_id)
        }
    }

    /// Resolves a KeyId back to its string name using in-memory catalog metadata.
    pub fn get_key_name(&self, key_id: KeyId) -> Option<String> {
        if !key_id.is_valid() {
            return None;
        }
        let stats = self.stats.read().unwrap();
        stats
            .keys_vec
            .get(key_id.id as usize)
            .filter(|s| !s.is_empty())
            .cloned()
    }

    /// Looks up a KeyId, or registers it if it doesn't exist yet.
    pub fn get_or_create_key_id(&self, key: &str) -> Result<KeyId> {
        {
            let stats = self.stats.read().unwrap();
            if let Some(info) = stats.keys.get(key) {
                return Ok(KeyId::new(info.id, self.graph_id));
            }
        }

        let mut stats = self.stats.write().unwrap();
        if let Some(info) = stats.keys.get(key) {
            return Ok(KeyId::new(info.id, self.graph_id));
        }

        let id = stats.keys.len() as u32;
        let info = StatInfo {
            node_count: 0,
            edge_count: 0,
            id,
        };

        stats.keys.insert(key.to_string(), info);
        if stats.keys_vec.len() <= id as usize {
            stats.keys_vec.resize(id as usize + 1, String::new());
        }
        stats.keys_vec[id as usize] = key.to_string();

        stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        Ok(KeyId::new(id, self.graph_id))
    }

    pub fn node_count_estimation(&self) -> u64 {
        self.stats.read().unwrap().node_count
    }

    pub fn edge_count_estimation(&self) -> u64 {
        self.stats.read().unwrap().edge_count
    }

    pub fn node_labels_count_estimation(&self) -> u64 {
        self.stats.read().unwrap().node_label_count
    }

    pub fn nodes_with_label_count(&self, label_id: LabelId) -> u64 {
        let stats = self.stats.read().unwrap();
        stats
            .labels_vec
            .get(label_id.id as usize)
            .and_then(|name| stats.labels.get(name))
            .map_or(0, |info| info.node_count)
    }

    pub fn edges_with_label_count(&self, label_id: LabelId) -> u64 {
        let stats = self.stats.read().unwrap();
        stats
            .labels_vec
            .get(label_id.id as usize)
            .and_then(|name| stats.labels.get(name))
            .map_or(0, |info| info.edge_count)
    }

    pub fn nodes_with_key_count(&self, key_id: KeyId) -> u64 {
        let stats = self.stats.read().unwrap();
        stats
            .keys_vec
            .get(key_id.id as usize)
            .and_then(|name| stats.keys.get(name))
            .map_or(0, |info| info.node_count)
    }

    pub fn edges_with_key_count(&self, key_id: KeyId) -> u64 {
        let stats = self.stats.read().unwrap();
        stats
            .keys_vec
            .get(key_id.id as usize)
            .and_then(|name| stats.keys.get(name))
            .map_or(0, |info| info.edge_count)
    }

    // ==================== Secondary Index Registry ====================

    /// Persists the current in-memory catalog statistics, dictionaries, and secondary index
    /// metadata to Page 0 and continuation pages.
    pub fn save_stats(&self) -> Result<()> {
        let stats = self.stats.read().unwrap();
        stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)
    }

    /// Registers a named secondary index in the catalog and persists metadata to disk.
    /// If `meta.id == 0`, an auto-incrementing ID is assigned.
    pub fn register_secondary_index(
        &self,
        mut meta: SecondaryIndexMeta,
    ) -> Result<SecondaryIndexMeta> {
        let mut stats = self.stats.write().unwrap();
        if stats.secondary_indexes.contains_key(&meta.name) {
            return Err(DatabaseError::DuplicateIndex(meta.name));
        }
        if meta.id == 0 {
            meta.id = stats.next_index_id;
            stats.next_index_id = stats.next_index_id.saturating_add(1);
        } else {
            stats.next_index_id = stats.next_index_id.max(meta.id.saturating_add(1));
        }
        stats
            .secondary_indexes
            .insert(meta.name.clone(), meta.clone());
        stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        Ok(meta)
    }

    /// Looks up a registered secondary index by name.
    pub fn get_secondary_index(&self, name: &str) -> Option<SecondaryIndexMeta> {
        let stats = self.stats.read().unwrap();
        stats.secondary_indexes.get(name).cloned()
    }

    /// Lists all registered secondary indexes sorted by ID.
    pub fn list_secondary_indexes(&self) -> Vec<SecondaryIndexMeta> {
        let stats = self.stats.read().unwrap();
        let mut out: Vec<SecondaryIndexMeta> = stats.secondary_indexes.values().cloned().collect();
        out.sort_by_key(|m| m.id);
        out
    }

    /// Updates an existing secondary index descriptor (e.g. root/aux page or config) and persists it.
    /// Returns `Ok(true)` if the index existed and was updated, or `Ok(false)` if not found.
    pub fn update_secondary_index(&self, meta: SecondaryIndexMeta) -> Result<bool> {
        let mut stats = self.stats.write().unwrap();
        if !stats.secondary_indexes.contains_key(&meta.name) {
            return Ok(false);
        }
        stats.next_index_id = stats.next_index_id.max(meta.id.saturating_add(1));
        stats.secondary_indexes.insert(meta.name.clone(), meta);
        stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        Ok(true)
    }

    /// Removes a secondary index from the catalog registry and persists the update.
    pub fn unregister_secondary_index(&self, name: &str) -> Result<Option<SecondaryIndexMeta>> {
        let mut stats = self.stats.write().unwrap();
        let removed = stats.secondary_indexes.remove(name);
        if removed.is_some() {
            stats.save_to_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        }
        Ok(removed)
    }

    /// Stores a byte blob externally and returns its 64-bit file offset.
    pub fn put_ext_bytes(&self, bytes: &[u8]) -> Result<u64> {
        self.strings
            .put_bytes(bytes, &self.ext2id, &self.catalog_root)
    }

    /// Reads an external byte blob from its file offset.
    pub fn get_ext_bytes(&self, offset: u64) -> Result<Vec<u8>> {
        self.strings.get_bytes(offset)
    }

    /// Gets the external offset for an existing byte blob if present.
    pub fn get_ext_bytes_offset(&self, bytes: &[u8]) -> Result<Option<u64>> {
        self.strings.find_bytes_offset(bytes, &self.ext2id)
    }

    /// Stores a string externally and returns its 64-bit file offset.
    pub fn put_ext_str(&self, s: &str) -> Result<u64> {
        self.strings.put_string(s, &self.ext2id, &self.catalog_root)
    }

    /// Reads an external string from its file offset.
    pub fn get_ext_str(&self, offset: u64) -> Result<String> {
        self.strings.get_string(offset)
    }

    /// Gets the external string offset for an existing string if present.
    pub fn get_ext_str_offset(&self, s: &str) -> Result<Option<u64>> {
        self.strings.find_string_offset(s, &self.ext2id)
    }

    /// Looks up a NodeId by its typed `NodeName` from the `name_node` index.
    pub fn get_node_by_name(&self, name: &NodeName) -> Result<Option<NodeId>> {
        let Some(name_val_rec) = name.to_lookup_record(|b| self.get_ext_bytes_offset(b))? else {
            return Ok(None);
        };

        // name_node: Record<15> -> Value (9B) + NodeId (6B)
        let mut min_rec = [0u8; 15];
        min_rec[0..9].copy_from_slice(name_val_rec.as_bytes());
        let mut max_rec = [0u8; 15];
        max_rec[0..9].copy_from_slice(name_val_rec.as_bytes());
        max_rec[9..15].fill(0xFF);

        let mut iter = self
            .name_node
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        if let Some(record_res) = iter.next() {
            let record = record_res?;
            let mut b6 = [0u8; 6];
            b6.copy_from_slice(&record[9..15]);
            return Ok(Some(NodeId::from_6_bytes(&b6, self.graph_id)));
        }

        Ok(None)
    }

    /// Looks up a NodeId by its string name from the `name_node` index.
    pub fn get_node(&self, node_name: &str) -> Result<Option<NodeId>> {
        self.get_node_by_name(&NodeName::String(node_name.to_string()))
    }

    /// Looks up a NodeId by its uint64 node name (`_n<id>`) from the `name_node` index.
    pub fn get_node_by_uint64(&self, id: u64) -> Result<Option<NodeId>> {
        self.get_node_by_name(&NodeName::Uint64(id))
    }

    /// Looks up a NodeId by its HEX node name (`0x...`) from the `name_node` index.
    pub fn get_node_by_hex(&self, hex_str: &str) -> Result<Option<NodeId>> {
        let name = NodeName::hex_from_str(hex_str)?;
        self.get_node_by_name(&name)
    }

    /// Looks up a NodeId by its UUID node name (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`) from the `name_node` index.
    pub fn get_node_by_uuid(&self, uuid_str: &str) -> Result<Option<NodeId>> {
        let name = NodeName::uuid_from_str(uuid_str)?;
        self.get_node_by_name(&name)
    }

    /// Looks up a node's typed `NodeName` by its NodeId from the `node_name` index.
    pub fn get_node_name_typed(&self, node_id: NodeId) -> Result<Option<NodeName>> {
        let node_bytes = node_id.to_6_bytes();

        // node_name: Record<15> -> NodeId (6B) + Value (9B)
        let mut min_rec = [0u8; 15];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 15];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..15].fill(0xFF);

        let mut iter = self
            .node_name
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        if let Some(record_res) = iter.next() {
            let record = record_res?;
            let mut val_bytes = [0u8; 9];
            val_bytes.copy_from_slice(&record[6..15]);
            let name = NodeName::from_record(&Record::new(val_bytes), |offset| {
                self.get_ext_bytes(offset)
            })?;
            return Ok(Some(name));
        }

        Ok(None)
    }

    /// Looks up a node's name by its NodeId from the `node_name` index.
    pub fn get_node_name(&self, node_id: NodeId) -> Result<Option<Value>> {
        let node_bytes = node_id.to_6_bytes();

        // node_name: Record<15> -> NodeId (6B) + Value (9B)
        let mut min_rec = [0u8; 15];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 15];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..15].fill(0xFF);

        let mut iter = self
            .node_name
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        if let Some(record_res) = iter.next() {
            let record = record_res?;
            let mut val_bytes = [0u8; 9];
            val_bytes.copy_from_slice(&record[6..15]);
            let val = Value::from_record(&Record::new(val_bytes), |offset| {
                self.get_ext_bytes(offset)
            })?;
            return Ok(Some(val));
        }

        Ok(None)
    }

    /// Looks up all label names associated with a node from the `node_label` index, sorted alphabetically.
    pub fn get_node_labels(&self, node_id: NodeId) -> Result<Vec<String>> {
        let node_bytes = node_id.to_6_bytes();

        // node_label: Record<10> -> NodeId (6B) + LabelId (4B)
        let mut min_rec = [0u8; 10];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 10];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..10].fill(0xFF);

        let mut labels = Vec::new();
        let mut iter = self
            .node_label
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        for record_res in &mut iter {
            let record = record_res?;
            let mut l_bytes = [0u8; 4];
            l_bytes.copy_from_slice(&record[6..10]);
            let label_id = LabelId::from_4_bytes(&l_bytes, self.graph_id);
            if let Some(name) = self.get_label_name(label_id) {
                labels.push(name);
            }
        }
        labels.sort();
        Ok(labels)
    }

    /// Looks up the label name associated with an edge from the `edge_from_to_label` index.
    pub fn get_edge_label(&self, edge_id: EdgeId) -> Result<Option<String>> {
        let edge_bytes = edge_id.to_6_bytes();

        // edge_from_to_label: Record<22> -> EdgeId (6B) + From (6B) + To (6B) + LabelId (4B)
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&edge_bytes);
        let mut max_rec = [0u8; 22];
        max_rec[0..6].copy_from_slice(&edge_bytes);
        max_rec[6..22].fill(0xFF);

        let mut iter = self
            .edge_from_to_label
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        if let Some(record_res) = iter.next() {
            let record = record_res?;
            let mut l_bytes = [0u8; 4];
            l_bytes.copy_from_slice(&record[18..22]);
            let label_id = LabelId::from_4_bytes(&l_bytes, self.graph_id);
            return Ok(self.get_label_name(label_id));
        }

        Ok(None)
    }

    /// Looks up all properties associated with a node from the `node_key_value` index.
    pub fn get_node_properties(&self, node_id: NodeId) -> Result<BTreeMap<String, Value>> {
        let node_bytes = node_id.to_6_bytes();

        // node_key_value: Record<19> -> NodeId (6B) + KeyId (4B) + Value (9B)
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0u8; 19];
        max_rec[0..6].copy_from_slice(&node_bytes);
        max_rec[6..19].fill(0xFF);

        let mut props = BTreeMap::new();
        let mut iter = self
            .node_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        for record_res in &mut iter {
            let record = record_res?;
            let mut k_bytes = [0u8; 4];
            k_bytes.copy_from_slice(&record[6..10]);
            let key_id = KeyId::from_4_bytes(&k_bytes, self.graph_id);
            if let Some(key_name) = self.get_key_name(key_id) {
                let val_rec = Record::<9>::from_slice(&record[10..19]);
                let val = Value::from_record(&val_rec, |off| self.get_ext_bytes(off))?;
                props.insert(key_name, val);
            }
        }
        Ok(props)
    }

    /// Looks up all properties associated with an edge from the `edge_key_value` index.
    pub fn get_edge_properties(&self, edge_id: EdgeId) -> Result<BTreeMap<String, Value>> {
        let edge_bytes = edge_id.to_6_bytes();

        // edge_key_value: Record<19> -> EdgeId (6B) + KeyId (4B) + Value (9B)
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&edge_bytes);
        let mut max_rec = [0u8; 19];
        max_rec[0..6].copy_from_slice(&edge_bytes);
        max_rec[6..19].fill(0xFF);

        let mut props = BTreeMap::new();
        let mut iter = self
            .edge_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
        for record_res in &mut iter {
            let record = record_res?;
            let mut k_bytes = [0u8; 4];
            k_bytes.copy_from_slice(&record[6..10]);
            let key_id = KeyId::from_4_bytes(&k_bytes, self.graph_id);
            if let Some(key_name) = self.get_key_name(key_id) {
                let val_rec = Record::<9>::from_slice(&record[10..19]);
                let val = Value::from_record(&val_rec, |off| self.get_ext_bytes(off))?;
                props.insert(key_name, val);
            }
        }
        Ok(props)
    }

    // ==================== High-Level Graph Mutation Helpers ====================

    /// Associates a name/value with a node in `node_name` and `name_node`.
    pub fn insert_node_name(&self, node_id: NodeId, value: &Value) -> Result<()> {
        let val_rec = value.to_record(|b| self.put_ext_bytes(b))?;
        self.insert_node_name_record(node_id, val_rec)
    }

    /// Associates a typed `NodeName` with a node in `node_name` and `name_node`.
    pub fn insert_node_name_typed(&self, node_id: NodeId, name: &NodeName) -> Result<()> {
        let val_rec = name.to_record(|b| self.put_ext_bytes(b))?;
        self.insert_node_name_record(node_id, val_rec)
    }

    fn insert_node_name_record(&self, node_id: NodeId, val_rec: Record<9>) -> Result<()> {
        let node_bytes = node_id.to_6_bytes();

        // 1. node_name: Record<15> -> NodeID (6B) + Value (9B)
        let mut nn = [0u8; 15];
        nn[0..6].copy_from_slice(&node_bytes);
        nn[6..15].copy_from_slice(val_rec.as_bytes());
        self.node_name.insert(&Record::new(nn))?;

        // 2. name_node: Record<15> -> Value (9B) + NodeID (6B)
        let mut nm = [0u8; 15];
        nm[0..9].copy_from_slice(val_rec.as_bytes());
        nm[9..15].copy_from_slice(&node_bytes);
        self.name_node.insert(&Record::new(nm))?;

        Ok(())
    }

    /// Associates a label with a node in `node_label` and `label_node`.
    pub fn insert_node_label(&self, node_id: NodeId, label_id: LabelId) -> Result<()> {
        let node_bytes = node_id.to_6_bytes();
        let label_bytes = label_id.to_4_bytes();

        // 1. node_label: Record<10> -> NodeID (6B) + LabelID (4B)
        let mut nl = [0u8; 10];
        nl[0..6].copy_from_slice(&node_bytes);
        nl[6..10].copy_from_slice(&label_bytes);
        self.node_label.insert(&Record::new(nl))?;

        // 2. label_node: Record<10> -> LabelID (4B) + NodeID (6B)
        let mut ln = [0u8; 10];
        ln[0..4].copy_from_slice(&label_bytes);
        ln[4..10].copy_from_slice(&node_bytes);
        self.label_node.insert(&Record::new(ln))?;

        Ok(())
    }

    /// Inserts an edge into all 5 directional edge indices.
    pub fn insert_edge(
        &self,
        edge_id: EdgeId,
        from: NodeId,
        to: NodeId,
        label_id: LabelId,
    ) -> Result<()> {
        let e_bytes = edge_id.to_6_bytes();
        let from_bytes = from.to_6_bytes();
        let to_bytes = to.to_6_bytes();
        let l_bytes = label_id.to_4_bytes();

        // 1. edge_from_to_label (22B): Edge (6) + From (6) + To (6) + Label (4)
        let mut eftl = [0u8; 22];
        eftl[0..6].copy_from_slice(&e_bytes);
        eftl[6..12].copy_from_slice(&from_bytes);
        eftl[12..18].copy_from_slice(&to_bytes);
        eftl[18..22].copy_from_slice(&l_bytes);
        self.edge_from_to_label.insert(&Record::new(eftl))?;

        // 2. from_to_label_edge (22B): From (6) + To (6) + Label (4) + Edge (6)
        let mut ftle = [0u8; 22];
        ftle[0..6].copy_from_slice(&from_bytes);
        ftle[6..12].copy_from_slice(&to_bytes);
        ftle[12..16].copy_from_slice(&l_bytes);
        ftle[16..22].copy_from_slice(&e_bytes);
        self.from_to_label_edge.insert(&Record::new(ftle))?;

        // 3. to_label_from_edge (22B): To (6) + Label (4) + From (6) + Edge (6)
        let mut tlfe = [0u8; 22];
        tlfe[0..6].copy_from_slice(&to_bytes);
        tlfe[6..10].copy_from_slice(&l_bytes);
        tlfe[10..16].copy_from_slice(&from_bytes);
        tlfe[16..22].copy_from_slice(&e_bytes);
        self.to_label_from_edge.insert(&Record::new(tlfe))?;

        // 4. label_from_to_edge (22B): Label (4) + From (6) + To (6) + Edge (6)
        let mut lfte = [0u8; 22];
        lfte[0..4].copy_from_slice(&l_bytes);
        lfte[4..10].copy_from_slice(&from_bytes);
        lfte[10..16].copy_from_slice(&to_bytes);
        lfte[16..22].copy_from_slice(&e_bytes);
        self.label_from_to_edge.insert(&Record::new(lfte))?;

        // 5. label_to_from_edge (22B): Label (4) + To (6) + From (6) + Edge (6)
        let mut ltfe = [0u8; 22];
        ltfe[0..4].copy_from_slice(&l_bytes);
        ltfe[4..10].copy_from_slice(&to_bytes);
        ltfe[10..16].copy_from_slice(&from_bytes);
        ltfe[16..22].copy_from_slice(&e_bytes);
        self.label_to_from_edge.insert(&Record::new(ltfe))?;

        Ok(())
    }

    /// Associates a property key-value with a node in `node_key_value` and `key_value_node`.
    pub fn insert_node_property(
        &self,
        node_id: NodeId,
        key_id: KeyId,
        value: &Value,
    ) -> Result<()> {
        let val_rec = value.to_record(|b| self.put_ext_bytes(b))?;
        let node_bytes = node_id.to_6_bytes();
        let key_bytes = key_id.to_4_bytes();

        // 1. node_key_value: Record<19> -> NodeID (6B) + KeyID (4B) + Value (9B)
        let mut nkv = [0u8; 19];
        nkv[0..6].copy_from_slice(&node_bytes);
        nkv[6..10].copy_from_slice(&key_bytes);
        nkv[10..19].copy_from_slice(val_rec.as_bytes());
        self.node_key_value.insert(&Record::new(nkv))?;

        // 2. key_value_node: Record<19> -> KeyID (4B) + Value (9B) + NodeID (6B)
        let mut kvn = [0u8; 19];
        kvn[0..4].copy_from_slice(&key_bytes);
        kvn[4..13].copy_from_slice(val_rec.as_bytes());
        kvn[13..19].copy_from_slice(&node_bytes);
        self.key_value_node.insert(&Record::new(kvn))?;

        Ok(())
    }

    /// Associates a property key-value with an edge in `edge_key_value` and `key_value_edge`.
    pub fn insert_edge_property(
        &self,
        edge_id: EdgeId,
        key_id: KeyId,
        value: &Value,
    ) -> Result<()> {
        let val_rec = value.to_record(|b| self.put_ext_bytes(b))?;
        let edge_bytes = edge_id.to_6_bytes();
        let key_bytes = key_id.to_4_bytes();

        // 1. edge_key_value: Record<19> -> EdgeID (6B) + KeyID (4B) + Value (9B)
        let mut ekv = [0u8; 19];
        ekv[0..6].copy_from_slice(&edge_bytes);
        ekv[6..10].copy_from_slice(&key_bytes);
        ekv[10..19].copy_from_slice(val_rec.as_bytes());
        self.edge_key_value.insert(&Record::new(ekv))?;

        // 2. key_value_edge: Record<19> -> KeyID (4B) + Value (9B) + EdgeID (6B)
        let mut kve = [0u8; 19];
        kve[0..4].copy_from_slice(&key_bytes);
        kve[4..13].copy_from_slice(val_rec.as_bytes());
        kve[13..19].copy_from_slice(&edge_bytes);
        self.key_value_edge.insert(&Record::new(kve))?;

        Ok(())
    }
}
