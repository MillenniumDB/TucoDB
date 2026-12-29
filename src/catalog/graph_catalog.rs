use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};

use crate::catalog::csr_cache::CsrCache;
use crate::catalog::header::*;
use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
use crate::catalog::index_hook::{MutationEvent, SecondaryIndex};
use crate::catalog::node_name::NodeName;
use crate::catalog::page_allocator::PageAllocator;
use crate::catalog::stats::{
    CatalogStats, IndexKind, IndexTarget, SecondaryIndexMeta, StatInfo, TensorTypeMeta,
    check_name_len,
};
use crate::catalog::strings::StringManager;
use crate::catalog::tensor::{Tensor, TensorType};
use crate::catalog::value::{Value, ValueDiskType};
use crate::error::{DatabaseError, Result};
use crate::storage::bplus_tree::{BPlusTree, Record};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::lock::{read_recover, write_recover};
use crate::storage::page::{PageGuard, PageId};
use crate::storage::sparse_search::{
    Bm25BuildSummary, Bm25Config, Bm25Index, Bm25IndexHook, Bm25SearchHit, EntityFilter,
};
use crate::storage::tensor_store::{TensorStore, TensorStoreManager};
use crate::storage::text_search::{
    SearchType, TextIndex, TextIndexBuildSummary, TextIndexConfig, TextIndexHook, TextSearchHit,
};

/// Outcome of setting a node or edge property.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertyChange {
    pub changed: bool,
    pub old_value: Option<Value>,
    pub removed: bool,
}

/// Outcome of deleting an edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteEdgeOutcome {
    pub deleted: bool,
    pub properties_removed: u64,
}

/// Outcome of deleting a node (optionally with cascading `DETACH DELETE`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeleteNodeOutcome {
    pub deleted: bool,
    pub edges_deleted: u64,
    /// Raw IDs of the incident edges removed by a `detach` delete.
    pub deleted_edge_ids: Vec<u64>,
    pub labels_removed: u64,
    pub properties_removed: u64,
}

/// Manages a single graph database catalog, holding its 14 predefined B+Trees,
/// string collection, free-page allocator, label/key dictionaries, and secondary index hooks.
pub struct GraphCatalog {
    pub graph_id: u32,
    format_version: FormatVersion,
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

    pub page_allocator: Arc<PageAllocator>,
    pub strings: Arc<StringManager>,
    pub tensors: Arc<TensorStoreManager>,
    pub stats: RwLock<CatalogStats>,
    index_hooks: RwLock<Vec<Arc<dyn SecondaryIndex>>>,
    text_indexes: RwLock<HashMap<String, Arc<TextIndex>>>,
    bm25_indexes: RwLock<HashMap<String, Arc<Bm25Index>>>,
    /// Epoch-invalidated in-memory CSR adjacency cache for RPQ path traversals.
    pub csr_cache: CsrCache,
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
            CURRENT_FORMAT_VERSION.write_page0(&mut *data);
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

        let page_allocator = Arc::new(PageAllocator::new(graph_id, buffer_manager.clone()));
        let strings = Arc::new(StringManager::with_allocator(
            graph_id,
            buffer_manager.clone(),
            page_allocator.clone(),
        ));
        let read_only = buffer_manager.is_read_only(graph_id)?;
        let tensors = Arc::new(TensorStoreManager::new(
            buffer_manager.clone(),
            graph_id,
            read_only,
        ));
        buffer_manager.enable_catalog_free_list(graph_id);

        Ok(Self {
            graph_id,
            format_version: CURRENT_FORMAT_VERSION,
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
            page_allocator,
            strings,
            tensors,
            stats: RwLock::new(CatalogStats::new()),
            index_hooks: RwLock::new(Vec::new()),
            text_indexes: RwLock::new(HashMap::new()),
            bm25_indexes: RwLock::new(HashMap::new()),
            csr_cache: CsrCache::default(),
        })
    }

    /// Opens an existing graph catalog by reading Page 0 and restoring all structures.
    pub fn open(buffer_manager: Arc<BufferManager>, graph_id: u32) -> Result<Self> {
        let catalog_root = buffer_manager.get_page(PageId::new(graph_id, 0))?;
        let db_path = buffer_manager
            .graph_path(graph_id)
            .unwrap_or_else(|_| std::path::PathBuf::from(format!("graph_{}", graph_id)));

        // Validate magic number and on-disk format version
        let format_version = {
            let data = catalog_root.read();
            if data[0..8] != MAGIC_NUMBER {
                return Err(DatabaseError::CorruptedDatabase(
                    db_path,
                    "Invalid magic number in Page 0".into(),
                ));
            }
            let version = FormatVersion::from_page0(&*data);
            if !version.is_compatible_with(CURRENT_FORMAT_VERSION) {
                return Err(DatabaseError::IncompatibleFormatVersion {
                    path: db_path,
                    found: version,
                    supported: CURRENT_FORMAT_VERSION,
                });
            }
            version
        };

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

        let page_allocator = Arc::new(PageAllocator::new(graph_id, buffer_manager.clone()));
        let strings = Arc::new(StringManager::with_allocator(
            graph_id,
            buffer_manager.clone(),
            page_allocator.clone(),
        ));
        let stats = CatalogStats::load_from_pages(graph_id, &catalog_root, &buffer_manager)?;
        let read_only = buffer_manager.is_read_only(graph_id)?;
        let tensors = Arc::new(TensorStoreManager::new(
            buffer_manager.clone(),
            graph_id,
            read_only,
        ));
        tensors.sync_from_stats(&stats);
        buffer_manager.enable_catalog_free_list(graph_id);

        let catalog = Self {
            graph_id,
            format_version,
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
            page_allocator,
            strings,
            tensors,
            stats: RwLock::new(stats),
            index_hooks: RwLock::new(Vec::new()),
            text_indexes: RwLock::new(HashMap::new()),
            bm25_indexes: RwLock::new(HashMap::new()),
            csr_cache: CsrCache::default(),
        };
        catalog.sync_text_indexes_from_stats()?;
        catalog.sync_bm25_indexes_from_stats()?;
        Ok(catalog)
    }

    /// Returns the on-disk format version stored in Page 0 of this graph file.
    pub fn format_version(&self) -> FormatVersion {
        self.format_version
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

        check_name_len("Label", label).map_err(DatabaseError::SchemaError)?;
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

        stats.save_to_pages_with_allocator(
            self.graph_id,
            &self.catalog_root,
            &self.buffer_manager,
            &self.page_allocator,
        )?;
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

        check_name_len("Property key", key).map_err(DatabaseError::SchemaError)?;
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

        stats.save_to_pages_with_allocator(
            self.graph_id,
            &self.catalog_root,
            &self.buffer_manager,
            &self.page_allocator,
        )?;
        Ok(KeyId::new(id, self.graph_id))
    }

    pub fn node_count_estimation(&self) -> u64 {
        self.stats.read().unwrap().node_count
    }

    /// Strict exclusive upper bound on currently allocated `NodeId` values (`node_count + deleted_nodes`).
    /// Used by graph traversal operators (e.g. RPQ BFS) to size dense bitsets safely.
    pub fn node_id_upper_bound(&self) -> u64 {
        let stats = self.stats.read().unwrap();
        stats.node_count.saturating_add(stats.deleted_nodes)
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

    /// Returns all label IDs that appear on at least one edge in the graph, sorted by ID.
    pub fn edge_label_ids(&self) -> Vec<LabelId> {
        let stats = self.stats.read().unwrap();
        let mut ids: Vec<LabelId> = stats
            .labels
            .values()
            .filter(|info| info.edge_count > 0)
            .map(|info| LabelId::new(info.id, self.graph_id))
            .collect();
        ids.sort_unstable_by_key(|lid| lid.id);
        ids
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

    // ==================== Tensor Store Lifecycle & Helpers ====================

    /// Begins a write transaction on all open tensor stores.
    pub fn begin_tensor_tx(&self) {
        self.tensors.begin_tx();
    }

    /// Prepares tensor stores for commit: applies deferred frees (journaled page writes) and
    /// copies the store headers and free extent list into `self.stats` before `save_stats()`.
    pub fn prepare_tensor_commit(&self) -> Result<()> {
        let mut stats = self.stats.write().unwrap();
        self.tensors.prepare_commit(&mut stats)
    }

    /// Finalizes tensor store state after `.db` has atomically committed.
    pub fn finish_tensor_commit(&self) {
        self.tensors.finish_commit();
    }

    /// The tensor types stored under property `key_id`; empty if it has no tensors.
    pub fn tensor_types(&self, key_id: KeyId) -> Vec<TensorTypeMeta> {
        if !key_id.is_valid() {
            return Vec::new();
        }
        self.stats
            .read()
            .unwrap()
            .tensor_types
            .of_key(key_id.id)
            .copied()
            .collect()
    }

    /// Whether property `key` has ever stored a tensor (it can hold other values too).
    pub fn is_tensor_key(&self, key: &str) -> bool {
        let key_id = self.get_key_id(key);
        key_id.is_valid() && self.stats.read().unwrap().tensor_types.has_key(key_id.id)
    }

    /// Returns the open `TensorStore` of one type of `key_id` if any vectors exist for it.
    pub fn get_tensor_store(
        &self,
        key_id: KeyId,
        ty: TensorType,
        is_edge: bool,
    ) -> Result<Option<Arc<TensorStore>>> {
        if let Some(store) = self.tensors.get_store(key_id.id, ty, is_edge) {
            return Ok(Some(store));
        }
        let meta = self
            .stats
            .read()
            .unwrap()
            .tensor_types
            .get(key_id.id, ty)
            .copied();
        match meta {
            Some(meta) if meta.store(is_edge).next_slot > 0 => {
                Ok(Some(self.tensors.get_or_open_store(&meta, is_edge)?))
            }
            _ => Ok(None),
        }
    }

    /// How many nodes (or edges) hold a tensor of `meta`'s type under its key. Reads the
    /// store's directory, which holds an alive count per extent.
    pub fn tensor_count(&self, meta: &TensorTypeMeta, is_edge: bool) -> Result<u32> {
        if meta.store(is_edge).next_slot == 0 {
            return Ok(0);
        }
        let store = self.tensors.get_or_open_store(meta, is_edge)?;
        Ok(store
            .extents()
            .iter()
            .filter(|e| !e.is_released())
            .map(|e| e.alive)
            .sum())
    }

    /// The stores of `key_id` whose tensors have `dim` elements: at most one per datatype. These
    /// are the tensors that can be compared with one of that dimension.
    pub fn tensor_stores_of_dim(
        &self,
        key_id: KeyId,
        dim: usize,
        is_edge: bool,
    ) -> Result<Vec<Arc<TensorStore>>> {
        let mut stores = Vec::new();
        for meta in self.tensor_types(key_id) {
            if meta.ty.dim as usize == dim
                && let Some(store) = self.get_tensor_store(key_id, meta.ty, is_edge)?
            {
                stores.push(store);
            }
        }
        Ok(stores)
    }

    /// [`Self::get_tensor_store`] for a slot that a property record references.
    fn referenced_tensor_store(
        &self,
        key_id: KeyId,
        ty: TensorType,
        is_edge: bool,
    ) -> Result<Arc<TensorStore>> {
        self.get_tensor_store(key_id, ty, is_edge)?.ok_or_else(|| {
            DatabaseError::CorruptedDatabase(
                self.buffer_manager
                    .graph_path(self.graph_id)
                    .unwrap_or_default(),
                format!(
                    "Missing tensor store for key_id {} type {} (is_edge={})",
                    key_id.id, ty, is_edge
                ),
            )
        })
    }

    /// Decodes a 9-byte property value record belonging to `(key_id, is_edge)`,
    /// automatically loading tensor values from the tensor store of their type.
    pub fn decode_property_value(
        &self,
        key_id: KeyId,
        is_edge: bool,
        val_rec: &Record<9>,
    ) -> Result<Value> {
        if let Some((ty, slot_id)) = Value::decode_tensor_record(val_rec) {
            let store = self.referenced_tensor_store(key_id, ty, is_edge)?;
            return store.read_tensor(slot_id).map(Value::Tensor);
        }
        Value::from_record(val_rec, |off| self.get_ext_bytes(off))
    }

    /// Looks up where the tensor of `(entity_id, key_id, is_edge)` is stored, without reading it
    /// from disk. Slot IDs are only meaningful within their store, so both are returned together;
    /// the store's type can differ from one entity to the next.
    pub fn get_tensor_slot(
        &self,
        entity_id: u64,
        key_id: KeyId,
        is_edge: bool,
    ) -> Result<Option<(Arc<TensorStore>, u32)>> {
        if !key_id.is_valid() {
            return Ok(None);
        }
        let entity_bytes = NodeId::new(entity_id, self.graph_id).to_6_bytes();
        let key_bytes = key_id.to_4_bytes();
        let mut min = [0u8; 19];
        let mut max = [0xFFu8; 19];
        min[0..6].copy_from_slice(&entity_bytes);
        min[6..10].copy_from_slice(&key_bytes);
        max[0..6].copy_from_slice(&entity_bytes);
        max[6..10].copy_from_slice(&key_bytes);

        let tree = if is_edge {
            &self.edge_key_value
        } else {
            &self.node_key_value
        };
        let mut it = tree.get_range(&Record::new(min), &Record::new(max))?;
        if let Some(rec_res) = it.next() {
            let rec = rec_res?;
            let val_rec = Record::<9>::from_slice(&rec[10..19]);
            if let Some((ty, slot_id)) = Value::decode_tensor_record(&val_rec) {
                let store = self.referenced_tensor_store(key_id, ty, is_edge)?;
                return Ok(Some((store, slot_id)));
            }
        }
        Ok(None)
    }

    /// Encodes `value` into a 9-byte record, storing tensors in the store of their type.
    ///
    /// Tensors and other values can share a key: each record says which it is. Rules enforced:
    /// - A key can have tensors of several types (datatype and dimension), up to `MAX_TENSOR_TYPES`.
    /// - `NaN` / `±Inf` elements and out-of-range dimensions (`< 2` or `> 65536`) are rejected.
    fn encode_property_value_for_key(
        &self,
        key: &str,
        key_id: KeyId,
        entity_id: u64,
        is_edge: bool,
        value: &Value,
    ) -> Result<Record<9>> {
        if let Value::Tensor(tensor) = value {
            let validated = tensor
                .as_slice()
                .validate()
                .map_err(DatabaseError::SchemaError)?;
            let ty = validated.tensor_type();

            let meta = {
                let mut stats = self.stats.write().unwrap();
                stats
                    .tensor_types
                    .find_or_add(key_id.id, ty)
                    .map_err(|msg| {
                        DatabaseError::SchemaError(format!("Property key '{}': {}", key, msg))
                    })?
            };

            let store = self.tensors.get_or_open_store(&meta, is_edge)?;
            let (slot_id, h32) = store.put_tensor(entity_id, &validated)?;
            {
                let mut stats = self.stats.write().unwrap();
                self.tensors.sync_headers_to_stats(&mut stats);
            }
            Ok(Value::encode_tensor(ty, h32, slot_id))
        } else {
            value.to_record(|b| self.put_ext_bytes(b))
        }
    }

    fn free_tensor_record_if_any(
        &self,
        key_id: KeyId,
        is_edge: bool,
        val_rec: &Record<9>,
    ) -> Result<()> {
        if let Some((ty, slot_id)) = Value::decode_tensor_record(val_rec)
            && let Some(store) = self.get_tensor_store(key_id, ty, is_edge)?
        {
            store.free_slot(slot_id)?;
            let mut stats = self.stats.write().unwrap();
            self.tensors.sync_headers_to_stats(&mut stats);
        }
        Ok(())
    }

    /// Finds all entity IDs (`NodeId.id` or `EdgeId.id`) whose property `key_id` equals `target`
    /// tensor value, using the hash prefix in `key_value_node` / `key_value_edge` followed
    /// by exact element-wise verification against the stored vector.
    pub fn find_entities_with_tensor_property(
        &self,
        key_id: KeyId,
        is_edge: bool,
        target: &Tensor,
    ) -> Result<Vec<u64>> {
        let (ty, h32) = (target.tensor_type(), target.as_slice().hash32());
        let Some(store) = self.get_tensor_store(key_id, ty, is_edge)? else {
            return Ok(Vec::new());
        };

        // Everything before the slot ID is determined by the tensor (see `encode_tensor`).
        let key_bytes = key_id.to_4_bytes();
        let min_val = Value::encode_tensor(ty, h32, 0);
        let mut min_rec = [0u8; 19];
        min_rec[0..4].copy_from_slice(&key_bytes);
        min_rec[4..13].copy_from_slice(min_val.as_bytes());

        let mut max_rec = [0xFFu8; 19];
        max_rec[0..9].copy_from_slice(&min_rec[0..9]);

        let tree = if is_edge {
            &self.key_value_edge
        } else {
            &self.key_value_node
        };

        let mut out = Vec::new();
        for rec_res in tree.get_range(&Record::new(min_rec), &Record::new(max_rec))? {
            let rec = rec_res?;
            let val_rec = Record::<9>::from_slice(&rec[4..13]);
            if let Some((_, slot_id)) = Value::decode_tensor_record(&val_rec)
                && store.equals_slot(slot_id, target)?
            {
                let mut id_bytes = [0u8; 6];
                id_bytes.copy_from_slice(&rec[13..19]);
                out.push(NodeId::from_6_bytes(&id_bytes, self.graph_id).id);
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    // ==================== Secondary Index Registry ====================

    /// Persists the current in-memory catalog statistics, dictionaries, and secondary index
    /// metadata to Page 0 and continuation pages, recycling old continuation pages.
    pub fn save_stats(&self) -> Result<()> {
        let mut stats = self.stats.write().unwrap();
        self.tensors.sync_headers_to_stats(&mut stats);
        stats.save_to_pages_with_allocator(
            self.graph_id,
            &self.catalog_root,
            &self.buffer_manager,
            &self.page_allocator,
        )
    }

    /// Reloads in-memory catalog metadata (`CatalogStats`, `StringManager` write cursor,
    /// and tensor stores) from Page 0. Called automatically after rolling back a write tx.
    ///
    /// Runs after rollback, possibly while a panic unwinds, so locks whose state it replaces
    /// wholesale are taken with poison recovery instead of `unwrap`.
    pub fn reload_in_memory_state(&self) -> Result<()> {
        let fresh_stats =
            CatalogStats::load_from_pages(self.graph_id, &self.catalog_root, &self.buffer_manager)?;
        self.tensors.rollback_from_stats(&fresh_stats);
        *write_recover(&self.stats) = fresh_stats;
        self.strings.reload_from_catalog(&self.catalog_root)?;
        self.sync_text_indexes_from_stats()?;
        self.sync_bm25_indexes_from_stats()?;
        self.csr_cache.invalidate_and_clear();
        Ok(())
    }

    /// Synchronizes live `TextIndex` instances and their mutation hooks from `self.stats`.
    fn sync_text_indexes_from_stats(&self) -> Result<()> {
        let metas: Vec<SecondaryIndexMeta> = {
            let stats = read_recover(&self.stats);
            stats
                .secondary_indexes
                .values()
                .filter(|m| m.kind == IndexKind::TextTrie && m.root_page != 0 && m.aux_page != 0)
                .cloned()
                .collect()
        };

        let mut new_map: HashMap<String, Arc<TextIndex>> = HashMap::with_capacity(metas.len());
        let mut new_hooks: Vec<Arc<dyn SecondaryIndex>> = Vec::with_capacity(metas.len());
        for meta in metas {
            let idx = Arc::new(TextIndex::open_from_meta(
                self.buffer_manager.clone(),
                self.graph_id,
                &meta,
            )?);
            new_map.insert(meta.name.clone(), idx.clone());
            new_hooks.push(Arc::new(TextIndexHook::new(meta, idx)));
        }

        // Preserve any non-TextTrie (or user-attached dummy) hooks, replacing live TextTrie hooks
        let old_names: Vec<String> = {
            let mut map = write_recover(&self.text_indexes);
            let names: Vec<String> = map.keys().cloned().collect();
            *map = new_map;
            names
        };
        {
            let mut hooks = write_recover(&self.index_hooks);
            hooks.retain(|h| !old_names.contains(&h.meta().name));
            for hook in new_hooks {
                let name = hook.meta().name.clone();
                hooks.retain(|h| h.meta().name != name);
                hooks.push(hook);
            }
        }
        Ok(())
    }

    /// Creates, populates, registers, and attaches a persistent text search index on either
    /// node properties (`IndexTarget::NodeProperty`) or edge properties (`IndexTarget::EdgeProperty`).
    pub fn create_text_index(
        &self,
        name: &str,
        target: IndexTarget,
        property_key: &str,
        config: TextIndexConfig,
    ) -> Result<(SecondaryIndexMeta, TextIndexBuildSummary)> {
        if !matches!(
            target,
            IndexTarget::NodeProperty | IndexTarget::EdgeProperty
        ) {
            return Err(DatabaseError::QueryExecution(format!(
                "Text index target must be NodeProperty or EdgeProperty, got {}",
                target
            )));
        }
        if name.is_empty() || name == "*" {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid text index name: \"{}\"",
                name
            )));
        }
        if self.get_secondary_index(name).is_some() {
            return Err(DatabaseError::DuplicateIndex(name.to_string()));
        }

        let mut entries: Vec<(u64, String)> = Vec::new();
        let key_id = self.get_key_id(property_key);
        if key_id.is_valid() {
            let key_bytes = key_id.to_4_bytes();
            let mut min_rec = [0u8; 19];
            min_rec[0..4].copy_from_slice(&key_bytes);
            min_rec[4] = ValueDiskType::StrInl as u8;

            let mut max_rec = [0xFFu8; 19];
            max_rec[0..4].copy_from_slice(&key_bytes);
            max_rec[4] = ValueDiskType::StrExt as u8;

            let tree = match target {
                IndexTarget::NodeProperty => &self.key_value_node,
                IndexTarget::EdgeProperty => &self.key_value_edge,
                _ => unreachable!(),
            };

            for rec_res in tree.get_range(&Record::new(min_rec), &Record::new(max_rec))? {
                let rec = rec_res?;
                let val_rec = Record::<9>::from_slice(&rec[4..13]);
                if let Value::String(s) =
                    Value::from_record(&val_rec, |off| self.get_ext_bytes(off))?
                {
                    let mut id_bytes = [0u8; 6];
                    id_bytes.copy_from_slice(&rec[13..19]);
                    let entity_id = NodeId::from_6_bytes(&id_bytes, self.graph_id).id;
                    entries.push((entity_id, s.to_string()));
                }
            }
        }

        let (text_index, summary) = TextIndex::bulk_build(
            self.buffer_manager.clone(),
            self.graph_id,
            target,
            config,
            entries,
        )?;
        let text_index = Arc::new(text_index);

        let meta = SecondaryIndexMeta::new(name, IndexKind::TextTrie, target, property_key)
            .with_root_page(text_index.root_page())
            .with_aux_page(text_index.bpt_root_page())
            .with_config(config.encode());

        let registered = self.register_secondary_index(meta)?;
        {
            let mut map = self.text_indexes.write().unwrap();
            map.insert(registered.name.clone(), text_index.clone());
        }
        self.attach_index_hook(Arc::new(TextIndexHook::new(registered.clone(), text_index)));

        Ok((registered, summary))
    }

    /// Drops a named text search index, detaches its live mutation hook, unregisters its
    /// catalog descriptor, and reclaims all trie & B+Tree pages back to `OFFSET_GC_PAGE`.
    /// Returns `Ok(true)` if the index existed and was dropped, `Ok(false)` if not found.
    pub fn drop_text_index(&self, name: &str) -> Result<bool> {
        let Some(meta) = self.get_secondary_index(name) else {
            return Ok(false);
        };
        if meta.kind != IndexKind::TextTrie {
            return Err(DatabaseError::QueryExecution(format!(
                "Index \"{}\" is of kind {}, not TextTrie",
                name, meta.kind
            )));
        }

        let live_index = {
            let mut map = self.text_indexes.write().unwrap();
            map.remove(name)
        };
        self.detach_index_hook(name);
        self.unregister_secondary_index(name)?;

        if meta.root_page != 0 && meta.aux_page != 0 {
            let idx = match live_index {
                Some(i) => i,
                None => Arc::new(TextIndex::open_from_meta(
                    self.buffer_manager.clone(),
                    self.graph_id,
                    &meta,
                )?),
            };
            idx.free_all_pages(&self.page_allocator, &self.catalog_root)?;
        }

        Ok(true)
    }

    /// Looks up a live `TextIndex` and its catalog metadata by name.
    pub fn get_text_index(&self, name: &str) -> Option<(SecondaryIndexMeta, Arc<TextIndex>)> {
        let meta = self.get_secondary_index(name)?;
        if meta.kind != IndexKind::TextTrie {
            return None;
        }
        let idx = self.text_indexes.read().unwrap().get(name).cloned()?;
        Some((meta, idx))
    }

    /// Lists all live `TextIndex` descriptors and handles sorted by index ID.
    pub fn list_text_indexes(&self) -> Vec<(SecondaryIndexMeta, Arc<TextIndex>)> {
        let metas = self.list_secondary_indexes();
        let map = self.text_indexes.read().unwrap();
        metas
            .into_iter()
            .filter(|m| m.kind == IndexKind::TextTrie)
            .filter_map(|m| map.get(&m.name).cloned().map(|idx| (m, idx)))
            .collect()
    }

    /// Runs a text search against a named text index.
    pub fn search_text_index(
        &self,
        name: &str,
        query: &str,
        search_type: SearchType,
        max_errors: u8,
    ) -> Result<Vec<TextSearchHit>> {
        let (_, idx) = self.get_text_index(name).ok_or_else(|| {
            DatabaseError::QueryExecution(format!("Text index \"{}\" does not exist", name))
        })?;
        idx.search(query, search_type, max_errors)
    }

    /// Synchronizes live `Bm25Index` instances and their mutation hooks from `self.stats`.
    fn sync_bm25_indexes_from_stats(&self) -> Result<()> {
        let metas: Vec<SecondaryIndexMeta> = {
            let stats = read_recover(&self.stats);
            stats
                .secondary_indexes
                .values()
                .filter(|m| {
                    m.kind == IndexKind::Bm25
                        && m.root_page != 0
                        && Bm25Config::is_encoded_config(&m.config)
                })
                .cloned()
                .collect()
        };

        let mut new_map: HashMap<String, Arc<Bm25Index>> = HashMap::with_capacity(metas.len());
        let mut new_hooks: Vec<Arc<dyn SecondaryIndex>> = Vec::with_capacity(metas.len());
        for meta in metas {
            let idx = Arc::new(Bm25Index::open_from_meta(
                self.buffer_manager.clone(),
                self.graph_id,
                &meta,
            )?);
            new_map.insert(meta.name.clone(), idx.clone());
            new_hooks.push(Arc::new(Bm25IndexHook::new(meta, idx)));
        }

        let old_names: Vec<String> = {
            let mut map = write_recover(&self.bm25_indexes);
            let names: Vec<String> = map.keys().cloned().collect();
            *map = new_map;
            names
        };
        {
            let mut hooks = write_recover(&self.index_hooks);
            hooks.retain(|h| !old_names.contains(&h.meta().name));
            for hook in new_hooks {
                let name = hook.meta().name.clone();
                hooks.retain(|h| h.meta().name != name);
                hooks.push(hook);
            }
        }
        Ok(())
    }

    /// Creates, bulk-loads, registers, and attaches a persistent BM25 sparse index on either
    /// node properties (`IndexTarget::NodeProperty`) or edge properties (`IndexTarget::EdgeProperty`).
    pub fn create_bm25_index(
        &self,
        name: &str,
        target: IndexTarget,
        property_key: &str,
        config: Bm25Config,
    ) -> Result<(SecondaryIndexMeta, Bm25BuildSummary)> {
        if !matches!(
            target,
            IndexTarget::NodeProperty | IndexTarget::EdgeProperty
        ) {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index target must be NodeProperty or EdgeProperty, got {}",
                target
            )));
        }
        if name.is_empty() || name == "*" {
            return Err(DatabaseError::QueryExecution(format!(
                "Invalid BM25 index name: \"{}\"",
                name
            )));
        }
        config.validate()?;
        if self.get_secondary_index(name).is_some() {
            return Err(DatabaseError::DuplicateIndex(name.to_string()));
        }

        let mut entries: Vec<(u64, String)> = Vec::new();
        let key_id = self.get_key_id(property_key);
        if key_id.is_valid() {
            let key_bytes = key_id.to_4_bytes();
            let mut min_rec = [0u8; 19];
            min_rec[0..4].copy_from_slice(&key_bytes);
            min_rec[4] = ValueDiskType::StrInl as u8;

            let mut max_rec = [0xFFu8; 19];
            max_rec[0..4].copy_from_slice(&key_bytes);
            max_rec[4] = ValueDiskType::StrExt as u8;

            let tree = match target {
                IndexTarget::NodeProperty => &self.key_value_node,
                IndexTarget::EdgeProperty => &self.key_value_edge,
                _ => unreachable!(),
            };

            for rec_res in tree.get_range(&Record::new(min_rec), &Record::new(max_rec))? {
                let rec = rec_res?;
                let val_rec = Record::<9>::from_slice(&rec[4..13]);
                if let Value::String(s) =
                    Value::from_record(&val_rec, |off| self.get_ext_bytes(off))?
                {
                    let mut id_bytes = [0u8; 6];
                    id_bytes.copy_from_slice(&rec[13..19]);
                    let entity_id = NodeId::from_6_bytes(&id_bytes, self.graph_id).id;
                    entries.push((entity_id, s.to_string()));
                }
            }
        }

        let (bm25_index, summary) = Bm25Index::bulk_build(
            self.buffer_manager.clone(),
            self.graph_id,
            target,
            config,
            entries,
        )?;
        let bm25_index = Arc::new(bm25_index);

        let meta = SecondaryIndexMeta::new(name, IndexKind::Bm25, target, property_key)
            .with_root_page(bm25_index.root_page())
            .with_config(config.encode());

        let registered = self.register_secondary_index(meta)?;
        {
            let mut map = self.bm25_indexes.write().unwrap();
            map.insert(registered.name.clone(), bm25_index.clone());
        }
        self.attach_index_hook(Arc::new(Bm25IndexHook::new(registered.clone(), bm25_index)));

        Ok((registered, summary))
    }

    /// Drops a named BM25 index, detaches its live mutation hook, unregisters its catalog
    /// descriptor, and reclaims all header/trie/B+Tree pages back to `OFFSET_GC_PAGE`.
    pub fn drop_bm25_index(&self, name: &str) -> Result<bool> {
        let Some(meta) = self.get_secondary_index(name) else {
            return Ok(false);
        };
        if meta.kind != IndexKind::Bm25 {
            return Err(DatabaseError::QueryExecution(format!(
                "Index \"{}\" is of kind {}, not BM25",
                name, meta.kind
            )));
        }

        let live_index = {
            let mut map = self.bm25_indexes.write().unwrap();
            map.remove(name)
        };
        self.detach_index_hook(name);
        self.unregister_secondary_index(name)?;

        if meta.root_page != 0 {
            let idx = match live_index {
                Some(i) => i,
                None => Arc::new(Bm25Index::open_from_meta(
                    self.buffer_manager.clone(),
                    self.graph_id,
                    &meta,
                )?),
            };
            idx.free_all_pages(&self.page_allocator, &self.catalog_root)?;
        }

        Ok(true)
    }

    /// Rebuilds a BM25 index's term-stats upper bounds from its postings (`REINDEX`),
    /// restoring the tight MaxScore pruning that incremental updates only ever loosen.
    /// Returns the number of terms. Must run inside a write transaction: the new stats
    /// tree, the header update and the old-page reclamation are all journaled.
    pub fn refresh_bm25_stats(&self, name: &str) -> Result<u64> {
        let Some(meta) = self.get_secondary_index(name) else {
            return Err(DatabaseError::QueryExecution(format!(
                "Index \"{}\" does not exist",
                name
            )));
        };
        if meta.kind != IndexKind::Bm25 {
            return Err(DatabaseError::QueryExecution(format!(
                "REINDEX currently supports BM25 indexes only; \"{}\" is {}",
                name, meta.kind
            )));
        }
        let Some(idx) = self.bm25_indexes.read().unwrap().get(name).cloned() else {
            return Err(DatabaseError::QueryExecution(format!(
                "BM25 index \"{}\" is not live",
                name
            )));
        };

        let terms = idx.rebuild_term_stats()?;
        // Reopen from the updated header so the live handle sees the new stats tree, then
        // reclaim the old one. No readers can hold the old handle: DDL/update statements
        // run under the write permit, and plans capture handles per execution.
        let new_idx = Arc::new(Bm25Index::open_from_meta(
            self.buffer_manager.clone(),
            self.graph_id,
            &meta,
        )?);
        for pg in idx.term_stats.collect_all_pages()? {
            self.page_allocator.free_page(pg, &self.catalog_root)?;
        }
        {
            let mut map = self.bm25_indexes.write().unwrap();
            map.insert(name.to_string(), new_idx.clone());
        }
        self.detach_index_hook(name);
        self.attach_index_hook(Arc::new(Bm25IndexHook::new(meta, new_idx)));
        Ok(terms)
    }

    /// Looks up a live `Bm25Index` and its catalog metadata by name.
    pub fn get_bm25_index(&self, name: &str) -> Option<(SecondaryIndexMeta, Arc<Bm25Index>)> {
        let meta = self.get_secondary_index(name)?;
        if meta.kind != IndexKind::Bm25 {
            return None;
        }
        let idx = self.bm25_indexes.read().unwrap().get(name).cloned()?;
        Some((meta, idx))
    }

    /// Lists all live `Bm25Index` descriptors and handles sorted by index ID.
    pub fn list_bm25_indexes(&self) -> Vec<(SecondaryIndexMeta, Arc<Bm25Index>)> {
        let metas = self.list_secondary_indexes();
        let map = self.bm25_indexes.read().unwrap();
        metas
            .into_iter()
            .filter(|m| m.kind == IndexKind::Bm25)
            .filter_map(|m| map.get(&m.name).cloned().map(|idx| (m, idx)))
            .collect()
    }

    /// Runs a BM25 Top-K search against a named BM25 index.
    pub fn search_bm25_index(
        &self,
        name: &str,
        query: &str,
        top_k: usize,
        k1_override: Option<f64>,
        b_override: Option<f64>,
        filter: &EntityFilter,
    ) -> Result<Vec<Bm25SearchHit>> {
        let (_, idx) = self.get_bm25_index(name).ok_or_else(|| {
            DatabaseError::QueryExecution(format!("BM25 index \"{}\" does not exist", name))
        })?;
        idx.search_top_k(query, top_k, k1_override, b_override, filter)
    }

    /// Reads the current property value of a node or edge for `(target, entity_id, key)`.
    pub fn get_entity_property(
        &self,
        target: IndexTarget,
        entity_id: u64,
        key: &str,
    ) -> Result<Option<Value>> {
        let key_id = self.get_key_id(key);
        if !key_id.is_valid() {
            return Ok(None);
        }
        let recs = match target {
            IndexTarget::NodeProperty => {
                self.collect_node_key_records(NodeId::new(entity_id, self.graph_id), key_id)?
            }
            IndexTarget::EdgeProperty => {
                self.collect_edge_key_records(EdgeId::new(entity_id, self.graph_id), key_id)?
            }
            _ => return Ok(None),
        };
        let Some(first) = recs.first() else {
            return Ok(None);
        };
        let val_rec = Record::<9>::from_slice(&first[10..19]);
        let is_edge = matches!(target, IndexTarget::EdgeProperty);
        Ok(Some(self.decode_property_value(key_id, is_edge, &val_rec)?))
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
        stats.save_to_pages_with_allocator(
            self.graph_id,
            &self.catalog_root,
            &self.buffer_manager,
            &self.page_allocator,
        )?;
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
        stats.save_to_pages_with_allocator(
            self.graph_id,
            &self.catalog_root,
            &self.buffer_manager,
            &self.page_allocator,
        )?;
        Ok(true)
    }

    /// Removes a secondary index from the catalog registry and persists the update.
    pub fn unregister_secondary_index(&self, name: &str) -> Result<Option<SecondaryIndexMeta>> {
        let mut stats = self.stats.write().unwrap();
        let removed = stats.secondary_indexes.remove(name);
        if removed.is_some() {
            stats.save_to_pages_with_allocator(
                self.graph_id,
                &self.catalog_root,
                &self.buffer_manager,
                &self.page_allocator,
            )?;
        }
        Ok(removed)
    }

    /// Attaches a live secondary index hook to receive incremental `MutationEvent` notifications.
    pub fn attach_index_hook(&self, hook: Arc<dyn SecondaryIndex>) {
        let mut hooks = self.index_hooks.write().unwrap();
        let name = hook.meta().name.as_str();
        hooks.retain(|h| h.meta().name != name);
        hooks.push(hook);
    }

    /// Detaches a live secondary index hook by name.
    pub fn detach_index_hook(&self, name: &str) -> Option<Arc<dyn SecondaryIndex>> {
        let mut hooks = self.index_hooks.write().unwrap();
        let pos = hooks.iter().position(|h| h.meta().name == name)?;
        Some(hooks.remove(pos))
    }

    /// Dispatches a mutation event to all attached secondary index hooks.
    fn emit_mutation_event(&self, event: &MutationEvent) -> Result<()> {
        let hooks: Vec<Arc<dyn SecondaryIndex>> = self.index_hooks.read().unwrap().clone();
        for hook in hooks {
            hook.on_event(event, self)?;
        }
        Ok(())
    }

    /// Notifies all attached secondary index hooks that the active transaction is committing.
    pub fn notify_hooks_commit(&self) -> Result<()> {
        let hooks: Vec<Arc<dyn SecondaryIndex>> = self.index_hooks.read().unwrap().clone();
        for hook in hooks {
            hook.on_commit(self)?;
        }
        Ok(())
    }

    /// Notifies all attached secondary index hooks that the active transaction rolled back.
    pub fn notify_hooks_rollback(&self) -> Result<()> {
        let hooks: Vec<Arc<dyn SecondaryIndex>> = self.index_hooks.read().unwrap().clone();
        for hook in hooks {
            hook.on_rollback(self)?;
        }
        Ok(())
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
            let val =
                Value::from_record(&Record::new(val_bytes), |offset| self.get_ext_bytes(offset))?;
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
                let val = self.decode_property_value(key_id, false, &val_rec)?;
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
                let val = self.decode_property_value(key_id, true, &val_rec)?;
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
        self.csr_cache.invalidate();

        Ok(())
    }

    /// Associates a property key-value with a node in `node_key_value` and `key_value_node`.
    pub fn insert_node_property(
        &self,
        node_id: NodeId,
        key_id: KeyId,
        value: &Value,
    ) -> Result<()> {
        let key_name = self.get_key_name(key_id).unwrap_or_default();
        let val_rec =
            self.encode_property_value_for_key(&key_name, key_id, node_id.id, false, value)?;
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
        let key_name = self.get_key_name(key_id).unwrap_or_default();
        let val_rec =
            self.encode_property_value_for_key(&key_name, key_id, edge_id.id, true, value)?;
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

    // ==================== Transactional Graph CRUD API ====================

    /// Checks whether a node with `node_id` currently exists in `node_name`.
    pub fn node_exists(&self, node_id: NodeId) -> Result<bool> {
        let node_bytes = node_id.to_6_bytes();
        let mut min_rec = [0u8; 15];
        min_rec[0..6].copy_from_slice(&node_bytes);
        let mut max_rec = [0xFFu8; 15];
        max_rec[0..6].copy_from_slice(&node_bytes);
        Ok(self
            .node_name
            .first_in_range(&Record::new(min_rec), &Record::new(max_rec))?
            .is_some())
    }

    /// Like [`Self::node_exists`], with an O(1) fast path: IDs are allocated as
    /// `node_count + deleted_nodes` and never reused, and `deleted_nodes` counts every unused ID
    /// below that bound (deletes and skipped anonymous IDs). With no unused IDs, every ID below
    /// `node_count` exists; otherwise fall back to a `node_name` probe.
    fn node_exists_fast(&self, node_id: NodeId) -> Result<bool> {
        {
            let stats = self.stats.read().unwrap();
            if stats.deleted_nodes == 0 && node_id.id < stats.node_count {
                return Ok(true);
            }
        }
        self.node_exists(node_id)
    }

    /// Fails with `EntityNotFound` unless `node_id` currently exists. Guards every mutation of an
    /// existing node so stale IDs (deleted nodes) can never get orphan labels or properties.
    fn ensure_node_exists(&self, node_id: NodeId) -> Result<()> {
        if self.node_exists_fast(node_id)? {
            Ok(())
        } else {
            Err(DatabaseError::EntityNotFound(format!(
                "Node {} does not exist",
                node_id
            )))
        }
    }

    /// Fails with `EntityNotFound` unless `edge_id` currently exists.
    fn ensure_edge_exists(&self, edge_id: EdgeId) -> Result<()> {
        // O(1) fast path, same invariant as `node_exists_fast` (`edge_count + deleted_edges`).
        {
            let stats = self.stats.read().unwrap();
            if stats.deleted_edges == 0 && edge_id.id < stats.edge_count {
                return Ok(());
            }
        }
        if self.edge_exists(edge_id)? {
            Ok(())
        } else {
            Err(DatabaseError::EntityNotFound(format!(
                "Edge {} does not exist",
                edge_id
            )))
        }
    }

    /// Checks whether an edge with `edge_id` currently exists in `edge_from_to_label`.
    pub fn edge_exists(&self, edge_id: EdgeId) -> Result<bool> {
        let edge_bytes = edge_id.to_6_bytes();
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&edge_bytes);
        let mut max_rec = [0xFFu8; 22];
        max_rec[0..6].copy_from_slice(&edge_bytes);
        Ok(self
            .edge_from_to_label
            .first_in_range(&Record::new(min_rec), &Record::new(max_rec))?
            .is_some())
    }

    /// Allocates a new monotonic `NodeId` and inserts a node with the given `NodeName`.
    /// Fails with `DatabaseError::DuplicateNode` if a node with `name` already exists.
    pub fn create_node(&self, name: &NodeName) -> Result<NodeId> {
        if self.get_node_by_name(name)?.is_some() {
            return Err(DatabaseError::DuplicateNode(name.to_string()));
        }

        let node_id = {
            let mut stats = self.stats.write().unwrap();
            let next_id = stats.node_count + stats.deleted_nodes;
            stats.node_count += 1;
            NodeId::new(next_id, self.graph_id)
        };

        self.insert_node_name_typed(node_id, name)?;
        self.emit_mutation_event(&MutationEvent::NodeCreated {
            node_id,
            name: name.clone(),
        })?;
        Ok(node_id)
    }

    /// Creates a new anonymous node with an auto-generated `_n<id>` (`NodeName::Uint64(id)`).
    pub fn create_anonymous_node(&self) -> Result<NodeId> {
        let mut candidate = {
            let stats = self.stats.read().unwrap();
            stats.node_count + stats.deleted_nodes
        };
        // Guard against a pre-existing user-supplied `_n<candidate>` node name
        while self
            .get_node_by_name(&NodeName::Uint64(candidate))?
            .is_some()
        {
            candidate += 1;
        }
        let (node_id, name) = {
            let mut stats = self.stats.write().unwrap();
            let next_id = (stats.node_count + stats.deleted_nodes).max(candidate);
            let gap = next_id - (stats.node_count + stats.deleted_nodes);
            stats.deleted_nodes += gap;
            stats.node_count += 1;
            (
                NodeId::new(next_id, self.graph_id),
                NodeName::Uint64(next_id),
            )
        };

        self.insert_node_name_typed(node_id, &name)?;
        self.emit_mutation_event(&MutationEvent::NodeCreated { node_id, name })?;
        Ok(node_id)
    }

    /// Looks up a node by `NodeName`, or creates it if it does not yet exist.
    /// Returns `(node_id, created)` where `created` is `true` if a new node was inserted.
    pub fn get_or_create_node(&self, name: &NodeName) -> Result<(NodeId, bool)> {
        if let Some(existing) = self.get_node_by_name(name)? {
            return Ok((existing, false));
        }
        let nid = self.create_node(name)?;
        Ok((nid, true))
    }

    /// Adds a label to a node, updating `node_label`, `label_node`, `CatalogStats`, and hooks.
    /// Returns `Ok(true)` if the label was newly added, or `Ok(false)` if already present.
    /// Fails with `EntityNotFound` if the node does not exist.
    pub fn add_node_label(&self, node_id: NodeId, label: &str) -> Result<bool> {
        self.ensure_node_exists(node_id)?;
        let label_id = self.get_or_create_label_id(label)?;
        let node_bytes = node_id.to_6_bytes();
        let label_bytes = label_id.to_4_bytes();

        let mut nl = [0u8; 10];
        nl[0..6].copy_from_slice(&node_bytes);
        nl[6..10].copy_from_slice(&label_bytes);
        let inserted = self.node_label.insert(&Record::new(nl))?;
        if !inserted {
            return Ok(false);
        }

        let mut ln = [0u8; 10];
        ln[0..4].copy_from_slice(&label_bytes);
        ln[4..10].copy_from_slice(&node_bytes);
        self.label_node.insert(&Record::new(ln))?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.node_label_count += 1;
            if let Some(info) = stats.labels.get_mut(label) {
                info.node_count += 1;
            }
        }

        self.emit_mutation_event(&MutationEvent::NodeLabelAdded {
            node_id,
            label_id,
            label: label.to_string(),
        })?;
        Ok(true)
    }

    /// Removes a label from a node, updating `node_label`, `label_node`, `CatalogStats`, and hooks.
    /// Returns `Ok(true)` if the label existed and was removed.
    /// Fails with `EntityNotFound` if the node does not exist.
    pub fn remove_node_label(&self, node_id: NodeId, label: &str) -> Result<bool> {
        self.ensure_node_exists(node_id)?;
        let label_id = self.get_label_id(label);
        if !label_id.is_valid() {
            return Ok(false);
        }
        let node_bytes = node_id.to_6_bytes();
        let label_bytes = label_id.to_4_bytes();

        let mut nl = [0u8; 10];
        nl[0..6].copy_from_slice(&node_bytes);
        nl[6..10].copy_from_slice(&label_bytes);
        let deleted = self.node_label.delete(&Record::new(nl))?;
        if !deleted {
            return Ok(false);
        }

        let mut ln = [0u8; 10];
        ln[0..4].copy_from_slice(&label_bytes);
        ln[4..10].copy_from_slice(&node_bytes);
        self.label_node.delete(&Record::new(ln))?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.node_label_count = stats.node_label_count.saturating_sub(1);
            if let Some(info) = stats.labels.get_mut(label) {
                info.node_count = info.node_count.saturating_sub(1);
            }
        }

        self.emit_mutation_event(&MutationEvent::NodeLabelRemoved {
            node_id,
            label_id,
            label: label.to_string(),
        })?;
        Ok(true)
    }

    /// Sets a node property with single-valued overwrite semantics.
    /// Setting `Value::Null` removes the property if present.
    /// Fails with `EntityNotFound` if the node does not exist.
    pub fn set_node_property(
        &self,
        node_id: NodeId,
        key: &str,
        value: &Value,
    ) -> Result<PropertyChange> {
        self.ensure_node_exists(node_id)?;
        if value.is_null() {
            let old = self.remove_node_property_unchecked(node_id, key)?;
            let removed = old.is_some();
            return Ok(PropertyChange {
                changed: removed,
                old_value: old,
                removed,
            });
        }

        let key_id = self.get_or_create_key_id(key)?;
        let node_bytes = node_id.to_6_bytes();
        let key_bytes = key_id.to_4_bytes();

        // Collect existing records for (node_id, key_id) before mutating B+Trees
        let existing_recs = self.collect_node_key_records(node_id, key_id)?;
        let mut old_value: Option<Value> = None;

        if existing_recs.len() == 1 {
            let existing_val_rec = Record::<9>::from_slice(&existing_recs[0][10..19]);
            let decoded = self.decode_property_value(key_id, false, &existing_val_rec)?;
            if decoded.storage_eq(value) {
                return Ok(PropertyChange {
                    changed: false,
                    old_value: Some(decoded),
                    removed: false,
                });
            }
            old_value = Some(decoded);
        } else if let Some(first) = existing_recs.first() {
            let existing_val_rec = Record::<9>::from_slice(&first[10..19]);
            old_value = Some(self.decode_property_value(key_id, false, &existing_val_rec)?);
        }
        let extra_old_values = self.decode_extra_values(key_id, false, &existing_recs)?;

        // Validate schema and encode the new value BEFORE mutating existing B+Tree entries
        let val_rec = self.encode_property_value_for_key(key, key_id, node_id.id, false, value)?;
        // The old tensor can be in another store than the new one, if the type changed.
        for rec in &existing_recs {
            let old_rec = Record::<9>::from_slice(&rec[10..19]);
            self.free_tensor_record_if_any(key_id, false, &old_rec)?;
        }

        let removed_count = existing_recs.len() as u64;
        for rec in &existing_recs {
            self.node_key_value.delete(rec)?;
            let mut kvn = [0u8; 19];
            kvn[0..4].copy_from_slice(&rec[6..10]);
            kvn[4..13].copy_from_slice(&rec[10..19]);
            kvn[13..19].copy_from_slice(&rec[0..6]);
            self.key_value_node.delete(&Record::new(kvn))?;
        }

        let mut nkv = [0u8; 19];
        nkv[0..6].copy_from_slice(&node_bytes);
        nkv[6..10].copy_from_slice(&key_bytes);
        nkv[10..19].copy_from_slice(val_rec.as_bytes());
        self.node_key_value.insert(&Record::new(nkv))?;

        let mut kvn = [0u8; 19];
        kvn[0..4].copy_from_slice(&key_bytes);
        kvn[4..13].copy_from_slice(val_rec.as_bytes());
        kvn[13..19].copy_from_slice(&node_bytes);
        self.key_value_node.insert(&Record::new(kvn))?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.node_key_count = stats.node_key_count.saturating_sub(removed_count) + 1;
            if let Some(info) = stats.keys.get_mut(key) {
                info.node_count = info.node_count.saturating_sub(removed_count) + 1;
            }
        }

        for extra in extra_old_values {
            self.emit_mutation_event(&MutationEvent::NodePropertyRemoved {
                node_id,
                key_id,
                key: key.to_string(),
                old_value: extra,
            })?;
        }
        self.emit_mutation_event(&MutationEvent::NodePropertySet {
            node_id,
            key_id,
            key: key.to_string(),
            old_value: old_value.clone(),
            new_value: value.clone(),
        })?;

        Ok(PropertyChange {
            changed: true,
            old_value,
            removed: false,
        })
    }

    /// Removes a property from a node, returning its previous value if present.
    /// Fails with `EntityNotFound` if the node does not exist.
    pub fn remove_node_property(&self, node_id: NodeId, key: &str) -> Result<Option<Value>> {
        self.ensure_node_exists(node_id)?;
        self.remove_node_property_unchecked(node_id, key)
    }

    fn remove_node_property_unchecked(&self, node_id: NodeId, key: &str) -> Result<Option<Value>> {
        let key_id = self.get_key_id(key);
        if !key_id.is_valid() {
            return Ok(None);
        }

        let existing_recs = self.collect_node_key_records(node_id, key_id)?;
        if existing_recs.is_empty() {
            return Ok(None);
        }

        let first_val_rec = Record::<9>::from_slice(&existing_recs[0][10..19]);
        let old_value = self.decode_property_value(key_id, false, &first_val_rec)?;
        let extra_old_values = self.decode_extra_values(key_id, false, &existing_recs)?;

        let removed_count = existing_recs.len() as u64;
        for rec in &existing_recs {
            let val_rec = Record::<9>::from_slice(&rec[10..19]);
            self.free_tensor_record_if_any(key_id, false, &val_rec)?;
            self.node_key_value.delete(rec)?;
            let mut kvn = [0u8; 19];
            kvn[0..4].copy_from_slice(&rec[6..10]);
            kvn[4..13].copy_from_slice(&rec[10..19]);
            kvn[13..19].copy_from_slice(&rec[0..6]);
            self.key_value_node.delete(&Record::new(kvn))?;
        }

        {
            let mut stats = self.stats.write().unwrap();
            stats.node_key_count = stats.node_key_count.saturating_sub(removed_count);
            if let Some(info) = stats.keys.get_mut(key) {
                info.node_count = info.node_count.saturating_sub(removed_count);
            }
        }

        for extra in extra_old_values {
            self.emit_mutation_event(&MutationEvent::NodePropertyRemoved {
                node_id,
                key_id,
                key: key.to_string(),
                old_value: extra,
            })?;
        }
        self.emit_mutation_event(&MutationEvent::NodePropertyRemoved {
            node_id,
            key_id,
            key: key.to_string(),
            old_value: old_value.clone(),
        })?;

        Ok(Some(old_value))
    }

    /// Creates a new directed edge between `from` and `to` with the given label,
    /// updating all 5 directional edge B+Trees, `CatalogStats`, and secondary index hooks.
    pub fn create_edge(&self, from: NodeId, to: NodeId, label: &str) -> Result<EdgeId> {
        if !self.node_exists_fast(from)? {
            return Err(DatabaseError::EntityNotFound(format!(
                "Source node {} does not exist",
                from
            )));
        }
        if !self.node_exists_fast(to)? {
            return Err(DatabaseError::EntityNotFound(format!(
                "Target node {} does not exist",
                to
            )));
        }

        let label_id = self.get_or_create_label_id(label)?;
        let edge_id = {
            let mut stats = self.stats.write().unwrap();
            let next_id = stats.edge_count + stats.deleted_edges;
            stats.edge_count += 1;
            if let Some(info) = stats.labels.get_mut(label) {
                info.edge_count += 1;
            }
            EdgeId::new(next_id, self.graph_id)
        };

        self.insert_edge(edge_id, from, to, label_id)?;
        self.emit_mutation_event(&MutationEvent::EdgeCreated {
            edge_id,
            from,
            to,
            label_id,
            label: label.to_string(),
        })?;
        Ok(edge_id)
    }

    /// Sets an edge property with single-valued overwrite semantics.
    /// Setting `Value::Null` removes the property if present.
    /// Fails with `EntityNotFound` if the edge does not exist.
    pub fn set_edge_property(
        &self,
        edge_id: EdgeId,
        key: &str,
        value: &Value,
    ) -> Result<PropertyChange> {
        self.ensure_edge_exists(edge_id)?;
        if value.is_null() {
            let old = self.remove_edge_property_unchecked(edge_id, key)?;
            let removed = old.is_some();
            return Ok(PropertyChange {
                changed: removed,
                old_value: old,
                removed,
            });
        }

        let key_id = self.get_or_create_key_id(key)?;
        let edge_bytes = edge_id.to_6_bytes();
        let key_bytes = key_id.to_4_bytes();

        let existing_recs = self.collect_edge_key_records(edge_id, key_id)?;
        let mut old_value: Option<Value> = None;

        if existing_recs.len() == 1 {
            let existing_val_rec = Record::<9>::from_slice(&existing_recs[0][10..19]);
            let decoded = self.decode_property_value(key_id, true, &existing_val_rec)?;
            if decoded.storage_eq(value) {
                return Ok(PropertyChange {
                    changed: false,
                    old_value: Some(decoded),
                    removed: false,
                });
            }
            old_value = Some(decoded);
        } else if let Some(first) = existing_recs.first() {
            let existing_val_rec = Record::<9>::from_slice(&first[10..19]);
            old_value = Some(self.decode_property_value(key_id, true, &existing_val_rec)?);
        }
        let extra_old_values = self.decode_extra_values(key_id, true, &existing_recs)?;

        // Validate schema and encode the new value BEFORE mutating existing B+Tree entries
        let val_rec = self.encode_property_value_for_key(key, key_id, edge_id.id, true, value)?;
        // The old tensor can be in another store than the new one, if the type changed.
        for rec in &existing_recs {
            let old_rec = Record::<9>::from_slice(&rec[10..19]);
            self.free_tensor_record_if_any(key_id, true, &old_rec)?;
        }

        let removed_count = existing_recs.len() as u64;
        for rec in &existing_recs {
            self.edge_key_value.delete(rec)?;
            let mut kve = [0u8; 19];
            kve[0..4].copy_from_slice(&rec[6..10]);
            kve[4..13].copy_from_slice(&rec[10..19]);
            kve[13..19].copy_from_slice(&rec[0..6]);
            self.key_value_edge.delete(&Record::new(kve))?;
        }

        let mut ekv = [0u8; 19];
        ekv[0..6].copy_from_slice(&edge_bytes);
        ekv[6..10].copy_from_slice(&key_bytes);
        ekv[10..19].copy_from_slice(val_rec.as_bytes());
        self.edge_key_value.insert(&Record::new(ekv))?;

        let mut kve = [0u8; 19];
        kve[0..4].copy_from_slice(&key_bytes);
        kve[4..13].copy_from_slice(val_rec.as_bytes());
        kve[13..19].copy_from_slice(&edge_bytes);
        self.key_value_edge.insert(&Record::new(kve))?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.edge_key_count = stats.edge_key_count.saturating_sub(removed_count) + 1;
            if let Some(info) = stats.keys.get_mut(key) {
                info.edge_count = info.edge_count.saturating_sub(removed_count) + 1;
            }
        }

        for extra in extra_old_values {
            self.emit_mutation_event(&MutationEvent::EdgePropertyRemoved {
                edge_id,
                key_id,
                key: key.to_string(),
                old_value: extra,
            })?;
        }
        self.emit_mutation_event(&MutationEvent::EdgePropertySet {
            edge_id,
            key_id,
            key: key.to_string(),
            old_value: old_value.clone(),
            new_value: value.clone(),
        })?;

        Ok(PropertyChange {
            changed: true,
            old_value,
            removed: false,
        })
    }

    /// Removes a property from an edge, returning its previous value if present.
    /// Fails with `EntityNotFound` if the edge does not exist.
    pub fn remove_edge_property(&self, edge_id: EdgeId, key: &str) -> Result<Option<Value>> {
        self.ensure_edge_exists(edge_id)?;
        self.remove_edge_property_unchecked(edge_id, key)
    }

    fn remove_edge_property_unchecked(&self, edge_id: EdgeId, key: &str) -> Result<Option<Value>> {
        let key_id = self.get_key_id(key);
        if !key_id.is_valid() {
            return Ok(None);
        }

        let existing_recs = self.collect_edge_key_records(edge_id, key_id)?;
        if existing_recs.is_empty() {
            return Ok(None);
        }

        let first_val_rec = Record::<9>::from_slice(&existing_recs[0][10..19]);
        let old_value = self.decode_property_value(key_id, true, &first_val_rec)?;
        let extra_old_values = self.decode_extra_values(key_id, true, &existing_recs)?;

        let removed_count = existing_recs.len() as u64;
        for rec in &existing_recs {
            let val_rec = Record::<9>::from_slice(&rec[10..19]);
            self.free_tensor_record_if_any(key_id, true, &val_rec)?;
            self.edge_key_value.delete(rec)?;
            let mut kve = [0u8; 19];
            kve[0..4].copy_from_slice(&rec[6..10]);
            kve[4..13].copy_from_slice(&rec[10..19]);
            kve[13..19].copy_from_slice(&rec[0..6]);
            self.key_value_edge.delete(&Record::new(kve))?;
        }

        {
            let mut stats = self.stats.write().unwrap();
            stats.edge_key_count = stats.edge_key_count.saturating_sub(removed_count);
            if let Some(info) = stats.keys.get_mut(key) {
                info.edge_count = info.edge_count.saturating_sub(removed_count);
            }
        }

        for extra in extra_old_values {
            self.emit_mutation_event(&MutationEvent::EdgePropertyRemoved {
                edge_id,
                key_id,
                key: key.to_string(),
                old_value: extra,
            })?;
        }
        self.emit_mutation_event(&MutationEvent::EdgePropertyRemoved {
            edge_id,
            key_id,
            key: key.to_string(),
            old_value: old_value.clone(),
        })?;

        Ok(Some(old_value))
    }

    /// Deletes an edge and all of its properties across all 7 edge-related B+Trees,
    /// updating `CatalogStats` and dispatching secondary index hooks.
    pub fn delete_edge(&self, edge_id: EdgeId) -> Result<DeleteEdgeOutcome> {
        let edge_bytes = edge_id.to_6_bytes();
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&edge_bytes);
        let mut max_rec = [0xFFu8; 22];
        max_rec[0..6].copy_from_slice(&edge_bytes);

        let edge_rec = {
            let mut iter = self
                .edge_from_to_label
                .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
            iter.next().transpose()?
        };

        let Some(rec) = edge_rec else {
            return Ok(DeleteEdgeOutcome::default());
        };

        let mut from_b = [0u8; 6];
        from_b.copy_from_slice(&rec[6..12]);
        let mut to_b = [0u8; 6];
        to_b.copy_from_slice(&rec[12..18]);
        let mut label_b = [0u8; 4];
        label_b.copy_from_slice(&rec[18..22]);

        let from = NodeId::from_6_bytes(&from_b, self.graph_id);
        let to = NodeId::from_6_bytes(&to_b, self.graph_id);
        let label_id = LabelId::from_4_bytes(&label_b, self.graph_id);
        let label_name = self.get_label_name(label_id).unwrap_or_default();

        // 1. Delete all properties belonging to this edge
        let prop_recs = self.collect_all_edge_property_records(edge_id)?;
        let mut properties_removed = 0u64;
        for prec in &prop_recs {
            self.edge_key_value.delete(prec)?;
            let mut kve = [0u8; 19];
            kve[0..4].copy_from_slice(&prec[6..10]);
            kve[4..13].copy_from_slice(&prec[10..19]);
            kve[13..19].copy_from_slice(&prec[0..6]);
            self.key_value_edge.delete(&Record::new(kve))?;

            let mut kb = [0u8; 4];
            kb.copy_from_slice(&prec[6..10]);
            let kid = KeyId::from_4_bytes(&kb, self.graph_id);
            let kname = self.get_key_name(kid).unwrap_or_default();
            let val_rec = Record::<9>::from_slice(&prec[10..19]);
            let old_val = self.decode_property_value(kid, true, &val_rec)?;
            self.free_tensor_record_if_any(kid, true, &val_rec)?;

            {
                let mut stats = self.stats.write().unwrap();
                stats.edge_key_count = stats.edge_key_count.saturating_sub(1);
                if let Some(info) = stats.keys.get_mut(&kname) {
                    info.edge_count = info.edge_count.saturating_sub(1);
                }
            }

            self.emit_mutation_event(&MutationEvent::EdgePropertyRemoved {
                edge_id,
                key_id: kid,
                key: kname,
                old_value: old_val,
            })?;
            properties_removed += 1;
        }

        // 2. Delete from all 5 directional edge indexes
        self.edge_from_to_label.delete(&rec)?;

        let mut ftle = [0u8; 22];
        ftle[0..6].copy_from_slice(&from_b);
        ftle[6..12].copy_from_slice(&to_b);
        ftle[12..16].copy_from_slice(&label_b);
        ftle[16..22].copy_from_slice(&edge_bytes);
        self.from_to_label_edge.delete(&Record::new(ftle))?;

        let mut tlfe = [0u8; 22];
        tlfe[0..6].copy_from_slice(&to_b);
        tlfe[6..10].copy_from_slice(&label_b);
        tlfe[10..16].copy_from_slice(&from_b);
        tlfe[16..22].copy_from_slice(&edge_bytes);
        self.to_label_from_edge.delete(&Record::new(tlfe))?;

        let mut lfte = [0u8; 22];
        lfte[0..4].copy_from_slice(&label_b);
        lfte[4..10].copy_from_slice(&from_b);
        lfte[10..16].copy_from_slice(&to_b);
        lfte[16..22].copy_from_slice(&edge_bytes);
        self.label_from_to_edge.delete(&Record::new(lfte))?;

        let mut ltfe = [0u8; 22];
        ltfe[0..4].copy_from_slice(&label_b);
        ltfe[4..10].copy_from_slice(&to_b);
        ltfe[10..16].copy_from_slice(&from_b);
        ltfe[16..22].copy_from_slice(&edge_bytes);
        self.label_to_from_edge.delete(&Record::new(ltfe))?;
        self.csr_cache.invalidate();

        {
            let mut stats = self.stats.write().unwrap();
            stats.edge_count = stats.edge_count.saturating_sub(1);
            stats.deleted_edges += 1;
            if let Some(info) = stats.labels.get_mut(&label_name) {
                info.edge_count = info.edge_count.saturating_sub(1);
            }
        }

        self.emit_mutation_event(&MutationEvent::EdgeDeleted {
            edge_id,
            from,
            to,
            label_id,
            label: label_name,
        })?;

        Ok(DeleteEdgeOutcome {
            deleted: true,
            properties_removed,
        })
    }

    /// Deletes a node across all relevant B+Trees (`node_name`, `name_node`, `node_label`,
    /// `label_node`, `node_key_value`, `key_value_node`).
    ///
    /// If `detach == false` and the node still has incoming or outgoing edges, returns
    /// `Err(DatabaseError::NodeHasEdges(node_id.id))`.
    /// If `detach == true`, cascades `delete_edge` for all incident edges (including self-loops).
    pub fn delete_node(&self, node_id: NodeId, detach: bool) -> Result<DeleteNodeOutcome> {
        let node_bytes = node_id.to_6_bytes();

        // Check existence in `node_name`
        let nn_rec = {
            let mut min_rec = [0u8; 15];
            min_rec[0..6].copy_from_slice(&node_bytes);
            let mut max_rec = [0xFFu8; 15];
            max_rec[0..6].copy_from_slice(&node_bytes);
            let mut iter = self
                .node_name
                .get_range(&Record::new(min_rec), &Record::new(max_rec))?;
            iter.next().transpose()?
        };

        let Some(nn_rec) = nn_rec else {
            return Ok(DeleteNodeOutcome::default());
        };

        // 1. Collect all distinct incident edges (outgoing + incoming; deduplicates self-loops)
        let mut incident_edge_ids: BTreeSet<u64> = BTreeSet::new();
        {
            let mut min_e = [0u8; 22];
            min_e[0..6].copy_from_slice(&node_bytes);
            let mut max_e = [0xFFu8; 22];
            max_e[0..6].copy_from_slice(&node_bytes);

            for rec_res in self
                .from_to_label_edge
                .get_range(&Record::new(min_e), &Record::new(max_e))?
            {
                let rec = rec_res?;
                let mut eb = [0u8; 6];
                eb.copy_from_slice(&rec[16..22]);
                incident_edge_ids.insert(EdgeId::from_6_bytes(&eb, self.graph_id).id);
            }

            for rec_res in self
                .to_label_from_edge
                .get_range(&Record::new(min_e), &Record::new(max_e))?
            {
                let rec = rec_res?;
                let mut eb = [0u8; 6];
                eb.copy_from_slice(&rec[16..22]);
                incident_edge_ids.insert(EdgeId::from_6_bytes(&eb, self.graph_id).id);
            }
        }

        if !incident_edge_ids.is_empty() && !detach {
            return Err(DatabaseError::NodeHasEdges(node_id.id));
        }

        let mut outcome = DeleteNodeOutcome {
            deleted: true,
            ..Default::default()
        };

        // 2. Cascade-delete incident edges when detach == true
        for eid_raw in incident_edge_ids {
            let e_out = self.delete_edge(EdgeId::new(eid_raw, self.graph_id))?;
            if e_out.deleted {
                outcome.edges_deleted += 1;
                outcome.deleted_edge_ids.push(eid_raw);
                outcome.properties_removed += e_out.properties_removed;
            }
        }

        // 3. Remove all labels belonging to this node
        let label_recs = {
            let mut min_l = [0u8; 10];
            min_l[0..6].copy_from_slice(&node_bytes);
            let mut max_l = [0xFFu8; 10];
            max_l[0..6].copy_from_slice(&node_bytes);
            let mut recs = Vec::new();
            for rec_res in self
                .node_label
                .get_range(&Record::new(min_l), &Record::new(max_l))?
            {
                recs.push(rec_res?);
            }
            recs
        };
        for lrec in &label_recs {
            self.node_label.delete(lrec)?;
            let mut ln = [0u8; 10];
            ln[0..4].copy_from_slice(&lrec[6..10]);
            ln[4..10].copy_from_slice(&lrec[0..6]);
            self.label_node.delete(&Record::new(ln))?;

            let mut lb = [0u8; 4];
            lb.copy_from_slice(&lrec[6..10]);
            let lid = LabelId::from_4_bytes(&lb, self.graph_id);
            let lname = self.get_label_name(lid).unwrap_or_default();

            {
                let mut stats = self.stats.write().unwrap();
                stats.node_label_count = stats.node_label_count.saturating_sub(1);
                if let Some(info) = stats.labels.get_mut(&lname) {
                    info.node_count = info.node_count.saturating_sub(1);
                }
            }

            self.emit_mutation_event(&MutationEvent::NodeLabelRemoved {
                node_id,
                label_id: lid,
                label: lname,
            })?;
            outcome.labels_removed += 1;
        }

        // 4. Remove all properties belonging to this node
        let prop_recs = self.collect_all_node_property_records(node_id)?;
        for prec in &prop_recs {
            self.node_key_value.delete(prec)?;
            let mut kvn = [0u8; 19];
            kvn[0..4].copy_from_slice(&prec[6..10]);
            kvn[4..13].copy_from_slice(&prec[10..19]);
            kvn[13..19].copy_from_slice(&prec[0..6]);
            self.key_value_node.delete(&Record::new(kvn))?;

            let mut kb = [0u8; 4];
            kb.copy_from_slice(&prec[6..10]);
            let kid = KeyId::from_4_bytes(&kb, self.graph_id);
            let kname = self.get_key_name(kid).unwrap_or_default();
            let val_rec = Record::<9>::from_slice(&prec[10..19]);
            let old_val = self.decode_property_value(kid, false, &val_rec)?;
            self.free_tensor_record_if_any(kid, false, &val_rec)?;

            {
                let mut stats = self.stats.write().unwrap();
                stats.node_key_count = stats.node_key_count.saturating_sub(1);
                if let Some(info) = stats.keys.get_mut(&kname) {
                    info.node_count = info.node_count.saturating_sub(1);
                }
            }

            self.emit_mutation_event(&MutationEvent::NodePropertyRemoved {
                node_id,
                key_id: kid,
                key: kname,
                old_value: old_val,
            })?;
            outcome.properties_removed += 1;
        }

        // 5. Remove from `node_name` and `name_node`
        self.node_name.delete(&nn_rec)?;
        let mut nm = [0u8; 15];
        nm[0..9].copy_from_slice(&nn_rec[6..15]);
        nm[9..15].copy_from_slice(&nn_rec[0..6]);
        self.name_node.delete(&Record::new(nm))?;

        {
            let mut stats = self.stats.write().unwrap();
            stats.node_count = stats.node_count.saturating_sub(1);
            stats.deleted_nodes += 1;
        }

        self.emit_mutation_event(&MutationEvent::NodeDeleted { node_id })?;
        Ok(outcome)
    }

    /// Decodes the values of `recs` past the first. A key holds more than one value only in
    /// databases imported before I1 was fixed; `SET` and `REMOVE` delete them all, and report
    /// each extra one in its own `*PropertyRemoved` event so secondary indexes drop it too (T2).
    fn decode_extra_values(
        &self,
        key_id: KeyId,
        is_edge: bool,
        recs: &[Record<19>],
    ) -> Result<Vec<Value>> {
        recs.iter()
            .skip(1)
            .map(|r| {
                self.decode_property_value(key_id, is_edge, &Record::<9>::from_slice(&r[10..19]))
            })
            .collect()
    }

    fn collect_node_key_records(&self, node_id: NodeId, key_id: KeyId) -> Result<Vec<Record<19>>> {
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&node_id.to_6_bytes());
        min_rec[6..10].copy_from_slice(&key_id.to_4_bytes());
        let mut max_rec = [0xFFu8; 19];
        max_rec[0..6].copy_from_slice(&node_id.to_6_bytes());
        max_rec[6..10].copy_from_slice(&key_id.to_4_bytes());

        let mut recs = Vec::new();
        for rec_res in self
            .node_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?
        {
            recs.push(rec_res?);
        }
        Ok(recs)
    }

    fn collect_all_node_property_records(&self, node_id: NodeId) -> Result<Vec<Record<19>>> {
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&node_id.to_6_bytes());
        let mut max_rec = [0xFFu8; 19];
        max_rec[0..6].copy_from_slice(&node_id.to_6_bytes());

        let mut recs = Vec::new();
        for rec_res in self
            .node_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?
        {
            recs.push(rec_res?);
        }
        Ok(recs)
    }

    fn collect_edge_key_records(&self, edge_id: EdgeId, key_id: KeyId) -> Result<Vec<Record<19>>> {
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&edge_id.to_6_bytes());
        min_rec[6..10].copy_from_slice(&key_id.to_4_bytes());
        let mut max_rec = [0xFFu8; 19];
        max_rec[0..6].copy_from_slice(&edge_id.to_6_bytes());
        max_rec[6..10].copy_from_slice(&key_id.to_4_bytes());

        let mut recs = Vec::new();
        for rec_res in self
            .edge_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?
        {
            recs.push(rec_res?);
        }
        Ok(recs)
    }

    fn collect_all_edge_property_records(&self, edge_id: EdgeId) -> Result<Vec<Record<19>>> {
        let mut min_rec = [0u8; 19];
        min_rec[0..6].copy_from_slice(&edge_id.to_6_bytes());
        let mut max_rec = [0xFFu8; 19];
        max_rec[0..6].copy_from_slice(&edge_id.to_6_bytes());

        let mut recs = Vec::new();
        for rec_res in self
            .edge_key_value
            .get_range(&Record::new(min_rec), &Record::new(max_rec))?
        {
            recs.push(rec_res?);
        }
        Ok(recs)
    }
}
