use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::auth::{AuthProvider, TokenStore};
use super::db_manager::DatabaseManager;
use super::error::ApiError;

pub const DEFAULT_PORT: u16 = 7687;
/// Port of `tucodb ui`, unless another program uses it.
pub const DEFAULT_UI_PORT: u16 = 7688;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_MAX_TIMEOUT_MS: u64 = 300_000;
pub const DEFAULT_MAX_JSON_BODY_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MAX_UPLOAD_BYTES: usize = 1024 * 1024 * 1024;

/// Configuration for launching a TucoDB HTTP server instance.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Address and port to bind (defaults to `127.0.0.1:7687`). Use port `0` for an ephemeral port.
    pub bind_addr: SocketAddr,
    /// Optional bootstrap admin bearer token.
    pub admin_token: Option<String>,
    /// Explicitly allow binding to a non-loopback address without authentication enabled.
    pub allow_unauthenticated: bool,
    /// Default per-request query/mutation timeout.
    pub default_timeout: Duration,
    /// Maximum allowed per-request timeout.
    pub max_timeout: Duration,
    /// Maximum concurrent query/mutation executions across the server.
    pub max_concurrent_queries: usize,
    /// Maximum JSON request body size in bytes.
    pub max_json_body_bytes: usize,
    /// Maximum binary upload body size (`.qm` bulk imports and `.tar` snapshots).
    pub max_upload_bytes: usize,
    /// Allowed CORS origins (empty = CORS headers disabled). Use `["*"]` to allow any origin.
    pub cors_origins: Vec<String>,
    /// Grace window during shutdown before cancelling remaining in-flight operations.
    pub shutdown_grace: Duration,
    /// Whether shutdown flushes dirty pages before dropping database handles. Set to `false` when
    /// embedding a server around an already-open `Database` whose owner controls durability:
    /// flushing acquires the exclusive write gate and would block on an owner-held write tx.
    pub flush_on_shutdown: bool,
    /// Serve the embedded web UI at `/ui` (only effective when compiled with the `ui` feature).
    pub serve_ui: bool,
    /// Allow the MCP `execute` (write) tool. MCP is read-only by default (`mcp` feature).
    pub mcp_allow_writes: bool,
    /// Optional cap on the number of rows materialized by non-streaming `POST /v1/query`
    /// responses (JSON/CSV). Queries exceeding this limit abort immediately with `413` instead of
    /// buffering unbounded rows in memory. `None` = unlimited.
    pub max_result_rows: Option<usize>,
    /// Optional cap on rows returned by MCP `query` / search tool calls. When exceeded, stops
    /// streaming immediately and marks `"truncated": true` in the tool output. Falls back to
    /// `max_result_rows` when `None`.
    pub mcp_max_result_rows: Option<usize>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_PORT),
            admin_token: None,
            allow_unauthenticated: false,
            default_timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
            max_timeout: Duration::from_millis(DEFAULT_MAX_TIMEOUT_MS),
            max_concurrent_queries: (cores * 2).max(4),
            max_json_body_bytes: DEFAULT_MAX_JSON_BODY_BYTES,
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
            cors_origins: Vec::new(),
            shutdown_grace: Duration::from_secs(5),
            flush_on_shutdown: true,
            serve_ui: false,
            mcp_allow_writes: false,
            max_result_rows: None,
            mcp_max_result_rows: None,
        }
    }
}

impl ServerConfig {
    pub fn with_bind_addr(mut self, addr: SocketAddr) -> Self {
        self.bind_addr = addr;
        self
    }

    pub fn with_admin_token(mut self, token: impl Into<String>) -> Self {
        self.admin_token = Some(token.into());
        self
    }

    pub fn with_allow_unauthenticated(mut self, allow: bool) -> Self {
        self.allow_unauthenticated = allow;
        self
    }

    pub fn with_default_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    pub fn with_max_timeout(mut self, timeout: Duration) -> Self {
        self.max_timeout = timeout;
        self
    }

    pub fn with_max_concurrent_queries(mut self, limit: usize) -> Self {
        self.max_concurrent_queries = limit.max(1);
        self
    }

    pub fn with_max_upload_bytes(mut self, limit: usize) -> Self {
        self.max_upload_bytes = limit;
        self
    }

    pub fn with_cors_origins(mut self, origins: Vec<String>) -> Self {
        self.cors_origins = origins;
        self
    }

    pub fn with_flush_on_shutdown(mut self, flush: bool) -> Self {
        self.flush_on_shutdown = flush;
        self
    }

    pub fn with_serve_ui(mut self, serve: bool) -> Self {
        self.serve_ui = serve;
        self
    }

    pub fn with_mcp_allow_writes(mut self, allow: bool) -> Self {
        self.mcp_allow_writes = allow;
        self
    }

    pub fn with_max_result_rows(mut self, max_rows: usize) -> Self {
        self.max_result_rows = Some(max_rows.max(1));
        self
    }

    pub fn with_mcp_max_result_rows(mut self, max_rows: usize) -> Self {
        self.mcp_max_result_rows = Some(max_rows.max(1));
        self
    }

    /// Returns the effective row cap for MCP `query` tool calls.
    pub fn effective_mcp_max_result_rows(&self) -> Option<usize> {
        self.mcp_max_result_rows.or(self.max_result_rows)
    }
}

/// Shared runtime state held by all Axum route handlers.
pub struct AppState {
    pub db_manager: Arc<DatabaseManager>,
    pub auth: Arc<dyn AuthProvider>,
    pub concurrency: Arc<Semaphore>,
    pub config: ServerConfig,
    draining: AtomicBool,
    active_cancels: Mutex<Vec<Weak<AtomicBool>>>,
}

impl AppState {
    pub fn new(
        db_manager: Arc<DatabaseManager>,
        tokens: Arc<TokenStore>,
        config: ServerConfig,
    ) -> Self {
        Self::with_auth(db_manager, tokens, config)
    }

    pub fn with_auth(
        db_manager: Arc<DatabaseManager>,
        auth: Arc<dyn AuthProvider>,
        config: ServerConfig,
    ) -> Self {
        let concurrency = Arc::new(Semaphore::new(config.max_concurrent_queries.max(1)));
        Self {
            db_manager,
            auth,
            concurrency,
            config,
            draining: AtomicBool::new(false),
            active_cancels: Mutex::new(Vec::new()),
        }
    }

    /// Marks the server as draining (causes `GET /v1/health` to return `503 Service Unavailable`
    /// so load balancers stop routing new traffic during graceful shutdown).
    pub fn mark_draining(&self) {
        self.draining.store(true, Ordering::Release);
    }

    /// Returns `true` once graceful shutdown draining has begun.
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    /// Returns the number of currently available concurrency slots.
    pub fn available_concurrency_permits(&self) -> usize {
        self.concurrency.available_permits()
    }

    /// Computes the effective timeout for a request, clamping to `[1ms, max_timeout]`.
    pub fn effective_timeout(&self, requested_ms: Option<u64>) -> Duration {
        let raw = requested_ms
            .map(Duration::from_millis)
            .unwrap_or(self.config.default_timeout);
        let min = Duration::from_millis(1);
        raw.clamp(min, self.config.max_timeout.max(min))
    }

    /// Acquires a concurrency slot, waiting briefly or failing with `503` if closed.
    pub async fn acquire_permit(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        Arc::clone(&self.concurrency)
            .acquire_owned()
            .await
            .map_err(|_| ApiError::service_unavailable("SHUTTING_DOWN", "Server is shutting down"))
    }

    /// Registers a new cooperative cancellation token tracked for graceful shutdown.
    pub fn new_cancel_token(&self) -> Arc<AtomicBool> {
        let token = Arc::new(AtomicBool::new(false));
        let mut guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|w| w.strong_count() > 0);
        guard.push(Arc::downgrade(&token));
        token
    }

    /// Signals cancellation to all currently active queries/streams/mutations.
    pub fn cancel_all_inflight(&self) {
        let guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for weak in guard.iter() {
            if let Some(tok) = weak.upgrade() {
                tok.store(true, Ordering::Relaxed);
            }
        }
    }
}
