pub mod compact;
pub mod csr_cache;
pub mod datetime;
pub mod decimal;
pub mod export;
pub mod graph_catalog;
pub mod header;
pub mod ids;
pub mod import;
pub mod index_hook;
pub mod integrity;
pub mod node_name;
pub mod numeric;
pub mod page_allocator;
pub mod path;
pub mod resolved;
pub mod stats;
pub mod string_escape;
pub mod strings;
pub mod tensor;
pub mod value;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use compact::{CompactConfig, CompactSummary, compact_catalog_to_file};
pub use csr_cache::{CsrAdj, CsrCache, CsrEdges, DEFAULT_MAX_CSR_BYTES};
pub use datetime::{DateTime, DateTimeType};
pub use export::{ExportSummary, export_qm, export_qm_with_cancel};
pub use graph_catalog::{DeleteEdgeOutcome, DeleteNodeOutcome, GraphCatalog, PropertyChange};
pub use header::*;
pub use ids::{EdgeId, GraphSlot, KeyId, LabelId, NodeId};
pub use import::{BulkImporter, IMPORT_TREES, ImportConfig, ImportSummary};
pub use index_hook::{MutationEvent, SecondaryIndex};
pub use node_name::NodeName;
pub use page_allocator::PageAllocator;
pub use path::{GraphPath, NameCache, PathStep};
pub use resolved::{ResolvedNode, ResolvedPath, ResolvedPathStep, ResolvedValue, ValueResolver};
pub use stats::{
    CatalogStats, IndexKind, IndexTarget, MAX_NAME_BYTES, MAX_TENSOR_TYPES, SecondaryIndexMeta,
    StatInfo, StatType, TensorStoreHeader, TensorTypeMeta, TensorTypes, check_name_len,
};
pub use strings::StringManager;
pub use tensor::{
    DistanceMetric, MAX_TENSOR_DIM, MIN_TENSOR_DIM, QueryTensor, Tensor, TensorDType,
    TensorElement, TensorSlice, TensorType, parse_tensor, parse_tensor_args,
    string_tensor_syntax_error, validate_tensor,
};
pub use value::{Decimal, Value, ValueDiskType};

use crate::error::{DatabaseError, Result};
use crate::storage::buffer_manager::BufferManager;

/// Global catalog managing multiple property graph databases across files.
pub struct Catalog {
    graph_filepath_to_id: HashMap<PathBuf, u32>,
    id_to_graph: Vec<Arc<GraphCatalog>>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalog {
    pub const MAJOR_VERSION: u8 = header::MAJOR_VERSION;
    pub const MINOR_VERSION: u8 = header::MINOR_VERSION;
    pub const PATCH_VERSION: u8 = header::PATCH_VERSION;

    pub fn new() -> Self {
        Self {
            graph_filepath_to_id: HashMap::new(),
            id_to_graph: Vec::new(),
        }
    }

    /// Returns the `graph_id` and `Arc<GraphCatalog>` for a given file path.
    /// If not registered yet, registers the file with buffer manager, and opens or creates the catalog.
    pub fn get_or_open_graph<P: AsRef<Path>>(
        &mut self,
        buffer_manager: Arc<BufferManager>,
        filepath: P,
    ) -> Result<(u32, Arc<GraphCatalog>)> {
        let path = filepath.as_ref().to_path_buf();
        if let Some(&graph_id) = self.graph_filepath_to_id.get(&path) {
            return Ok((graph_id, self.id_to_graph[graph_id as usize].clone()));
        }

        let graph_id = buffer_manager.register_graph(&path)?;
        let page_count = buffer_manager.page_count(graph_id)?;

        let graph_catalog = if page_count == 0 {
            Arc::new(GraphCatalog::create(buffer_manager, graph_id)?)
        } else {
            Arc::new(GraphCatalog::open(buffer_manager, graph_id)?)
        };

        self.graph_filepath_to_id.insert(path, graph_id);
        if self.id_to_graph.len() <= graph_id as usize {
            self.id_to_graph
                .resize(graph_id as usize + 1, graph_catalog.clone());
        } else {
            self.id_to_graph[graph_id as usize] = graph_catalog.clone();
        }

        Ok((graph_id, graph_catalog))
    }

    /// Explicitly creates a new graph catalog for the given file path.
    pub fn create_graph<P: AsRef<Path>>(
        &mut self,
        buffer_manager: Arc<BufferManager>,
        filepath: P,
    ) -> Result<(u32, Arc<GraphCatalog>)> {
        let path = filepath.as_ref().to_path_buf();
        let graph_id = buffer_manager.register_graph(&path)?;
        let graph_catalog = Arc::new(GraphCatalog::create(buffer_manager, graph_id)?);

        self.graph_filepath_to_id.insert(path, graph_id);
        if self.id_to_graph.len() <= graph_id as usize {
            self.id_to_graph
                .resize(graph_id as usize + 1, graph_catalog.clone());
        } else {
            self.id_to_graph[graph_id as usize] = graph_catalog.clone();
        }

        Ok((graph_id, graph_catalog))
    }

    /// Explicitly opens an existing graph catalog for the given file path.
    pub fn open_graph<P: AsRef<Path>>(
        &mut self,
        buffer_manager: Arc<BufferManager>,
        filepath: P,
    ) -> Result<(u32, Arc<GraphCatalog>)> {
        let path = filepath.as_ref().to_path_buf();
        if let Some(&graph_id) = self.graph_filepath_to_id.get(&path) {
            return Ok((graph_id, self.id_to_graph[graph_id as usize].clone()));
        }

        let graph_id = buffer_manager.register_graph(&path)?;
        let graph_catalog = Arc::new(GraphCatalog::open(buffer_manager, graph_id)?);

        self.graph_filepath_to_id.insert(path, graph_id);
        if self.id_to_graph.len() <= graph_id as usize {
            self.id_to_graph
                .resize(graph_id as usize + 1, graph_catalog.clone());
        } else {
            self.id_to_graph[graph_id as usize] = graph_catalog.clone();
        }

        Ok((graph_id, graph_catalog))
    }

    /// Retrieves an already opened `GraphCatalog` by its `graph_id`.
    pub fn get_graph(&self, graph_id: u32) -> Result<Arc<GraphCatalog>> {
        self.id_to_graph
            .get(graph_id as usize)
            .cloned()
            .ok_or(DatabaseError::InvalidGraphId(graph_id))
    }

    /// Returns the number of graphs registered in this catalog.
    pub fn num_graphs(&self) -> usize {
        self.id_to_graph.len()
    }
}
