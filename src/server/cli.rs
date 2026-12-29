//! CLI entrypoints for `tucodb serve`, `tucodb ui`, and `tucodb mcp`.

use std::env;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use std::time::Duration;

use crate::{Database, DatabaseConfig};

use super::{DEFAULT_PORT, DEFAULT_UI_PORT, ServerConfig, start_server_multi, start_server_single};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Prints usage for `tucodb serve`.
pub fn print_serve_usage(prog: &str) {
    eprintln!("{prog} {VERSION} — TucoDB HTTP/JSON server");
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  {prog} [OPTIONS] <db_file>");
    eprintln!("  {prog} [OPTIONS] --data-dir <dir>");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --data-dir <dir>           Run in multi-graph mode backed by <dir>");
    eprintln!("  --host <ip>                Bind address (default: 127.0.0.1)");
    eprintln!("  --port <port>              Bind port (default: {DEFAULT_PORT}, 0 = ephemeral)");
    eprintln!("  --read-only                Open database(s) in read-only mode");
    eprintln!(
        "  --create-if-missing        Create the database file if it does not exist (single mode)"
    );
    eprintln!(
        "  --buffer-pool-mb <MB>      Page buffer pool size per database in MB (default: 64)"
    );
    eprintln!(
        "  --admin-token <token>      Bootstrap admin bearer token (or env TUCODB_ADMIN_TOKEN)"
    );
    eprintln!("  --allow-unauthenticated    Allow binding to non-loopback without auth enabled");
    eprintln!("  --timeout-ms <ms>          Default query timeout in ms (default: 30000)");
    eprintln!("  --max-timeout-ms <ms>      Maximum query timeout in ms (default: 300000)");
    eprintln!("  --max-concurrent <n>       Maximum concurrent query/mutation workers");
    eprintln!(
        "  --max-upload-mb <MB>       Maximum upload size in MB for .qm/snapshot (default: 1024, 0 = unlimited)"
    );
    eprintln!("  --cors-origin <origin>     Allowed CORS origin (repeatable; use '*' for any)");
    eprintln!("  --ui                       Serve the web UI at /ui (requires the 'ui' feature)");
    eprintln!(
        "  --allow-writes             Enable the MCP execute (write) tool (requires the 'mcp' feature)"
    );
    eprintln!("  -h, --help                 Show this help message");
    eprintln!("  -V, --version              Show version information");
}

/// Prints usage for `tucodb ui`.
pub fn print_ui_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  {prog} ui [OPTIONS] <db_file>");
    eprintln!("  {prog} ui [OPTIONS] --data-dir <dir>");
    eprintln!();
    eprintln!("Opens a database (or data directory) in the embedded web UI.");
    eprintln!("Defaults to read-only on 127.0.0.1:{DEFAULT_UI_PORT} and opens /ui.");
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --data-dir <dir>           Open multi-graph mode backed by <dir>");
    eprintln!("  --host <ip>                Bind address (default: 127.0.0.1)");
    eprintln!(
        "  --port <port>              Bind port (default: {DEFAULT_UI_PORT}, or a free one if it is taken)"
    );
    eprintln!("  --read-only                Open database(s) in read-only mode (default)");
    eprintln!("  --read-write               Open database(s) writable instead of read-only");
    eprintln!("  --create-if-missing        Create the database file if it does not exist");
    eprintln!(
        "  --buffer-pool-mb <MB>      Page buffer pool size per database in MB (default: 64)"
    );
    eprintln!(
        "  --admin-token <token>      Bootstrap admin bearer token (or env TUCODB_ADMIN_TOKEN)"
    );
    eprintln!("  --allow-unauthenticated    Allow binding to non-loopback without auth enabled");
    eprintln!("  --no-browser               Print the URL without launching a browser");
    eprintln!("  -h, --help                 Show this help message");
}

struct CliArgs {
    db_file: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    host: IpAddr,
    port: u16,
    read_only: bool,
    create_if_missing: bool,
    buffer_pool_mb: Option<usize>,
    admin_token: Option<String>,
    allow_unauthenticated: bool,
    timeout_ms: Option<u64>,
    max_timeout_ms: Option<u64>,
    max_concurrent: Option<usize>,
    max_upload_mb: Option<usize>,
    cors_origins: Vec<String>,
    serve_ui: bool,
    allow_writes: bool,
    no_browser: bool,
}

fn parse_serve_args(prog: &str, args: &[String]) -> Result<CliArgs, String> {
    let mut db_file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut host: IpAddr = "127.0.0.1".parse().unwrap();
    let mut port: u16 = DEFAULT_PORT;
    let mut read_only = false;
    let mut create_if_missing = false;
    let mut buffer_pool_mb: Option<usize> = None;
    let mut admin_token: Option<String> = env::var("TUCODB_ADMIN_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let mut allow_unauthenticated = false;
    let mut timeout_ms: Option<u64> = None;
    let mut max_timeout_ms: Option<u64> = None;
    let mut max_concurrent: Option<usize> = None;
    let mut max_upload_mb: Option<usize> = None;
    let mut cors_origins: Vec<String> = Vec::new();
    let mut serve_ui = false;
    let mut allow_writes = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let next_val = |flag: &str, idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} requires an argument"))
        };

        match arg {
            "-h" | "--help" => {
                print_serve_usage(prog);
                process::exit(0);
            }
            "-V" | "--version" => {
                println!("{prog} {VERSION}");
                process::exit(0);
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_val("--data-dir", &mut i)?));
            }
            "--host" => {
                let raw = next_val("--host", &mut i)?;
                host = raw
                    .parse::<IpAddr>()
                    .map_err(|_| format!("Invalid IP address for --host: '{raw}'"))?;
            }
            "--port" => {
                let raw = next_val("--port", &mut i)?;
                port = raw
                    .parse::<u16>()
                    .map_err(|_| format!("Invalid port for --port: '{raw}'"))?;
            }
            "--read-only" => read_only = true,
            "--create-if-missing" => create_if_missing = true,
            "--buffer-pool-mb" => {
                let raw = next_val("--buffer-pool-mb", &mut i)?;
                let mb = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "--buffer-pool-mb requires a positive integer".to_string())?;
                buffer_pool_mb = Some(mb);
            }
            "--admin-token" => {
                let raw = next_val("--admin-token", &mut i)?;
                if raw.is_empty() {
                    return Err("--admin-token cannot be empty".into());
                }
                admin_token = Some(raw);
            }
            "--allow-unauthenticated" => allow_unauthenticated = true,
            "--timeout-ms" => {
                let raw = next_val("--timeout-ms", &mut i)?;
                let ms = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "--timeout-ms requires a positive integer".to_string())?;
                timeout_ms = Some(ms);
            }
            "--max-timeout-ms" => {
                let raw = next_val("--max-timeout-ms", &mut i)?;
                let ms =
                    raw.parse::<u64>().ok().filter(|&v| v > 0).ok_or_else(|| {
                        "--max-timeout-ms requires a positive integer".to_string()
                    })?;
                max_timeout_ms = Some(ms);
            }
            "--max-concurrent" => {
                let raw = next_val("--max-concurrent", &mut i)?;
                let n = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "--max-concurrent requires a positive integer".to_string())?;
                max_concurrent = Some(n);
            }
            "--max-upload-mb" => {
                let raw = next_val("--max-upload-mb", &mut i)?;
                let mb = raw
                    .parse::<usize>()
                    .map_err(|_| "--max-upload-mb requires a non-negative integer".to_string())?;
                max_upload_mb = Some(mb);
            }
            "--cors-origin" => {
                cors_origins.push(next_val("--cors-origin", &mut i)?);
            }
            "--ui" => serve_ui = true,
            "--allow-writes" => allow_writes = true,
            other if other.starts_with('-') => {
                return Err(format!("Unknown option '{other}'"));
            }
            pos => {
                if db_file.is_some() {
                    return Err(format!("Unexpected positional argument '{pos}'"));
                }
                db_file = Some(PathBuf::from(pos));
            }
        }
        i += 1;
    }

    match (&db_file, &data_dir) {
        (Some(_), Some(_)) => {
            return Err("Cannot specify both a positional <db_file> and --data-dir".into());
        }
        (None, None) => {
            return Err("Specify either <db_file> or --data-dir <dir>".into());
        }
        _ => {}
    }

    Ok(CliArgs {
        db_file,
        data_dir,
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
        serve_ui,
        allow_writes,
        no_browser: true,
    })
}

/// The port of `tucodb ui` when none is asked for. A browser keeps the history, saved queries and
/// settings of a page by its address, so it is always the same one unless something else uses it.
fn default_ui_port(host: IpAddr) -> u16 {
    match std::net::TcpListener::bind((host, DEFAULT_UI_PORT)) {
        Ok(_) => DEFAULT_UI_PORT,
        Err(_) => 0,
    }
}

fn parse_ui_args(prog: &str, args: &[String]) -> Result<CliArgs, String> {
    let mut db_file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut host: IpAddr = "127.0.0.1".parse().unwrap();
    let mut port: Option<u16> = None;
    let mut read_only = true;
    let mut create_if_missing = false;
    let mut buffer_pool_mb: Option<usize> = None;
    let mut admin_token: Option<String> = env::var("TUCODB_ADMIN_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let mut allow_unauthenticated = false;
    let mut no_browser = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let next_val = |flag: &str, idx: &mut usize| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{flag} requires an argument"))
        };

        match arg {
            "-h" | "--help" => {
                print_ui_usage(prog);
                process::exit(0);
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(next_val("--data-dir", &mut i)?));
            }
            "--host" => {
                let raw = next_val("--host", &mut i)?;
                host = raw
                    .parse::<IpAddr>()
                    .map_err(|_| format!("Invalid IP address for --host: '{raw}'"))?;
            }
            "--port" => {
                let raw = next_val("--port", &mut i)?;
                port = Some(
                    raw.parse::<u16>()
                        .map_err(|_| format!("Invalid port for --port: '{raw}'"))?,
                );
            }
            "--read-only" => read_only = true,
            "--read-write" => read_only = false,
            "--create-if-missing" => create_if_missing = true,
            "--buffer-pool-mb" => {
                let raw = next_val("--buffer-pool-mb", &mut i)?;
                let mb = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "--buffer-pool-mb requires a positive integer".to_string())?;
                buffer_pool_mb = Some(mb);
            }
            "--admin-token" => {
                let raw = next_val("--admin-token", &mut i)?;
                if raw.is_empty() {
                    return Err("--admin-token cannot be empty".into());
                }
                admin_token = Some(raw);
            }
            "--allow-unauthenticated" => allow_unauthenticated = true,
            "--no-browser" => no_browser = true,
            other if other.starts_with('-') => {
                return Err(format!("Unknown option '{other}'"));
            }
            pos => {
                if db_file.is_some() {
                    return Err(format!("Unexpected positional argument '{pos}'"));
                }
                db_file = Some(PathBuf::from(pos));
            }
        }
        i += 1;
    }

    match (&db_file, &data_dir) {
        (Some(_), Some(_)) => {
            return Err("Cannot specify both a positional <db_file> and --data-dir".into());
        }
        (None, None) => {
            return Err("Usage: tucodb ui <db_file> [--port <port>]".into());
        }
        _ => {}
    }

    Ok(CliArgs {
        db_file,
        data_dir,
        host,
        port: port.unwrap_or_else(|| default_ui_port(host)),
        read_only,
        create_if_missing,
        buffer_pool_mb,
        admin_token,
        allow_unauthenticated,
        timeout_ms: None,
        max_timeout_ms: None,
        max_concurrent: None,
        max_upload_mb: None,
        cors_origins: Vec::new(),
        serve_ui: true,
        allow_writes: false,
        no_browser,
    })
}

fn open_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        process::Command::new("open").arg(url).status()
    } else if cfg!(target_os = "windows") {
        process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .status()
    } else {
        process::Command::new("xdg-open").arg(url).status()
    };
    if result.is_err() {
        eprintln!("Could not launch a browser automatically; open {url} manually.");
    }
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn build_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| {
            eprintln!("Error starting async runtime: {e}");
            process::exit(1);
        })
}

async fn start_from_cli_args(cli: &CliArgs) -> super::ServerHandle {
    let mut db_config = DatabaseConfig::default().with_read_only(cli.read_only);
    if let Some(mb) = cli.buffer_pool_mb {
        db_config = db_config.with_buffer_pool_mb(mb);
    }

    let mut server_cfg = ServerConfig::default()
        .with_bind_addr(SocketAddr::new(cli.host, cli.port))
        .with_allow_unauthenticated(cli.allow_unauthenticated)
        .with_cors_origins(cli.cors_origins.clone())
        .with_serve_ui(cli.serve_ui)
        .with_mcp_allow_writes(cli.allow_writes);
    if cli.serve_ui && !cfg!(feature = "ui") {
        eprintln!(
            "warning: --ui requested but this binary was built without the 'ui' feature; /ui will not be served"
        );
    }
    if let Some(ref token) = cli.admin_token {
        server_cfg = server_cfg.with_admin_token(token.clone());
    }
    if let Some(ms) = cli.timeout_ms {
        server_cfg = server_cfg.with_default_timeout(Duration::from_millis(ms));
    }
    if let Some(ms) = cli.max_timeout_ms {
        server_cfg = server_cfg.with_max_timeout(Duration::from_millis(ms));
    }
    if let Some(n) = cli.max_concurrent {
        server_cfg = server_cfg.with_max_concurrent_queries(n);
    }
    if let Some(mb) = cli.max_upload_mb {
        server_cfg = server_cfg.with_max_upload_bytes(mb.saturating_mul(1024 * 1024));
    }

    if let Some(ref data_dir) = cli.data_dir {
        match start_server_multi(data_dir.clone(), db_config, server_cfg).await {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Error starting server: {}", e.message);
                process::exit(1);
            }
        }
    } else {
        let path = cli.db_file.as_ref().expect("validated above");
        let open_res = if cli.create_if_missing {
            Database::open_or_create_with_config(path, db_config)
        } else {
            Database::open_with_config(path, db_config)
        };
        let db = match open_res {
            Ok(db) => Arc::new(db),
            Err(e) => {
                eprintln!("Error opening database '{}': {e}", path.display());
                process::exit(1);
            }
        };
        match start_server_single(db, server_cfg).await {
            Ok(h) => h,
            Err(e) => {
                eprintln!("Error starting server: {}", e.message);
                process::exit(1);
            }
        }
    }
}

/// Runs `tucodb serve` in the foreground until Ctrl+C / SIGTERM.
pub fn run_serve(prog: &str, args: &[String]) {
    let cli = match parse_serve_args(prog, args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("Error: {msg}");
            eprintln!();
            print_serve_usage(prog);
            process::exit(1);
        }
    };

    let rt = build_runtime();
    rt.block_on(async move {
        let handle = start_from_cli_args(&cli).await;
        println!(
            "TucoDB server {} listening on {} (mode={}, read_only={}, auth={})",
            VERSION,
            handle.url(),
            handle.state().db_manager.mode_name(),
            handle.state().db_manager.is_read_only(),
            handle.state().tokens.is_auth_enabled(),
        );
        if cli.serve_ui && cfg!(feature = "ui") {
            println!("Web UI available at {}/ui/", handle.url());
        }
        let _ = std::io::stdout().flush();

        wait_for_shutdown_signal().await;
        eprintln!("Shutting down TucoDB server...");
        handle.shutdown().await;
    });
}

/// Runs `tucodb ui` in the foreground, printing the UI's URL and optionally opening a browser.
pub fn run_ui(prog: &str, args: &[String]) {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_ui_usage(prog);
        return;
    }
    if !cfg!(feature = "ui") {
        eprintln!("Error: this binary was built without the 'ui' feature.");
        eprintln!("Rebuild with: cargo install tucodb (or cargo build --features ui)");
        process::exit(1);
    }

    let cli = match parse_ui_args(prog, args) {
        Ok(c) => c,
        Err(msg) => {
            eprintln!("Error: {msg}");
            process::exit(1);
        }
    };

    let rt = build_runtime();
    rt.block_on(async move {
        let handle = start_from_cli_args(&cli).await;
        let ui_url = format!("{}/ui/", handle.url());
        if cli.read_only {
            println!("TucoDB UI listening on {ui_url} (read-only)");
        } else {
            println!("TucoDB UI listening on {ui_url}");
        }
        let _ = std::io::stdout().flush();
        #[cfg(feature = "ui")]
        if !super::ui::has_browser_engine() {
            eprintln!(
                "note: this build has no browser engine, so the UI only works with servers (see ui/README.md)"
            );
        }

        if !cli.no_browser {
            open_browser(&ui_url);
        }

        wait_for_shutdown_signal().await;
        eprintln!("Shutting down TucoDB server...");
        handle.shutdown().await;
    });
}

/// Runs the stdio MCP server (`tucodb mcp`).
#[cfg(feature = "mcp")]
pub fn run_mcp_stdio(args: &[String]) {
    use super::DatabaseManager;
    use super::mcp::{McpServer, run_stdio};

    let mut db_file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut allow_writes = false;
    let mut read_only = false;
    let mut buffer_pool_mb: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--allow-writes" => allow_writes = true,
            "--read-only" => read_only = true,
            "--data-dir" => {
                i += 1;
                data_dir = Some(PathBuf::from(args.get(i).unwrap_or_else(|| {
                    eprintln!("--data-dir requires a value");
                    process::exit(1);
                })));
            }
            "--buffer-pool-mb" => {
                i += 1;
                buffer_pool_mb = args.get(i).and_then(|v| v.parse().ok());
            }
            "-h" | "--help" => {
                eprintln!(
                    "Usage: tucodb mcp <db_file> [--data-dir <dir>] [--allow-writes] [--read-only]"
                );
                return;
            }
            other if other.starts_with('-') => {
                eprintln!("Error: Unknown option '{other}'");
                process::exit(1);
            }
            pos => db_file = Some(PathBuf::from(pos)),
        }
        i += 1;
    }

    let mut db_config = DatabaseConfig::default().with_read_only(read_only);
    if let Some(mb) = buffer_pool_mb {
        db_config = db_config.with_buffer_pool_mb(mb);
    }

    let manager = if let Some(dir) = data_dir {
        match DatabaseManager::multi(dir, db_config) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("Error: {}", e.message);
                process::exit(1);
            }
        }
    } else {
        let path = db_file.unwrap_or_else(|| {
            eprintln!("Usage: tucodb mcp <db_file> [--data-dir <dir>] [--allow-writes]");
            process::exit(1);
        });
        match Database::open_with_config(&path, db_config) {
            Ok(db) => DatabaseManager::single(Arc::new(db)),
            Err(e) => {
                eprintln!("Error opening database '{}': {e}", path.display());
                process::exit(1);
            }
        }
    };

    let server = McpServer::new(
        Arc::new(manager),
        allow_writes,
        Duration::from_millis(30_000),
        Duration::from_millis(300_000),
    );
    if let Err(e) = run_stdio(server) {
        eprintln!("MCP stdio error: {e}");
        process::exit(1);
    }
}

/// Runs the stdio MCP server (disabled when compiled without the `mcp` feature).
#[cfg(not(feature = "mcp"))]
pub fn run_mcp_stdio(_args: &[String]) {
    eprintln!("Error: this binary was built without the 'mcp' feature.");
    eprintln!("Rebuild with: cargo install tucodb (or cargo build --features mcp)");
    process::exit(1);
}
