use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use crate::catalog::header::{
    OFFSET_DELETED_EDGES, OFFSET_DELETED_NODES, OFFSET_EDGE_COUNT, OFFSET_EDGE_KEY_COUNT,
    OFFSET_NEXT_CATALOG_PAGE, OFFSET_NODE_COUNT, OFFSET_NODE_KEY_COUNT, OFFSET_NODE_LABEL_COUNT,
    OFFSET_START_STATS, read_u32, read_u64, write_u32, write_u64,
};
use crate::catalog::page_allocator::PageAllocator;
use crate::catalog::tensor::TensorDType;
use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;
use crate::storage::page::{PageGuard, PageId};

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatType {
    PageEnd = 0,
    Label = 1,
    Key = 2,
    SecondaryIndex = 3,
    /// Shape 0 of a tensor key.
    TensorKey = 4,
    /// Any further shape of a tensor key (format 1.1).
    TensorShape = 5,
}

impl TryFrom<u8> for StatType {
    type Error = DatabaseError;
    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::PageEnd),
            1 => Ok(Self::Label),
            2 => Ok(Self::Key),
            3 => Ok(Self::SecondaryIndex),
            4 => Ok(Self::TensorKey),
            5 => Ok(Self::TensorShape),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown StatType: {}", other),
            )),
        }
    }
}

/// Sentinel indicating no free slots remain in a tensor sidecar store.
pub const NO_FREE_TENSOR_SLOT: u32 = u32::MAX;

/// Longest label or property key name, in UTF-8 bytes. Names are stored in catalog pages,
/// where one entry must fit in a single page.
pub const MAX_NAME_BYTES: usize = 255;

/// Checks a new label (`kind = "Label"`) or property key (`kind = "Property key"`) name
/// against [`MAX_NAME_BYTES`], returning the error message if it is too long.
pub fn check_name_len(kind: &str, name: &str) -> std::result::Result<(), String> {
    if name.len() <= MAX_NAME_BYTES {
        return Ok(());
    }
    let mut end = 32;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    Err(format!(
        "{kind} '{}...' is {} bytes long; labels and property keys are limited to {MAX_NAME_BYTES} bytes",
        &name[..end],
        name.len()
    ))
}

/// Most shapes one tensor key can have: the shape ID is one byte in property records.
pub const MAX_TENSOR_SHAPES: usize = 256;

/// Persistent metadata of one shape `(dtype, dim)` of a tensor property key. Each shape has its
/// own `node` and `edge` sidecar stores. Shape IDs are dense per key, in order of first use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TensorShapeMeta {
    pub key_id: u32,
    pub shape_id: u8,
    pub dtype: TensorDType,
    pub dim: u32,
    pub node_slot_count: u32,
    pub node_free_head: u32,
    pub edge_slot_count: u32,
    pub edge_free_head: u32,
}

impl TensorShapeMeta {
    pub fn new(key_id: u32, shape_id: u8, dtype: TensorDType, dim: u32) -> Self {
        Self {
            key_id,
            shape_id,
            dtype,
            dim,
            node_slot_count: 0,
            node_free_head: NO_FREE_TENSOR_SLOT,
            edge_slot_count: 0,
            edge_free_head: NO_FREE_TENSOR_SLOT,
        }
    }

    /// `(slot_count, free_head)` of the node or edge store.
    pub fn slots(&self, is_edge: bool) -> (u32, u32) {
        if is_edge {
            (self.edge_slot_count, self.edge_free_head)
        } else {
            (self.node_slot_count, self.node_free_head)
        }
    }

    pub fn set_slots(&mut self, is_edge: bool, (slot_count, free_head): (u32, u32)) {
        if is_edge {
            self.edge_slot_count = slot_count;
            self.edge_free_head = free_head;
        } else {
            self.node_slot_count = slot_count;
            self.node_free_head = free_head;
        }
    }

    /// The catalog page entry: `type: u8, key_id: u32, [shape_id: u8], dtype: u8, dim: u32`, then
    /// the node and edge slot counts and free heads (`u32` each). Shape 0 keeps the format 1.0
    /// entry, which has no `shape_id`.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(27);
        if self.shape_id == 0 {
            out.push(StatType::TensorKey as u8);
            out.extend_from_slice(&self.key_id.to_le_bytes());
        } else {
            out.push(StatType::TensorShape as u8);
            out.extend_from_slice(&self.key_id.to_le_bytes());
            out.push(self.shape_id);
        }
        out.push(self.dtype as u8);
        for v in [
            self.dim,
            self.node_slot_count,
            self.node_free_head,
            self.edge_slot_count,
            self.edge_free_head,
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    /// Decodes an [`Self::encode`]d entry at the start of `data`, returning it and its length,
    /// or `None` if `data` is too short.
    fn decode(data: &[u8]) -> Option<Result<(Self, usize)>> {
        let has_shape_id = *data.first()? == StatType::TensorShape as u8;
        let dtype_pos = if has_shape_id { 6 } else { 5 };
        let len = dtype_pos + 1 + 5 * 4;
        let data = data.get(..len)?;
        let dtype = match TensorDType::try_from(data[dtype_pos]) {
            Ok(dtype) => dtype,
            Err(e) => return Some(Err(e)),
        };
        let field = |i: usize| read_u32(data, dtype_pos + 1 + 4 * i);
        Some(Ok((
            Self {
                key_id: read_u32(data, 1),
                shape_id: if has_shape_id { data[5] } else { 0 },
                dtype,
                dim: field(0),
                node_slot_count: field(1),
                node_free_head: field(2),
                edge_slot_count: field(3),
                edge_free_head: field(4),
            },
            len,
        )))
    }
}

/// The shapes of every tensor key, by `(key_id, shape_id)`.
#[derive(Debug, Clone, Default)]
pub struct TensorShapes(BTreeMap<(u32, u8), TensorShapeMeta>);

impl TensorShapes {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// All shapes, ordered by key and shape ID.
    pub fn values(&self) -> impl Iterator<Item = &TensorShapeMeta> {
        self.0.values()
    }

    /// The shapes of one key, ordered by shape ID.
    pub fn of_key(&self, key_id: u32) -> impl Iterator<Item = &TensorShapeMeta> {
        self.0.range((key_id, 0)..=(key_id, u8::MAX)).map(|(_, m)| m)
    }

    /// Whether `key_id` has ever stored a tensor. It can hold other values too.
    pub fn has_key(&self, key_id: u32) -> bool {
        self.of_key(key_id).next().is_some()
    }

    pub fn get(&self, key_id: u32, shape_id: u8) -> Option<&TensorShapeMeta> {
        self.0.get(&(key_id, shape_id))
    }

    pub fn get_mut(&mut self, key_id: u32, shape_id: u8) -> Option<&mut TensorShapeMeta> {
        self.0.get_mut(&(key_id, shape_id))
    }

    pub fn find(&self, key_id: u32, dtype: TensorDType, dim: u32) -> Option<&TensorShapeMeta> {
        self.of_key(key_id).find(|m| m.dtype == dtype && m.dim == dim)
    }

    /// The shape `(dtype, dim)` of `key_id`, registered under the next shape ID if it is new.
    pub fn find_or_add(
        &mut self,
        key_id: u32,
        dtype: TensorDType,
        dim: u32,
    ) -> std::result::Result<TensorShapeMeta, String> {
        if let Some(&meta) = self.find(key_id, dtype, dim) {
            return Ok(meta);
        }
        let shape_id = u8::try_from(self.of_key(key_id).count()).map_err(|_| {
            format!(
                "a tensor property can have at most {MAX_TENSOR_SHAPES} different shapes, cannot add {dtype}[{dim}]"
            )
        })?;
        let meta = TensorShapeMeta::new(key_id, shape_id, dtype, dim);
        self.insert(meta);
        Ok(meta)
    }

    fn insert(&mut self, meta: TensorShapeMeta) {
        self.0.insert((meta.key_id, meta.shape_id), meta);
    }
}

/// Extensible classification for dynamically registered secondary indexes
/// stored in the single-file catalog metadata stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexKind {
    TextTrie = 1,
    Bm25 = 2,
    VectorHnsw = 3,
    VectorIvf = 4,
    PropertyBTree = 5,
}

impl TryFrom<u8> for IndexKind {
    type Error = DatabaseError;

    fn try_from(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::TextTrie),
            2 => Ok(Self::Bm25),
            3 => Ok(Self::VectorHnsw),
            4 => Ok(Self::VectorIvf),
            5 => Ok(Self::PropertyBTree),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown IndexKind: {}", other),
            )),
        }
    }
}

impl fmt::Display for IndexKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TextTrie => write!(f, "TextTrie"),
            Self::Bm25 => write!(f, "BM25"),
            Self::VectorHnsw => write!(f, "VectorHNSW"),
            Self::VectorIvf => write!(f, "VectorIVF"),
            Self::PropertyBTree => write!(f, "PropertyBTree"),
        }
    }
}

/// Entity scope targeted by a secondary index.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IndexTarget {
    NodeProperty = 1,
    EdgeProperty = 2,
    NodeLabel = 3,
    EdgeLabel = 4,
    Graph = 5,
}

impl TryFrom<u8> for IndexTarget {
    type Error = DatabaseError;

    fn try_from(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::NodeProperty),
            2 => Ok(Self::EdgeProperty),
            3 => Ok(Self::NodeLabel),
            4 => Ok(Self::EdgeLabel),
            5 => Ok(Self::Graph),
            other => Err(DatabaseError::InvalidNodeFormat(
                PageId::unassigned(),
                format!("Unknown IndexTarget: {}", other),
            )),
        }
    }
}

impl fmt::Display for IndexTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NodeProperty => write!(f, "NodeProperty"),
            Self::EdgeProperty => write!(f, "EdgeProperty"),
            Self::NodeLabel => write!(f, "NodeLabel"),
            Self::EdgeLabel => write!(f, "EdgeLabel"),
            Self::Graph => write!(f, "Graph"),
        }
    }
}

/// Persistent catalog descriptor for a named secondary index (e.g., TextTrie, BM25, Vector).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondaryIndexMeta {
    pub id: u32,
    pub name: String,
    pub kind: IndexKind,
    pub target: IndexTarget,
    /// Property key or label name covered by the index (empty for graph-wide indexes).
    pub key_or_label: String,
    /// Primary root page number within the single `.db` file (0 if unassigned).
    pub root_page: u32,
    /// Optional auxiliary metadata page (e.g., BM25 corpus/doc-length stats or ANN entry point).
    pub aux_page: u32,
    /// Opaque index-specific configuration payload (tokenizer settings, vector dimensions, k1/b, etc.).
    pub config: Vec<u8>,
}

impl SecondaryIndexMeta {
    pub fn new(
        name: impl Into<String>,
        kind: IndexKind,
        target: IndexTarget,
        key_or_label: impl Into<String>,
    ) -> Self {
        Self {
            id: 0,
            name: name.into(),
            kind,
            target,
            key_or_label: key_or_label.into(),
            root_page: 0,
            aux_page: 0,
            config: Vec::new(),
        }
    }

    pub fn with_root_page(mut self, root_page: u32) -> Self {
        self.root_page = root_page;
        self
    }

    pub fn with_aux_page(mut self, aux_page: u32) -> Self {
        self.aux_page = aux_page;
        self
    }

    pub fn with_config(mut self, config: Vec<u8>) -> Self {
        self.config = config;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatInfo {
    pub node_count: u64,
    pub edge_count: u64,
    pub id: u32,
}

/// In-memory catalog dictionaries, statistics, and secondary index registry.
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
    pub secondary_indexes: HashMap<String, SecondaryIndexMeta>,
    pub next_index_id: u32,
    pub tensor_shapes: TensorShapes,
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
            secondary_indexes: HashMap::new(),
            next_index_id: 1,
            tensor_shapes: TensorShapes::default(),
        }
    }

    /// Loads statistics, dictionaries, and secondary index metadata starting from Page 0
    /// and following continuation pages.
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

        // 2. Read dictionary & index registry entries across Page 0 and continuation pages
        let mut current_page_num = 0u32;
        let mut current_offset = OFFSET_START_STATS;

        loop {
            let page = buffer_manager.get_page(PageId::new(graph_id, current_page_num))?;
            let data = page.read();

            while current_offset < OFFSET_NEXT_CATALOG_PAGE {
                let stat_type_byte = data[current_offset];
                let stat_type = StatType::try_from(stat_type_byte)?;

                if stat_type == StatType::PageEnd {
                    break;
                }

                match stat_type {
                    StatType::Label | StatType::Key => {
                        if current_offset + 3 > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated dictionary entry header in catalog page".into(),
                            ));
                        }
                        let name_len = u16::from_le_bytes(
                            data[current_offset + 1..current_offset + 3]
                                .try_into()
                                .unwrap(),
                        ) as usize;
                        let item_size = 1 + 2 + name_len + 4 + 8 + 8;
                        if current_offset + item_size > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated dictionary entry payload in catalog page".into(),
                            ));
                        }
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
                        } else {
                            stats.keys.insert(name.clone(), info);
                            if stats.keys_vec.len() <= id as usize {
                                stats.keys_vec.resize(id as usize + 1, String::new());
                            }
                            stats.keys_vec[id as usize] = name;
                        }

                        current_offset += item_size;
                    }
                    StatType::SecondaryIndex => {
                        let mut pos = current_offset + 1;
                        if pos + 2 > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated secondary index name length in catalog page".into(),
                            ));
                        }
                        let name_len =
                            u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                        pos += 2;
                        if pos + name_len + 4 + 1 + 1 + 2 > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated secondary index header in catalog page".into(),
                            ));
                        }
                        let name = std::str::from_utf8(&data[pos..pos + name_len])
                            .map_err(|e| {
                                DatabaseError::InvalidNodeFormat(
                                    page.page_id(),
                                    format!("Invalid UTF-8 in secondary index name: {}", e),
                                )
                            })?
                            .to_string();
                        pos += name_len;

                        let id = read_u32(&*data, pos);
                        pos += 4;
                        let kind = IndexKind::try_from(data[pos])?;
                        pos += 1;
                        let target = IndexTarget::try_from(data[pos])?;
                        pos += 1;

                        let key_len =
                            u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                        pos += 2;
                        if pos + key_len + 4 + 4 + 2 > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated secondary index key/pages in catalog page".into(),
                            ));
                        }
                        let key_or_label = std::str::from_utf8(&data[pos..pos + key_len])
                            .map_err(|e| {
                                DatabaseError::InvalidNodeFormat(
                                    page.page_id(),
                                    format!("Invalid UTF-8 in secondary index target key: {}", e),
                                )
                            })?
                            .to_string();
                        pos += key_len;

                        let root_page = read_u32(&*data, pos);
                        pos += 4;
                        let aux_page = read_u32(&*data, pos);
                        pos += 4;

                        let config_len =
                            u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                        pos += 2;
                        if pos + config_len > OFFSET_NEXT_CATALOG_PAGE {
                            return Err(DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated secondary index config in catalog page".into(),
                            ));
                        }
                        let config = data[pos..pos + config_len].to_vec();
                        pos += config_len;

                        stats.next_index_id = stats.next_index_id.max(id.saturating_add(1));
                        stats.secondary_indexes.insert(
                            name.clone(),
                            SecondaryIndexMeta {
                                id,
                                name,
                                kind,
                                target,
                                key_or_label,
                                root_page,
                                aux_page,
                                config,
                            },
                        );

                        current_offset = pos;
                    }
                    StatType::TensorKey | StatType::TensorShape => {
                        let entry = &data[current_offset..OFFSET_NEXT_CATALOG_PAGE];
                        let (meta, len) = TensorShapeMeta::decode(entry).ok_or_else(|| {
                            DatabaseError::InvalidNodeFormat(
                                page.page_id(),
                                "Truncated tensor key entry in catalog page".into(),
                            )
                        })??;
                        stats.tensor_shapes.insert(meta);
                        current_offset += len;
                    }
                    StatType::PageEnd => unreachable!(),
                }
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

    /// Serializes dictionary entries, statistics, and secondary index metadata back into
    /// Page 0 and continuation pages, reusing/recycling continuation pages cleanly.
    pub fn save_to_pages(
        &self,
        graph_id: u32,
        catalog_root: &PageGuard,
        buffer_manager: &Arc<BufferManager>,
    ) -> Result<()> {
        let allocator = PageAllocator::new(graph_id, buffer_manager.clone());
        self.save_to_pages_with_allocator(graph_id, catalog_root, buffer_manager, &allocator)
    }

    /// Serializes catalog metadata using `page_allocator` to reuse existing continuation pages
    /// and push any excess old continuation pages onto the `OFFSET_GC_PAGE` free list.
    pub fn save_to_pages_with_allocator(
        &self,
        graph_id: u32,
        catalog_root: &PageGuard,
        buffer_manager: &Arc<BufferManager>,
        page_allocator: &PageAllocator,
    ) -> Result<()> {
        // 0. Collect existing continuation pages before overwriting Page 0's chain
        let mut old_continuation_pages: Vec<u32> = Vec::new();
        {
            let mut next = {
                let data = catalog_root.read();
                read_u32(&*data, OFFSET_NEXT_CATALOG_PAGE)
            };
            while next != 0 {
                old_continuation_pages.push(next);
                let page = buffer_manager.get_page(PageId::new(graph_id, next))?;
                let data = page.read();
                next = read_u32(&*data, OFFSET_NEXT_CATALOG_PAGE);
            }
        }
        let mut reuse_iter = old_continuation_pages.into_iter();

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

        // 2. Serialize items across Page 0 and continuation pages
        let mut current_offset = OFFSET_START_STATS;
        let mut current_page = buffer_manager.get_page(PageId::new(graph_id, 0))?;

        let mut advance_page = |current_page: &mut PageGuard,
                                current_offset: &mut usize,
                                item_size: usize|
         -> Result<()> {
            if item_size > OFFSET_NEXT_CATALOG_PAGE {
                return Err(DatabaseError::InvalidNodeFormat(
                    current_page.page_id(),
                    format!(
                        "Catalog metadata entry of {} bytes exceeds single-page limit ({})",
                        item_size, OFFSET_NEXT_CATALOG_PAGE
                    ),
                ));
            }
            if *current_offset + item_size > OFFSET_NEXT_CATALOG_PAGE {
                let next_page = if let Some(reused_num) = reuse_iter.next() {
                    let p = buffer_manager.get_page(PageId::new(graph_id, reused_num))?;
                    p.write().fill(0);
                    p
                } else {
                    page_allocator.allocate_page(catalog_root)?
                };
                let next_page_num = next_page.page_number();

                {
                    let mut data = current_page.write();
                    if *current_offset < OFFSET_NEXT_CATALOG_PAGE {
                        data[*current_offset] = StatType::PageEnd as u8;
                    }
                    write_u32(&mut *data, OFFSET_NEXT_CATALOG_PAGE, next_page_num);
                }

                *current_page = next_page;
                *current_offset = 0;
            }
            Ok(())
        };

        // Write labels and keys sorted by ID for deterministic persistence
        {
            let mut write_dict_entry = |stat_type: StatType,
                                        name: &str,
                                        id: u32,
                                        n_count: u64,
                                        e_count: u64|
             -> Result<()> {
                let name_bytes = name.as_bytes();
                let item_size = 1 + 2 + name_bytes.len() + 4 + 8 + 8;
                advance_page(&mut current_page, &mut current_offset, item_size)?;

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

            let mut labels: Vec<(&String, &StatInfo)> = self.labels.iter().collect();
            labels.sort_by_key(|(_, info)| info.id);
            for (name, info) in labels {
                write_dict_entry(
                    StatType::Label,
                    name,
                    info.id,
                    info.node_count,
                    info.edge_count,
                )?;
            }

            let mut keys: Vec<(&String, &StatInfo)> = self.keys.iter().collect();
            keys.sort_by_key(|(_, info)| info.id);
            for (name, info) in keys {
                write_dict_entry(
                    StatType::Key,
                    name,
                    info.id,
                    info.node_count,
                    info.edge_count,
                )?;
            }
        }

        // Write secondary index descriptors sorted by ID
        let mut indexes: Vec<&SecondaryIndexMeta> = self.secondary_indexes.values().collect();
        indexes.sort_by_key(|meta| meta.id);
        for meta in indexes {
            let name_bytes = meta.name.as_bytes();
            let key_bytes = meta.key_or_label.as_bytes();
            let item_size =
                1 + 2 + name_bytes.len() + 4 + 1 + 1 + 2 + key_bytes.len() + 4 + 4 + 2 + meta.config.len();
            advance_page(&mut current_page, &mut current_offset, item_size)?;

            {
                let mut data = current_page.write();
                let mut pos = current_offset;
                data[pos] = StatType::SecondaryIndex as u8;
                pos += 1;

                let name_len = name_bytes.len() as u16;
                data[pos..pos + 2].copy_from_slice(&name_len.to_le_bytes());
                pos += 2;
                data[pos..pos + name_bytes.len()].copy_from_slice(name_bytes);
                pos += name_bytes.len();

                write_u32(&mut *data, pos, meta.id);
                pos += 4;
                data[pos] = meta.kind as u8;
                pos += 1;
                data[pos] = meta.target as u8;
                pos += 1;

                let key_len = key_bytes.len() as u16;
                data[pos..pos + 2].copy_from_slice(&key_len.to_le_bytes());
                pos += 2;
                data[pos..pos + key_bytes.len()].copy_from_slice(key_bytes);
                pos += key_bytes.len();

                write_u32(&mut *data, pos, meta.root_page);
                pos += 4;
                write_u32(&mut *data, pos, meta.aux_page);
                pos += 4;

                let config_len = meta.config.len() as u16;
                data[pos..pos + 2].copy_from_slice(&config_len.to_le_bytes());
                pos += 2;
                data[pos..pos + meta.config.len()].copy_from_slice(&meta.config);
            }

            current_offset += item_size;
        }

        // Write tensor shapes & sidecar store metadata sorted by (key_id, shape_id)
        for meta in self.tensor_shapes.values() {
            let entry = meta.encode();
            advance_page(&mut current_page, &mut current_offset, entry.len())?;
            current_page.write()[current_offset..current_offset + entry.len()]
                .copy_from_slice(&entry);
            current_offset += entry.len();
        }

        // Finalize last page with PageEnd and next_page = 0
        {
            let mut data = current_page.write();
            if current_offset < OFFSET_NEXT_CATALOG_PAGE {
                data[current_offset] = StatType::PageEnd as u8;
            }
            write_u32(&mut *data, OFFSET_NEXT_CATALOG_PAGE, 0);
        }

        // Free any leftover old continuation pages that are no longer needed
        drop(advance_page);
        for leftover_page in reuse_iter {
            page_allocator.free_page(leftover_page, catalog_root)?;
        }

        Ok(())
    }
}
