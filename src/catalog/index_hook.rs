use std::fmt;

use crate::catalog::graph_catalog::GraphCatalog;
use crate::catalog::ids::{EdgeId, KeyId, LabelId, NodeId};
use crate::catalog::node_name::NodeName;
use crate::catalog::stats::SecondaryIndexMeta;
use crate::catalog::value::Value;
use crate::error::Result;

/// Structural mutation event emitted by [`GraphCatalog`] write operations so secondary indexes
/// (TextTrie, BM25, Vector HNSW/IVF, custom property indexes) stay incrementally synchronized
/// within the same page-level write transaction.
#[derive(Debug, Clone, PartialEq)]
pub enum MutationEvent {
    NodeCreated {
        node_id: NodeId,
        name: NodeName,
    },
    NodeDeleted {
        node_id: NodeId,
    },
    NodeLabelAdded {
        node_id: NodeId,
        label_id: LabelId,
        label: String,
    },
    NodeLabelRemoved {
        node_id: NodeId,
        label_id: LabelId,
        label: String,
    },
    NodePropertySet {
        node_id: NodeId,
        key_id: KeyId,
        key: String,
        old_value: Option<Value>,
        new_value: Value,
    },
    NodePropertyRemoved {
        node_id: NodeId,
        key_id: KeyId,
        key: String,
        old_value: Value,
    },
    EdgeCreated {
        edge_id: EdgeId,
        from: NodeId,
        to: NodeId,
        label_id: LabelId,
        label: String,
    },
    EdgeDeleted {
        edge_id: EdgeId,
        from: NodeId,
        to: NodeId,
        label_id: LabelId,
        label: String,
    },
    EdgePropertySet {
        edge_id: EdgeId,
        key_id: KeyId,
        key: String,
        old_value: Option<Value>,
        new_value: Value,
    },
    EdgePropertyRemoved {
        edge_id: EdgeId,
        key_id: KeyId,
        key: String,
        old_value: Value,
    },
}

/// Extension trait for dynamically attached secondary indexes (e.g., TextTrie, BM25, Vector ANN).
///
/// Any page writes performed inside `on_event` or `on_commit` via `catalog.buffer_manager` and
/// `catalog.page_allocator` automatically participate in the active page-level rollback journal.
pub trait SecondaryIndex: fmt::Debug + Send + Sync {
    /// Returns the persistent catalog descriptor for this secondary index.
    fn meta(&self) -> &SecondaryIndexMeta;

    /// Applies an incremental graph mutation event inside the active write transaction.
    fn on_event(&self, event: &MutationEvent, catalog: &GraphCatalog) -> Result<()>;

    /// Called right before the write transaction commits (e.g., to flush buffered index state).
    fn on_commit(&self, _catalog: &GraphCatalog) -> Result<()> {
        Ok(())
    }

    /// Called after a write transaction rolls back (e.g., to discard/reload in-memory index caches).
    fn on_rollback(&self, _catalog: &GraphCatalog) -> Result<()> {
        Ok(())
    }
}
