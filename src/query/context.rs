use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::catalog::GraphCatalog;
use crate::error::{DatabaseError, Result};
use crate::query::executor::binding::Binding;
use crate::query::executor::binding_id::BindingId;
use crate::query::executor::binding_id_iter::paths::PathStore;
use crate::query::params::Params;

/// Optional external cancellation probe polled periodically by [`ExecutionContext::check_interrupted`].
///
/// Used by single-threaded hosts (such as browser Web Workers reading a `SharedArrayBuffer` flag
/// via `Atomics.load`) to interrupt long-running queries mid-scan without spawning OS threads.
pub type InterruptHook = Arc<dyn Fn() -> bool + Send + Sync>;

/// Poll an installed [`InterruptHook`] once every `1024` interruption checks so hot loops stay
/// fast while still noticing cancellation within tens of microseconds.
const INTERRUPT_HOOK_POLL_MASK: u32 = 0x3FF;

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
    interrupt_hook: Option<InterruptHook>,
    interrupt_poll_counter: AtomicU32,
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
            interrupt_hook: None,
            interrupt_poll_counter: AtomicU32::new(0),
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

    /// Attaches an optional external interrupt probe polled periodically during execution.
    pub fn with_interrupt_hook(mut self, hook: Option<InterruptHook>) -> Self {
        self.interrupt_hook = hook;
        self
    }

    /// Replaces the external interrupt probe on an existing execution context.
    pub fn set_interrupt_hook(&mut self, hook: Option<InterruptHook>) {
        self.interrupt_hook = hook;
    }

    /// Creates an isolated child execution context for nested subqueries (`EXISTS { ... }`),
    /// sharing catalog, parameters, cancellation token, and interrupt hook.
    pub fn clone_for_subquery(&self) -> Self {
        Self {
            graph_id: self.graph_id,
            binding_id: self.binding_id.clone(),
            binding: self.binding.clone(),
            path_store: PathStore::new(),
            catalog: self.catalog.clone(),
            params: self.params.clone(),
            interruption_requested: self.interruption_requested.clone(),
            interrupt_hook: self.interrupt_hook.clone(),
            interrupt_poll_counter: AtomicU32::new(0),
        }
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
        if self.interruption_requested.load(Ordering::Relaxed) {
            return true;
        }
        if let Some(hook) = &self.interrupt_hook {
            let count = self.interrupt_poll_counter.fetch_add(1, Ordering::Relaxed);
            if (count & INTERRUPT_HOOK_POLL_MASK) == 0 && hook() {
                self.interruption_requested.store(true, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    #[inline]
    pub fn check_interrupted(&self) -> Result<()> {
        if self.is_interrupted() {
            Err(DatabaseError::Interrupted)
        } else {
            Ok(())
        }
    }
}
