//! HTTP/JSON server wrapper for TucoDB.
//!
//! Exposes a multi-graph (`--data-dir`) or single-graph HTTP/JSON + NDJSON streaming API over
//! TucoDB's embedded [`Database`], with scoped API token authentication, online snapshots,
//! disconnect-driven query cancellation, and graceful lock-releasing shutdown.

pub mod auth;
pub mod cli;
pub mod codec;
pub mod db_manager;
pub mod error;
pub mod routes;
pub mod snapshot;
pub mod state;
pub mod storage;
pub mod stream;

#[cfg(feature = "ui")]
pub mod ui;

#[cfg(feature = "mcp")]
pub mod mcp;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::{Database, DatabaseConfig};

pub use auth::{AuthIdentity, AuthProvider, TokenMetadata, TokenRole, TokenStore};
pub use codec::OutputFormat;
pub use db_manager::{
    BufferPoolMetrics, DEFAULT_DB_NAME, DatabaseEntry, DatabaseManager, ManagerMetrics,
    MultiDbOptions, NamespaceEntry, join_db_name, split_namespace, validate_db_name,
    validate_namespace_name,
};
pub use error::ApiError;
pub use state::{AppState, DEFAULT_PORT, DEFAULT_UI_PORT, ServerConfig};
pub use storage::{GraphStore, PulledGraph};

/// Handle to a running background TucoDB HTTP server.
pub struct ServerHandle {
    addr: SocketAddr,
    state: Arc<AppState>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join_handle: Option<JoinHandle<()>>,
    reaper_handle: Option<JoinHandle<()>>,
}

impl ServerHandle {
    /// Returns the actual bound socket address (useful when binding to port `0`).
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the base HTTP URL (e.g. `http://127.0.0.1:7687`).
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Returns a reference to the shared server state.
    pub fn state(&self) -> &Arc<AppState> {
        &self.state
    }

    /// Gracefully shuts down the HTTP listener, drains or cancels active queries, flushes dirty
    /// pages, and drops all [`Database`] handles so OS file locks are released before returning.
    pub async fn shutdown(mut self) {
        self.state.mark_draining();
        if let Some(reaper) = self.reaper_handle.take() {
            reaper.abort();
            let _ = reaper.await;
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(mut handle) = self.join_handle.take() {
            let grace = self.state.config.shutdown_grace;
            tokio::select! {
                _ = &mut handle => {}
                _ = tokio::time::sleep(grace) => {
                    self.state.cancel_all_inflight();
                    let _ = tokio::time::timeout(Duration::from_secs(2), &mut handle).await;
                }
            }
        }
        let manager = Arc::clone(&self.state.db_manager);
        let flush = self.state.config.flush_on_shutdown;
        let _ = tokio::task::spawn_blocking(move || {
            manager.shutdown_all_with_flush(flush);
        })
        .await;
    }
}

/// Starts a TucoDB HTTP server in single-database mode wrapping an already-opened [`Arc<Database>`].
pub async fn start_server_single(
    db: Arc<Database>,
    config: ServerConfig,
) -> Result<ServerHandle, ApiError> {
    let tokens = Arc::new(TokenStore::new(config.admin_token.as_deref(), None)?);
    let manager = Arc::new(DatabaseManager::single(db));
    start_server_with_parts(manager, tokens, config).await
}

/// Starts a TucoDB HTTP server in multi-database (`--data-dir`) mode.
pub async fn start_server_multi(
    data_dir: PathBuf,
    db_config: DatabaseConfig,
    config: ServerConfig,
) -> Result<ServerHandle, ApiError> {
    let token_path = data_dir.join("_server").join("tokens.json");
    let tokens = Arc::new(TokenStore::new(
        config.admin_token.as_deref(),
        Some(token_path),
    )?);
    let manager = Arc::new(DatabaseManager::multi(data_dir, db_config)?);
    start_server_with_parts(manager, tokens, config).await
}

/// Starts the HTTP server with an explicitly constructed [`DatabaseManager`] and [`TokenStore`].
pub async fn start_server_with_parts(
    db_manager: Arc<DatabaseManager>,
    tokens: Arc<TokenStore>,
    config: ServerConfig,
) -> Result<ServerHandle, ApiError> {
    start_server_with_auth(db_manager, tokens, config).await
}

/// Starts the HTTP server with an explicitly constructed [`DatabaseManager`] and pluggable
/// [`AuthProvider`].
pub async fn start_server_with_auth(
    db_manager: Arc<DatabaseManager>,
    auth: Arc<dyn AuthProvider>,
    config: ServerConfig,
) -> Result<ServerHandle, ApiError> {
    if !config.bind_addr.ip().is_loopback()
        && !auth.is_auth_enabled()
        && !config.allow_unauthenticated
    {
        return Err(ApiError::bad_request(
            "AUTH_REQUIRED_FOR_NON_LOOPBACK",
            format!(
                "Refusing to bind to non-loopback address '{}' without authentication enabled; configure an admin token or pass allow_unauthenticated",
                config.bind_addr
            ),
        ));
    }

    let listener = TcpListener::bind(config.bind_addr).await.map_err(|e| {
        ApiError::internal(format!("Failed to bind to '{}': {e}", config.bind_addr))
    })?;
    let addr = listener
        .local_addr()
        .map_err(|e| ApiError::internal(format!("Failed to inspect bound socket address: {e}")))?;

    let state = Arc::new(AppState::with_auth(db_manager, auth, config));
    let app = routes::build_router(Arc::clone(&state));

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server_state = Arc::clone(&state);
    let join_handle = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            server_state.cancel_all_inflight();
        });
        let _ = server.await;
    });

    let reaper_handle = state.db_manager.idle_ttl().map(|ttl| {
        let manager = Arc::clone(&state.db_manager);
        let interval = (ttl / 2).clamp(Duration::from_millis(50), Duration::from_secs(30));
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let mgr = Arc::clone(&manager);
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = mgr.evict_idle();
                })
                .await;
            }
        })
    });

    Ok(ServerHandle {
        addr,
        state,
        shutdown_tx: Some(shutdown_tx),
        join_handle: Some(join_handle),
        reaper_handle,
    })
}
