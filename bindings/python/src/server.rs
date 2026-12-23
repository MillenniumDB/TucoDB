//! Embedded HTTP server for the Python bindings (`tucodb.Server` / `tucodb.serve`).
//!
//! Runs `tucodb::server` on a dedicated OS thread owning a Tokio runtime, so the GIL is released
//! while serving. A server can either own a database opened from a path, or share an already-open
//! [`crate::PyDatabase`] handle (zero lock conflicts: both hold an `Arc<Database>`).

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyAny;

use tokio::sync::oneshot;
use tucodb::server::{ServerConfig, start_server_multi, start_server_single};
use tucodb::{Database, DatabaseConfig};

use crate::PyDatabase;
use crate::errors::to_py_err;

/// Where the server's database handle(s) come from.
enum Source {
    /// An already-open `Database` shared with Python; the owner controls durability, so shutdown
    /// must not flush (flushing would block on an owner-held write transaction).
    Shared(Arc<Database>),
    /// A database opened from a path and owned by the server; shutdown flushes and releases locks.
    Owned(Arc<Database>),
    /// Multi-graph mode backed by a data directory.
    Multi(PathBuf, DatabaseConfig),
}

#[allow(clippy::too_many_arguments)]
fn build_config(
    host: &str,
    port: u16,
    admin_token: Option<String>,
    allow_unauthenticated: bool,
    timeout_ms: Option<u64>,
    max_timeout_ms: Option<u64>,
    max_concurrent: Option<usize>,
    max_upload_mb: Option<usize>,
    cors_origins: Option<Vec<String>>,
    ui: bool,
    flush_on_shutdown: bool,
) -> PyResult<(ServerConfig, SocketAddr)> {
    let ip: IpAddr = host
        .parse()
        .map_err(|_| PyValueError::new_err(format!("Invalid host IP address: {host:?}")))?;
    let mut cfg = ServerConfig::default()
        .with_bind_addr(SocketAddr::new(ip, port))
        .with_allow_unauthenticated(allow_unauthenticated)
        .with_serve_ui(ui)
        .with_flush_on_shutdown(flush_on_shutdown);
    if let Some(token) = admin_token {
        cfg = cfg.with_admin_token(token);
    }
    if let Some(ms) = timeout_ms {
        cfg = cfg.with_default_timeout(Duration::from_millis(ms));
    }
    if let Some(ms) = max_timeout_ms {
        cfg = cfg.with_max_timeout(Duration::from_millis(ms));
    }
    if let Some(n) = max_concurrent {
        cfg = cfg.with_max_concurrent_queries(n);
    }
    if let Some(mb) = max_upload_mb {
        cfg = cfg.with_max_upload_bytes(mb.saturating_mul(1024 * 1024));
    }
    if let Some(origins) = cors_origins {
        cfg = cfg.with_cors_origins(origins);
    }
    Ok((cfg, SocketAddr::new(ip, port)))
}

/// A running embedded TucoDB HTTP server.
///
/// Use as a context manager (`with tucodb.Server(path, port=0) as srv:`) or call `srv.stop()`.
/// Shutdown cancels in-flight queries, releases database handles, and (for server-owned databases)
/// flushes dirty pages and releases OS file locks before returning.
///
/// Warning: do not `os.fork()` (or use `multiprocessing` with the `fork` start method) after
/// starting a server — the child inherits a broken Tokio thread pool. Run one server process and
/// connect to it from workers instead.
#[pyclass(name = "Server")]
pub struct PyServer {
    addr: SocketAddr,
    url: String,
    ui_enabled: bool,
    read_only: bool,
    shutdown_tx: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl PyServer {
    fn start(py: Python<'_>, source: Source, cfg: ServerConfig, read_only: bool) -> PyResult<Self> {
        let ui_enabled = cfg!(feature = "ui") && cfg.serve_ui;
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<SocketAddr, String>>();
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

        let startup = py
            .allow_threads(move || ready_rx.recv())
            .map_err(|_| PyRuntimeError::new_err("Server thread exited before startup"))?;
        let addr = match startup {
            Ok(addr) => addr,
            Err(msg) => {
                let _ = thread.join();
                return Err(PyRuntimeError::new_err(msg));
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

    fn stop_impl(&mut self, py: Python<'_>) -> PyResult<()> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            py.allow_threads(move || {
                let _ = thread.join();
            });
        }
        Ok(())
    }
}

#[pymethods]
impl PyServer {
    /// Starts an embedded server around a path, an open `Database`, or a `--data-dir` directory.
    #[new]
    #[pyo3(signature = (
        path_or_db=None,
        *,
        host="127.0.0.1",
        port=7687,
        read_only=false,
        create_if_missing=false,
        buffer_pool_mb=64,
        admin_token=None,
        allow_unauthenticated=false,
        timeout_ms=None,
        max_timeout_ms=None,
        max_concurrent=None,
        max_upload_mb=None,
        cors_origins=None,
        data_dir=None,
        ui=false,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        path_or_db: Option<Bound<'_, PyAny>>,
        host: &str,
        port: u16,
        read_only: bool,
        create_if_missing: bool,
        buffer_pool_mb: usize,
        admin_token: Option<String>,
        allow_unauthenticated: bool,
        timeout_ms: Option<u64>,
        max_timeout_ms: Option<u64>,
        max_concurrent: Option<usize>,
        max_upload_mb: Option<usize>,
        cors_origins: Option<Vec<String>>,
        data_dir: Option<PathBuf>,
        ui: bool,
    ) -> PyResult<Self> {
        if ui && !cfg!(feature = "ui") {
            return Err(PyRuntimeError::new_err(
                "Admin UI requested (ui=True) but this tucodb build lacks the 'ui' feature",
            ));
        }

        if let Some(dir) = data_dir {
            if path_or_db.is_some() {
                return Err(PyValueError::new_err(
                    "Pass either path_or_db or data_dir, not both",
                ));
            }
            let db_cfg = DatabaseConfig::default()
                .with_read_only(read_only)
                .with_buffer_pool_mb(buffer_pool_mb);
            let (cfg, _) = build_config(
                host,
                port,
                admin_token,
                allow_unauthenticated,
                timeout_ms,
                max_timeout_ms,
                max_concurrent,
                max_upload_mb,
                cors_origins,
                ui,
                true,
            )?;
            return Self::start(py, Source::Multi(dir, db_cfg), cfg, read_only);
        }

        let obj = path_or_db.ok_or_else(|| {
            PyValueError::new_err("Provide a path, an open Database, or data_dir")
        })?;

        // Share an already-open Database handle if one was passed.
        if let Ok(db) = obj.extract::<PyRef<'_, PyDatabase>>() {
            let handle = db.shared_handle()?;
            let ro = db.is_read_only();
            let (cfg, _) = build_config(
                host,
                port,
                admin_token,
                allow_unauthenticated,
                timeout_ms,
                max_timeout_ms,
                max_concurrent,
                max_upload_mb,
                cors_origins,
                ui,
                false,
            )?;
            return Self::start(py, Source::Shared(handle), cfg, ro);
        }

        // Otherwise treat the argument as a filesystem path owned by the server.
        let path: PathBuf = obj.extract().map_err(|_| {
            PyValueError::new_err("path_or_db must be a path, an open Database, or use data_dir")
        })?;
        let db_cfg = DatabaseConfig::default()
            .with_read_only(read_only)
            .with_buffer_pool_mb(buffer_pool_mb);
        let open_path = path.clone();
        let db = py
            .allow_threads(move || {
                if create_if_missing {
                    Database::open_or_create_with_config(&open_path, db_cfg)
                } else {
                    Database::open_with_config(&open_path, db_cfg)
                }
            })
            .map_err(to_py_err)?;
        let (cfg, _) = build_config(
            host,
            port,
            admin_token,
            allow_unauthenticated,
            timeout_ms,
            max_timeout_ms,
            max_concurrent,
            max_upload_mb,
            cors_origins,
            ui,
            true,
        )?;
        Self::start(py, Source::Owned(Arc::new(db)), cfg, read_only)
    }

    /// The base URL the server is listening on (e.g. `http://127.0.0.1:7687`).
    #[getter]
    fn url(&self) -> String {
        self.url.clone()
    }

    /// The Admin UI URL (e.g. `http://127.0.0.1:7687/ui/`), or `None` if `ui=False`.
    #[getter]
    fn ui_url(&self) -> Option<String> {
        self.ui_enabled.then(|| format!("{}/ui/", self.url))
    }

    /// Whether the embedded Admin UI is enabled on this server.
    #[getter]
    fn ui_enabled(&self) -> bool {
        self.ui_enabled
    }

    /// The actual bound port (useful when started with `port=0`).
    #[getter]
    fn port(&self) -> u16 {
        self.addr.port()
    }

    #[getter]
    fn host(&self) -> String {
        self.addr.ip().to_string()
    }

    #[getter]
    fn read_only(&self) -> bool {
        self.read_only
    }

    #[getter]
    fn is_running(&self) -> bool {
        self.shutdown_tx.is_some()
    }

    /// Gracefully shuts down the server and releases its database handles (and OS file locks for
    /// server-owned databases). Idempotent.
    fn stop(&mut self, py: Python<'_>) -> PyResult<()> {
        self.stop_impl(py)
    }

    /// Alias for :meth:`stop`.
    fn close(&mut self, py: Python<'_>) -> PyResult<()> {
        self.stop_impl(py)
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyResult<PyRef<'_, Self>> {
        if slf.shutdown_tx.is_none() {
            return Err(PyRuntimeError::new_err("Server is stopped"));
        }
        Ok(slf)
    }

    fn __exit__(
        &mut self,
        py: Python<'_>,
        _exc_type: Option<Bound<'_, PyAny>>,
        _exc_value: Option<Bound<'_, PyAny>>,
        _traceback: Option<Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        self.stop_impl(py)?;
        Ok(false)
    }

    fn __repr__(&self) -> String {
        format!(
            "Server(url={:?}, read_only={}, running={})",
            self.url,
            self.read_only,
            self.shutdown_tx.is_some()
        )
    }
}

/// Runs an embedded server in the foreground, blocking until interrupted (`Ctrl+C`).
///
/// Releases the GIL while serving and polls Python signals so `KeyboardInterrupt` triggers a
/// graceful shutdown. Accepts the same arguments as :class:`Server`.
#[pyfunction]
#[pyo3(signature = (
    path_or_db=None,
    *,
    host="127.0.0.1",
    port=7687,
    read_only=false,
    create_if_missing=false,
    buffer_pool_mb=64,
    admin_token=None,
    allow_unauthenticated=false,
    timeout_ms=None,
    max_timeout_ms=None,
    max_concurrent=None,
    max_upload_mb=None,
    cors_origins=None,
    data_dir=None,
    ui=false,
))]
#[allow(clippy::too_many_arguments)]
pub fn serve(
    py: Python<'_>,
    path_or_db: Option<Bound<'_, PyAny>>,
    host: &str,
    port: u16,
    read_only: bool,
    create_if_missing: bool,
    buffer_pool_mb: usize,
    admin_token: Option<String>,
    allow_unauthenticated: bool,
    timeout_ms: Option<u64>,
    max_timeout_ms: Option<u64>,
    max_concurrent: Option<usize>,
    max_upload_mb: Option<usize>,
    cors_origins: Option<Vec<String>>,
    data_dir: Option<PathBuf>,
    ui: bool,
) -> PyResult<()> {
    let mut server = PyServer::new(
        py,
        path_or_db,
        host,
        port,
        read_only,
        create_if_missing,
        buffer_pool_mb,
        admin_token,
        allow_unauthenticated,
        timeout_ms,
        max_timeout_ms,
        max_concurrent,
        max_upload_mb,
        cors_origins,
        data_dir,
        ui,
    )?;
    eprintln!(
        "TucoDB server listening on {} (read_only={})",
        server.url, server.read_only
    );
    if let Some(ui_url) = server.ui_url() {
        eprintln!("Admin UI available at {ui_url}");
    }
    let result = loop {
        if let Err(e) = py.check_signals() {
            break Err(e);
        }
        py.allow_threads(|| std::thread::sleep(Duration::from_millis(100)));
    };
    server.stop_impl(py)?;
    result
}
