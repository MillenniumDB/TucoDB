//! Embedded HTTP server for the Node.js bindings (`Server` / `serve` / `ui`).
//!
//! Runs `tucodb::server` on a dedicated OS thread owning a Tokio runtime, so the Node.js event
//! loop stays completely unblocked. Can own a graph path, share an open [`JsDatabase`] handle
//! (zero lock conflicts), or run in multi-graph + namespace mode via `dataDir`.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use napi::bindgen_prelude::Either;
use napi::{Error, Result, Status};
use napi_derive::napi;
use tokio::sync::oneshot;
use tucodb::server::{ServerConfig, start_server_multi, start_server_single};
use tucodb::{Database, DatabaseConfig};

use crate::JsDatabase;
use crate::errors::to_napi_err;

/// Options accepted by `new Server(pathOrDb?, options?)` and `serve(pathOrDb?, options?)`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ServerOptions {
    /// Bind address (default: `"127.0.0.1"`).
    pub host: Option<String>,
    /// Bind port (default: `7687`; `0` picks an ephemeral port).
    pub port: Option<u32>,
    /// Open database(s) in read-only mode.
    pub read_only: Option<bool>,
    /// Create the graph folder if missing (single-graph path mode).
    pub create_if_missing: Option<bool>,
    /// Page buffer pool size per database in MB (default: `64`).
    pub buffer_pool_mb: Option<u32>,
    /// Bootstrap admin bearer token.
    pub admin_token: Option<String>,
    /// Allow binding to a non-loopback address without authentication.
    pub allow_unauthenticated: Option<bool>,
    /// Default per-request query timeout in ms.
    pub timeout_ms: Option<u32>,
    /// Maximum per-request query timeout in ms.
    pub max_timeout_ms: Option<u32>,
    /// Maximum concurrent query/mutation workers.
    pub max_concurrent: Option<u32>,
    /// Maximum upload size in MB for `.qm`/snapshot imports (default: 1024; `0` = unlimited).
    pub max_upload_mb: Option<u32>,
    /// Allowed CORS origins (use `["*"]` for any origin).
    pub cors_origins: Option<Vec<String>>,
    /// Run in multi-graph + namespace mode backed by this directory.
    pub data_dir: Option<String>,
    /// Serve the embedded Admin UI at `/ui/`.
    pub ui: Option<bool>,
}

enum Source {
    Shared(Arc<Database>),
    Owned(Arc<Database>),
    Multi(PathBuf, DatabaseConfig),
}

fn build_config(opts: &ServerOptions, flush_on_shutdown: bool) -> Result<ServerConfig> {
    let host_str = opts.host.as_deref().unwrap_or("127.0.0.1");
    let ip: IpAddr = host_str.parse().map_err(|_| {
        Error::new(
            Status::InvalidArg,
            format!("Invalid host IP address: '{host_str}'"),
        )
    })?;
    let port_raw = opts.port.unwrap_or(7687);
    let port = u16::try_from(port_raw).map_err(|_| {
        Error::new(
            Status::InvalidArg,
            format!("Invalid port number: {port_raw} (expected 0..=65535)"),
        )
    })?;
    let ui = opts.ui.unwrap_or(false);
    if ui && !cfg!(feature = "ui") {
        return Err(Error::new(
            Status::GenericFailure,
            "Admin UI requested (ui: true) but this addon was built without the 'ui' feature",
        ));
    }

    let mut cfg = ServerConfig::default()
        .with_bind_addr(SocketAddr::new(ip, port))
        .with_allow_unauthenticated(opts.allow_unauthenticated.unwrap_or(false))
        .with_serve_ui(ui)
        .with_flush_on_shutdown(flush_on_shutdown);
    if let Some(ref token) = opts.admin_token {
        cfg = cfg.with_admin_token(token.clone());
    }
    if let Some(ms) = opts.timeout_ms {
        cfg = cfg.with_default_timeout(Duration::from_millis(ms as u64));
    }
    if let Some(ms) = opts.max_timeout_ms {
        cfg = cfg.with_max_timeout(Duration::from_millis(ms as u64));
    }
    if let Some(n) = opts.max_concurrent {
        cfg = cfg.with_max_concurrent_queries(n as usize);
    }
    if let Some(mb) = opts.max_upload_mb {
        cfg = cfg.with_max_upload_bytes((mb as usize).saturating_mul(1024 * 1024));
    }
    if let Some(ref origins) = opts.cors_origins {
        cfg = cfg.with_cors_origins(origins.clone());
    }
    Ok(cfg)
}

/// A running embedded TucoDB HTTP server (optionally serving the Admin UI at `/ui/`).
#[napi(js_name = "Server")]
pub struct JsServer {
    addr: SocketAddr,
    url: String,
    ui_enabled: bool,
    read_only: bool,
    shutdown_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl JsServer {
    fn start(source: Source, cfg: ServerConfig, read_only: bool) -> Result<Self> {
        let ui_enabled = cfg!(feature = "ui") && cfg.serve_ui;
        let (ready_tx, ready_rx) =
            std::sync::mpsc::channel::<std::result::Result<SocketAddr, String>>();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        let thread = std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("Failed to build Tokio runtime: {e}")));
                    return;
                }
            };
            rt.block_on(async move {
                let started = match source {
                    Source::Shared(db) | Source::Owned(db) => start_server_single(db, cfg).await,
                    Source::Multi(dir, db_cfg) => start_server_multi(dir, db_cfg, cfg).await,
                };
                match started {
                    Ok(handle) => {
                        let _ = ready_tx.send(Ok(handle.addr()));
                        let _ = shutdown_rx.await;
                        handle.shutdown().await;
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.message));
                    }
                }
            });
        });

        let startup = ready_rx.recv().map_err(|_| {
            Error::new(
                Status::GenericFailure,
                "Server thread exited before startup",
            )
        })?;
        let addr = match startup {
            Ok(addr) => addr,
            Err(msg) => {
                let _ = thread.join();
                return Err(Error::new(Status::GenericFailure, msg));
            }
        };

        Ok(Self {
            url: format!("http://{addr}"),
            addr,
            ui_enabled,
            read_only,
            shutdown_tx: Some(shutdown_tx),
            thread: Some(thread),
        })
    }

    fn stop_impl(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for JsServer {
    fn drop(&mut self) {
        self.stop_impl();
    }
}

#[napi]
impl JsServer {
    /// Starts an embedded server around a graph path, an open `Database`, or `options.dataDir`.
    #[napi(constructor)]
    pub fn new(
        path_or_db: Option<Either<String, &JsDatabase>>,
        options: Option<ServerOptions>,
    ) -> Result<Self> {
        let opts = options.unwrap_or_default();
        let read_only = opts.read_only.unwrap_or(false);
        let buffer_pool_mb = opts.buffer_pool_mb.unwrap_or(64) as usize;

        if let Some(ref dir) = opts.data_dir {
            if path_or_db.is_some() {
                return Err(Error::new(
                    Status::InvalidArg,
                    "Pass either pathOrDb or options.dataDir, not both",
                ));
            }
            let db_cfg = DatabaseConfig::default()
                .with_read_only(read_only)
                .with_buffer_pool_mb(buffer_pool_mb);
            let cfg = build_config(&opts, true)?;
            return Self::start(Source::Multi(PathBuf::from(dir), db_cfg), cfg, read_only);
        }

        let target = path_or_db.ok_or_else(|| {
            Error::new(
                Status::InvalidArg,
                "Provide a graph path, an open Database, or options.dataDir",
            )
        })?;

        match target {
            Either::B(db) => {
                let handle = db.shared_handle()?;
                let ro = db.is_read_only_inner();
                let cfg = build_config(&opts, false)?;
                Self::start(Source::Shared(handle), cfg, ro)
            }
            Either::A(path) => {
                let db_cfg = DatabaseConfig::default()
                    .with_read_only(read_only)
                    .with_buffer_pool_mb(buffer_pool_mb);
                let db = if opts.create_if_missing.unwrap_or(false) {
                    Database::open_or_create_with_config(&path, db_cfg)
                } else {
                    Database::open_with_config(&path, db_cfg)
                }
                .map_err(to_napi_err)?;
                let cfg = build_config(&opts, true)?;
                Self::start(Source::Owned(Arc::new(db)), cfg, read_only)
            }
        }
    }

    /// Base HTTP URL the server is listening on (e.g. `http://127.0.0.1:7687`).
    #[napi(getter)]
    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Admin UI URL (e.g. `http://127.0.0.1:7687/ui/`), or `null` if `ui` is disabled.
    #[napi(getter)]
    pub fn ui_url(&self) -> Option<String> {
        self.ui_enabled.then(|| format!("{}/ui/", self.url))
    }

    /// Whether the embedded Admin UI is enabled.
    #[napi(getter)]
    pub fn ui_enabled(&self) -> bool {
        self.ui_enabled
    }

    #[napi(getter)]
    pub fn host(&self) -> String {
        self.addr.ip().to_string()
    }

    #[napi(getter)]
    pub fn port(&self) -> u32 {
        self.addr.port() as u32
    }

    #[napi(getter)]
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    #[napi(getter)]
    pub fn is_running(&self) -> bool {
        self.shutdown_tx.is_some()
    }

    /// Gracefully shuts down the server and releases database handles and OS file locks. Idempotent.
    #[napi]
    pub fn stop(&mut self) {
        self.stop_impl();
    }

    /// Alias for `stop()`.
    #[napi]
    pub fn close(&mut self) {
        self.stop_impl();
    }
}

/// Starts an embedded TucoDB HTTP server and returns its `Server` handle.
#[napi]
pub fn serve(
    path_or_db: Option<Either<String, &JsDatabase>>,
    options: Option<ServerOptions>,
) -> Result<JsServer> {
    JsServer::new(path_or_db, options)
}
