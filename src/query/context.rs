use std::sync::Arc;

use crate::catalog::GraphCatalog;
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_id::BindingId;

/// Execution context passed through Volcano iterator pipelines.
/// Wraps the shared `BindingId` and `Binding` buffers to avoid per-row allocations.
pub struct ExecutionContext {
    pub graph_id: u32,
    pub binding_id: BindingId,
    pub binding: Binding,
    pub catalog: Arc<GraphCatalog>,
    pub interruption_requested: bool,
}

impl ExecutionContext {
    pub fn new(catalog: Arc<GraphCatalog>, binding_id_size: usize, var_count: usize) -> Self {
        let graph_id = catalog.graph_id;
        Self {
            graph_id,
            binding_id: BindingId::new(binding_id_size),
            binding: Binding::new(var_count),
            catalog,
            interruption_requested: false,
        }
    }

    #[inline]
    pub fn check_interrupted(&self) -> crate::error::Result<()> {
        if self.interruption_requested {
            Err(crate::error::DatabaseError::Io(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Query execution interrupted",
            )))
        } else {
            Ok(())
        }
    }
}
