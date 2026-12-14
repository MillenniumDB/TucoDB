use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::catalog::GraphCatalog;
use crate::error::{DatabaseError, Result};
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_id::BindingId;
use crate::query::executor::binding_id_iter::paths::PathStore;
use crate::query::params::Params;

/// Execution context passed through Volcano iterator pipelines.
/// Wraps the shared `BindingId` and `Binding` buffers to avoid per-row allocations,
/// alongside bound query parameters and a thread-safe cancellation flag.
pub struct ExecutionContext {
    pub graph_id: u32,
    pub binding_id: BindingId,
    pub binding: Binding,
    pub path_store: PathStore,
    pub catalog: Arc<GraphCatalog>,
    pub params: Arc<Params>,
    pub interruption_requested: Arc<AtomicBool>,
}

impl ExecutionContext {
    pub fn new(catalog: Arc<GraphCatalog>, binding_id_size: usize, var_count: usize) -> Self {
        let graph_id = catalog.graph_id;
        Self {
            graph_id,
            binding_id: BindingId::new(binding_id_size),
            binding: Binding::new(var_count),
            path_store: PathStore::new(),
            catalog,
            params: Arc::new(Params::new()),
            interruption_requested: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Attaches bound query parameters to this execution context.
    pub fn with_params(mut self, params: Arc<Params>) -> Self {
        self.params = params;
        self
    }

    /// Attaches an external cancellation flag (e.g. from a timeout, Python Ctrl-C, or JS AbortSignal).
    pub fn with_cancel_token(mut self, token: Arc<AtomicBool>) -> Self {
        self.interruption_requested = token;
        self
    }

    /// Returns a clone of the shared cancellation token that can be triggered from another thread.
    pub fn cancel_token(&self) -> Arc<AtomicBool> {
        self.interruption_requested.clone()
    }

    /// Signals cancellation for the currently executing query.
    pub fn request_interruption(&self) {
        self.interruption_requested.store(true, Ordering::Relaxed);
    }

    /// Returns `true` if cancellation has been requested.
    #[inline]
    pub fn is_interrupted(&self) -> bool {
        self.interruption_requested.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn check_interrupted(&self) -> Result<()> {
        if self.interruption_requested.load(Ordering::Relaxed) {
            Err(DatabaseError::Interrupted)
        } else {
            Ok(())
        }
    }
}
