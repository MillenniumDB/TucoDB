use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use std::collections::HashMap;
use std::env;

use std::sync::Arc;

use tucodb::catalog::{GraphCatalog, NameCache, ResolvedValue, Value};
use tucodb::query::params::Params;
use tucodb::storage::buffer_manager::DEFAULT_EMBEDDED_BUFFER_POOL_BYTES;
use tucodb::storage::resolve_existing_db_file;
use tucodb::{
    Database, DatabaseConfig, DatabaseError, GraphWorkspace, StatementOutput,
    WorkspaceStatementOutput, format_scoped_edge,
};

use crate::cli::remote::{RemoteClient, RemoteOutcome, format_remote_cell};

mod ctrl_c {
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::sync::{Arc, OnceLock};

    static CANCEL_FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    static CANCEL_PTR: AtomicPtr<AtomicBool> = AtomicPtr::new(std::ptr::null_mut());

    fn shared_flag() -> Arc<AtomicBool> {
        let flag = CANCEL_FLAG.get_or_init(|| {
            let arc = Arc::new(AtomicBool::new(false));
            CANCEL_PTR.store(Arc::as_ptr(&arc) as *mut AtomicBool, Ordering::Release);
            arc
        });
        Arc::clone(flag)
    }

    #[cfg(unix)]
    mod platform {
        use std::ffi::c_int;
        use std::sync::atomic::Ordering;

        use super::CANCEL_PTR;

        const SIGINT: c_int = 2;
        type SigHandler = usize;

        unsafe extern "C" {
            fn signal(sig: c_int, handler: SigHandler) -> SigHandler;
        }

        extern "C" fn handle_sigint(_sig: c_int) {
            let ptr = CANCEL_PTR.load(Ordering::Acquire);
            if !ptr.is_null() {
                // SAFETY: `ptr` comes from `CANCEL_FLAG`'s `OnceLock<Arc<AtomicBool>>` and lives
                // for the process lifetime; `AtomicBool::store` is async-signal-safe.
                unsafe { (*ptr).store(true, Ordering::SeqCst) };
            }
        }

        pub struct HandlerGuard {
            prev: SigHandler,
        }

        impl HandlerGuard {
            pub fn install() -> Self {
                // SAFETY: `handle_sigint` is async-signal-safe with C ABI.
                let prev = unsafe { signal(SIGINT, handle_sigint as *const () as SigHandler) };
                Self { prev }
            }
        }

        impl Drop for HandlerGuard {
            fn drop(&mut self) {
                // SAFETY: Restores the previous handler returned by `signal(SIGINT, ...)`.
                unsafe {
                    let _ = signal(SIGINT, self.prev);
                }
            }
        }
    }

    #[cfg(windows)]
    mod platform {
        use std::sync::atomic::Ordering;

        use super::CANCEL_PTR;

        const CTRL_C_EVENT: u32 = 0;
        type HandlerRoutine = unsafe extern "system" fn(u32) -> i32;

        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<HandlerRoutine>, add: i32) -> i32;
        }

        unsafe extern "system" fn handle_ctrl_c(ctrl_type: u32) -> i32 {
            if ctrl_type == CTRL_C_EVENT {
                let ptr = CANCEL_PTR.load(Ordering::Acquire);
                if !ptr.is_null() {
                    // SAFETY: `ptr` points to the process-lifetime `AtomicBool` in `CANCEL_FLAG`.
                    unsafe { (*ptr).store(true, Ordering::SeqCst) };
                }
                return 1;
            }
            0
        }

        pub struct HandlerGuard;

        impl HandlerGuard {
            pub fn install() -> Self {
                // SAFETY: `handle_ctrl_c` matches the Win32 `PHANDLER_ROUTINE` signature.
                unsafe {
                    let _ = SetConsoleCtrlHandler(Some(handle_ctrl_c), 1);
                }
                Self
            }
        }

        impl Drop for HandlerGuard {
            fn drop(&mut self) {
                // SAFETY: Unregisters the handler registered in `install`.
                unsafe {
                    let _ = SetConsoleCtrlHandler(Some(handle_ctrl_c), 0);
                }
            }
        }
    }

    #[cfg(not(any(unix, windows)))]
    mod platform {
        pub struct HandlerGuard;
        impl HandlerGuard {
            pub fn install() -> Self {
                Self
            }
        }
    }

    /// RAII guard that routes Ctrl+C (`SIGINT` / `CTRL_C_EVENT`) into a cooperative cancellation
    /// token for the duration of a query and restores the previous OS handler on drop.
    pub struct ActiveQueryCancel {
        token: Arc<AtomicBool>,
        _guard: platform::HandlerGuard,
    }

    impl ActiveQueryCancel {
        pub fn begin() -> Self {
            let token = shared_flag();
            token.store(false, Ordering::SeqCst);
            let _guard = platform::HandlerGuard::install();
            Self { token, _guard }
        }

        pub fn token(&self) -> Arc<AtomicBool> {
            Arc::clone(&self.token)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Table,
    Csv,
}

/// Writes `field` as one CSV field, quoting it (and doubling embedded quotes) only when it contains
/// a comma, quote, or line break. Writes straight into `out` without allocating.
fn write_csv_field<W: Write>(out: &mut W, field: &str) -> io::Result<()> {
    if !field.contains([',', '"', '\n', '\r']) {
        return out.write_all(field.as_bytes());
    }
    out.write_all(b"\"")?;
    let mut parts = field.split('"');
    if let Some(first) = parts.next() {
        out.write_all(first.as_bytes())?;
    }
    for part in parts {
        out.write_all(b"\"\"")?;
        out.write_all(part.as_bytes())?;
    }
    out.write_all(b"\"")
}

fn write_csv_header<W: Write>(out: &mut W, headers: &[String]) -> io::Result<()> {
    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            out.write_all(b",")?;
        }
        write_csv_field(out, h)?;
    }
    out.write_all(b"\n")
}

fn print_table<W: Write>(out: &mut W, headers: &[&str], rows: &[Vec<String>]) -> io::Result<()> {
    if headers.is_empty() {
        writeln!(out, "(Empty result set)")?;
        return Ok(());
    }

    let mut col_widths = Vec::with_capacity(headers.len());
    for (i, h) in headers.iter().enumerate() {
        let mut max_len = h.len();
        for r in rows {
            if let Some(cell) = r.get(i)
                && cell.len() > max_len
            {
                max_len = cell.len();
            }
        }
        col_widths.push(max_len);
    }

    // Top border
    write!(out, "+")?;
    for w in &col_widths {
        write!(out, "-{}-+", "-".repeat(*w))?;
    }
    writeln!(out)?;

    // Headers
    write!(out, "|")?;
    for (i, h) in headers.iter().enumerate() {
        write!(out, " {:<width$} |", h, width = col_widths[i])?;
    }
    writeln!(out)?;

    // Header separator
    write!(out, "+")?;
    for w in &col_widths {
        write!(out, "={}=+", "=".repeat(*w))?;
    }
    writeln!(out)?;

    // Data rows
    for r in rows {
        write!(out, "|")?;
        for (i, cell) in r.iter().enumerate() {
            write!(out, " {:<width$} |", cell, width = col_widths[i])?;
        }
        writeln!(out)?;
    }

    // Bottom border
    write!(out, "+")?;
    for w in &col_widths {
        write!(out, "-{}-+", "-".repeat(*w))?;
    }
    writeln!(out)?;

    Ok(())
}

/// Renders result values as output cells, memoizing node and label names for the whole query so a
/// result with millions of rows does not repeat a catalog B+Tree lookup per node occurrence.
struct CellFormatter<'a> {
    catalog: &'a GraphCatalog,
    format: OutputFormat,
    path_edges: bool,
    /// Path and table-cell names (`Display` of the typed node name).
    names: NameCache,
    /// CSV node cells (plain string name, else `_n{id}`).
    csv_nodes: HashMap<u64, Box<str>>,
}

impl<'a> CellFormatter<'a> {
    fn new(catalog: &'a GraphCatalog, format: OutputFormat, path_edges: bool) -> Self {
        Self {
            catalog,
            format,
            path_edges,
            names: NameCache::default(),
            csv_nodes: HashMap::new(),
        }
    }

    /// Appends the rendered cell for `val` to `buf`.
    fn write_cell(&mut self, val: &Value, buf: &mut String) {
        match (self.format, val) {
            (OutputFormat::Table, Value::Node(nid)) => {
                buf.push_str(self.names.node_name(*nid, self.catalog));
            }
            (OutputFormat::Csv, Value::Node(nid)) => {
                if let Some(name) = self.csv_nodes.get(&nid.id) {
                    buf.push_str(name);
                    return;
                }
                let rendered = match self.catalog.get_node_name(*nid) {
                    Ok(Some(Value::String(name))) => name.to_string(),
                    Ok(_) => format!("_n{}", nid.id),
                    Err(_) => {
                        // Not memoized: a transient lookup failure must not stick.
                        let _ = write!(buf, "_n{}", nid.id);
                        return;
                    }
                };
                buf.push_str(&rendered);
                if self.csv_nodes.len() >= NameCache::MAX_NODES {
                    self.csv_nodes.clear();
                }
                self.csv_nodes.insert(nid.id, rendered.into_boxed_str());
            }
            (_, Value::Edge(eid)) => {
                let _ = write!(buf, "_e{}", eid.id);
            }
            (OutputFormat::Table, Value::String(s)) => {
                buf.push('"');
                buf.push_str(s);
                buf.push('"');
            }
            (OutputFormat::Csv, Value::String(s)) => buf.push_str(s),
            (_, Value::List(_)) | (_, Value::Dict(_)) => {
                buf.push_str(&format_nested_value(
                    val,
                    self.catalog,
                    self.format,
                    self.path_edges,
                    &mut self.names,
                ));
            }
            (_, Value::Path(p)) => {
                p.write_with_cache_options(buf, self.catalog, &mut self.names, self.path_edges)
            }
            (OutputFormat::Table, Value::Tensor(t)) => buf.push_str(&t.summary()),
            (_, other) => {
                let _ = write!(buf, "{}", other);
            }
        }
    }

    fn format_cell(&mut self, val: &Value) -> String {
        let mut buf = String::new();
        self.write_cell(val, &mut buf);
        buf
    }
}

fn format_nested_value(
    val: &Value,
    catalog: &GraphCatalog,
    format: OutputFormat,
    path_edges: bool,
    names: &mut NameCache,
) -> String {
    match val {
        Value::Node(nid) => names.node_name(*nid, catalog).to_string(),
        Value::Edge(eid) => format!("_e{}", eid.id),
        Value::List(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_nested_value(
                    item, catalog, format, path_edges, names,
                ));
            }
            out.push(']');
            out
        }
        Value::Dict(map) => {
            let mut out = String::from("{");
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('"');
                out.push_str(k);
                out.push_str("\": ");
                out.push_str(&format_nested_value(v, catalog, format, path_edges, names));
            }
            out.push('}');
            out
        }
        Value::Path(p) => p.format_with_cache_options(catalog, names, path_edges),
        Value::Tensor(t) if format == OutputFormat::Table => t.summary(),
        other => format!("{}", other),
    }
}

fn execute_query(
    db: &Database,
    query_str: &str,
    format: OutputFormat,
    path_edges: bool,
) -> Result<(), DatabaseError> {
    let start = Instant::now();
    let cancel_guard = ctrl_c::ActiveQueryCancel::begin();
    let output =
        db.execute_statement_with_cancel(query_str, &Params::new(), cancel_guard.token())?;

    match output {
        StatementOutput::Explain(report) => {
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "{}", report)?;
            out.flush()?;
            Ok(())
        }
        StatementOutput::Update(summary) => {
            let elapsed = start.elapsed();
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(
                out,
                "OK ({} in {:.3} ms)",
                summary,
                elapsed.as_secs_f64() * 1000.0
            )?;
            out.flush()?;
            Ok(())
        }
        StatementOutput::Query(mut stream) => {
            let catalog = db.catalog();
            let headers: Vec<String> = stream.columns().to_vec();
            let mut cells = CellFormatter::new(catalog, format, path_edges);

            if format == OutputFormat::Csv {
                // CSV needs no column widths: stream rows as they are produced (constant memory,
                // output starts immediately) instead of buffering the whole result.
                let mut out = BufWriter::with_capacity(1 << 16, io::stdout().lock());
                if headers.is_empty() {
                    while stream.next_row()?.is_some() {}
                } else {
                    write_csv_header(&mut out, &headers)?;
                    let mut buf = String::new();
                    while let Some(row) = stream.next_row()? {
                        for (i, val) in row.values().iter().enumerate() {
                            if i > 0 {
                                out.write_all(b",")?;
                            }
                            buf.clear();
                            cells.write_cell(val, &mut buf);
                            write_csv_field(&mut out, &buf)?;
                        }
                        out.write_all(b"\n")?;
                    }
                }
                drop(stream);
                out.flush()?;
                return Ok(());
            }

            let mut rows: Vec<Vec<String>> = Vec::new();
            while let Some(row) = stream.next_row()? {
                rows.push(row.values().iter().map(|v| cells.format_cell(v)).collect());
            }
            drop(stream);

            let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
            {
                let mut out = BufWriter::new(io::stdout().lock());
                print_table(&mut out, &header_refs, &rows)?;
                out.flush()?;
            }

            if format == OutputFormat::Table {
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                println!(
                    "({} row{} in {:.3} ms)\n",
                    rows.len(),
                    if rows.len() == 1 { "" } else { "s" },
                    elapsed_ms
                );
            }

            Ok(())
        }
    }
}

enum QueryTarget {
    Local(Database),
    Workspace(GraphWorkspace),
    Remote(RemoteClient),
}

fn execute_target_query(
    target: &QueryTarget,
    query_str: &str,
    format: OutputFormat,
    path_edges: bool,
) -> Result<(), DatabaseError> {
    match target {
        QueryTarget::Local(db) => execute_query(db, query_str, format, path_edges),
        QueryTarget::Workspace(ws) => execute_workspace_query(ws, query_str, format, path_edges),
        QueryTarget::Remote(client) => execute_remote_query(client, query_str, format),
    }
}

fn format_resolved_cell(val: &ResolvedValue, format: OutputFormat, path_edges: bool) -> String {
    match val {
        ResolvedValue::Null => "null".to_string(),
        ResolvedValue::Bool(b) => b.to_string(),
        ResolvedValue::Int(i) => i.to_string(),
        ResolvedValue::Double(f) => format!("{f}"),
        ResolvedValue::Decimal(d) => d.to_string(),
        ResolvedValue::DateTime(dt) => dt.to_iso_string(),
        ResolvedValue::String(s) => match format {
            OutputFormat::Table => format!("\"{s}\""),
            OutputFormat::Csv => s.to_string(),
        },
        ResolvedValue::Label(s) | ResolvedValue::Key(s) => s.to_string(),
        ResolvedValue::Node(n) => n.name.to_string(),
        ResolvedValue::Edge(id) => format!("_e{id}"),
        ResolvedValue::ScopedEdge { id, graph } => format_scoped_edge(*id, Some(graph)),
        ResolvedValue::Tensor(t) => match format {
            OutputFormat::Table => t.summary(),
            OutputFormat::Csv => format!("{t}"),
        },
        ResolvedValue::Path(p) => {
            if p.nodes.is_empty() {
                return "()".to_string();
            }
            let mut out = format!("({})", p.nodes[0].name);
            for (i, step) in p.steps.iter().enumerate() {
                let edge_prefix = if path_edges {
                    format!("{} ", format_scoped_edge(step.edge_id, p.graph.as_deref()))
                } else {
                    String::new()
                };
                if step.inverse {
                    let _ = write!(out, "<-[{edge_prefix}:{}]-", step.label);
                } else {
                    let _ = write!(out, "-[{edge_prefix}:{}]->", step.label);
                }
                if let Some(next_node) = p.nodes.get(i + 1) {
                    let _ = write!(out, "({})", next_node.name);
                }
            }
            out
        }
        ResolvedValue::List(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&format_resolved_nested(item, format, path_edges));
            }
            out.push(']');
            out
        }
        ResolvedValue::Dict(map) => {
            let mut out = String::from("{");
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push('"');
                out.push_str(k);
                out.push_str("\": ");
                out.push_str(&format_resolved_nested(v, format, path_edges));
            }
            out.push('}');
            out
        }
    }
}

fn format_resolved_nested(val: &ResolvedValue, format: OutputFormat, path_edges: bool) -> String {
    match val {
        ResolvedValue::String(s) => format!("\"{s}\""),
        other => format_resolved_cell(other, format, path_edges),
    }
}

fn execute_workspace_query(
    ws: &GraphWorkspace,
    query_str: &str,
    format: OutputFormat,
    path_edges: bool,
) -> Result<(), DatabaseError> {
    let start = Instant::now();
    let cancel_guard = ctrl_c::ActiveQueryCancel::begin();
    let output = ws.execute_statement_with_params_and_cancel(
        query_str,
        &Params::new(),
        cancel_guard.token(),
    )?;

    match output {
        WorkspaceStatementOutput::Explain(report) => {
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "{}", report)?;
            out.flush()?;
            Ok(())
        }
        WorkspaceStatementOutput::Update(summary) => {
            let elapsed = start.elapsed();
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(
                out,
                "OK ({} in {:.3} ms)",
                summary,
                elapsed.as_secs_f64() * 1000.0
            )?;
            out.flush()?;
            Ok(())
        }
        WorkspaceStatementOutput::Query(result) => {
            let headers: Vec<String> = result.columns().to_vec();
            if format == OutputFormat::Csv {
                let mut out = BufWriter::with_capacity(1 << 16, io::stdout().lock());
                if !headers.is_empty() {
                    write_csv_header(&mut out, &headers)?;
                    for row in result.into_rows() {
                        for (i, val) in row.iter().enumerate() {
                            if i > 0 {
                                out.write_all(b",")?;
                            }
                            let cell = format_resolved_cell(val, format, path_edges);
                            write_csv_field(&mut out, &cell)?;
                        }
                        out.write_all(b"\n")?;
                    }
                }
                out.flush()?;
                return Ok(());
            }

            let rows: Vec<Vec<String>> = result
                .into_rows()
                .into_iter()
                .map(|r| {
                    r.iter()
                        .map(|v| format_resolved_cell(v, format, path_edges))
                        .collect()
                })
                .collect();
            let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
            {
                let mut out = BufWriter::new(io::stdout().lock());
                print_table(&mut out, &header_refs, &rows)?;
                out.flush()?;
            }
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            println!(
                "({} row{} in {:.3} ms)\n",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" },
                elapsed_ms
            );
            Ok(())
        }
    }
}

/// Recursively discovers `*.db` files under `root`, producing `(logical_name, path)` pairs.
fn discover_dir_graphs(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            discover_dir_graphs(root, &path, out)?;
        } else if path.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("db"))
            && let Ok(rel) = path.strip_prefix(root)
        {
            let stem_path = rel.with_extension("");
            let name = stem_path
                .components()
                .filter_map(|c| c.as_os_str().to_str())
                .collect::<Vec<_>>()
                .join("/");
            if !name.is_empty() {
                out.push((name, path));
            }
        }
    }
    Ok(())
}

fn execute_remote_query(
    client: &RemoteClient,
    query_str: &str,
    format: OutputFormat,
) -> Result<(), DatabaseError> {
    let start = Instant::now();
    let cancel_guard = ctrl_c::ActiveQueryCancel::begin();
    let cancel_token = cancel_guard.token();
    let outcome = client.execute_statement(query_str, std::sync::Arc::clone(&cancel_token))?;

    match outcome {
        RemoteOutcome::Explain { text } => {
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "{}", text)?;
            out.flush()?;
            Ok(())
        }
        RemoteOutcome::Update {
            summary_text,
            elapsed_ms,
        } => {
            let mut out = BufWriter::new(io::stdout().lock());
            writeln!(out, "OK ({} in {:.3} ms)", summary_text, elapsed_ms)?;
            out.flush()?;
            Ok(())
        }
        RemoteOutcome::Query(mut stream) => {
            let columns: Vec<String> = stream.columns().to_vec();
            if format == OutputFormat::Csv {
                // Stream NDJSON batches directly to stdout in constant memory.
                let mut out = BufWriter::with_capacity(1 << 16, io::stdout().lock());
                if columns.is_empty() {
                    while stream.next_batch()?.is_some() {}
                } else {
                    write_csv_header(&mut out, &columns)?;
                    while let Some(batch) = stream.next_batch()? {
                        for row in &batch {
                            for (i, val) in row.iter().enumerate() {
                                if i > 0 {
                                    out.write_all(b",")?;
                                }
                                let cell = format_remote_cell(val);
                                write_csv_field(&mut out, &cell)?;
                            }
                            out.write_all(b"\n")?;
                        }
                        out.flush()?;
                    }
                }
                drop(stream);
                out.flush()?;
                return Ok(());
            }

            let mut rendered: Vec<Vec<String>> = Vec::new();
            while let Some(batch) = stream.next_batch()? {
                for row in batch {
                    rendered.push(row.iter().map(format_remote_cell).collect());
                }
            }
            drop(stream);

            if cancel_token.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(DatabaseError::Interrupted);
            }

            let header_refs: Vec<&str> = columns.iter().map(String::as_str).collect();
            {
                let mut out = BufWriter::new(io::stdout().lock());
                print_table(&mut out, &header_refs, &rendered)?;
                out.flush()?;
            }
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            println!(
                "({} row{} in {:.3} ms)\n",
                rendered.len(),
                if rendered.len() == 1 { "" } else { "s" },
                elapsed_ms
            );
            Ok(())
        }
    }
}

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  1. Single query execution (local, multi-graph workspace, or remote):");
    eprintln!("     {} query [OPTIONS] <db_file> \"<query>\"", prog);
    eprintln!(
        "     {} query [OPTIONS] <db_file> --file <query_file>",
        prog
    );
    eprintln!(
        "     {} query --graph social=social.db --graph finance=finance.db \"<query>\"",
        prog
    );
    eprintln!("     {} query --dir ./graphs [OPTIONS] \"<query>\"", prog);
    eprintln!(
        "     {} query --url http://127.0.0.1:7687 [OPTIONS] \"<query>\"",
        prog
    );
    eprintln!(
        "     Example: {} query my_graph.db \"MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age\"",
        prog
    );
    eprintln!();
    eprintln!("  2. Interactive query shell (REPL):");
    eprintln!("     {} query [OPTIONS] <db_file>", prog);
    eprintln!("     {} query --dir ./graphs [OPTIONS]", prog);
    eprintln!("     {} query --url http://127.0.0.1:7687 [OPTIONS]", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --csv                  Output results in CSV format");
    eprintln!("  --format <table|csv>   Output format (default: table)");
    eprintln!("  --path-edges           Include edge IDs (_e<id>) when formatting paths");
    eprintln!("  -f, --file <path>      Read query from file");
    eprintln!(
        "  --graph <name>=<path>  Attach a local .db file as <name> (repeatable, multi-graph)"
    );
    eprintln!(
        "  --dir <folder>         Recursively attach all *.db files under <folder> (multi-graph)"
    );
    eprintln!("  --default <name>       Default graph name when using --graph or --dir");
    eprintln!("  --url <http://...>     Connect to a remote TucoDB server instead of a local file");
    eprintln!("  --db <name>            Remote database name (default: default)");
    eprintln!("  --token <bearer>       Bearer token for remote auth (or env TUCODB_TOKEN)");
    eprintln!("  --timeout-ms <ms>      Per-request timeout for remote queries");
    eprintln!("  --read-only            Open local database in read-only mode (shared OS lock)");
    eprintln!(
        "  --buffer-pool-mb <MB>  Local page cache size (default: 1.5x the database file, 4-64 MB)"
    );
    eprintln!("  -h, --help             Show this help message");
}

#[derive(Debug, PartialEq, Eq)]
enum ReplInput {
    Line(String),
    Eof { needs_newline: bool },
}

fn read_repl_line<R: BufRead>(reader: &mut R, is_terminal: bool) -> io::Result<ReplInput> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(ReplInput::Eof {
            needs_newline: is_terminal,
        });
    }
    if line.contains('\x04') {
        return Ok(ReplInput::Eof {
            needs_newline: !line.ends_with('\n'),
        });
    }
    Ok(ReplInput::Line(line))
}

/// Smallest and largest default page cache for `query` (the upper bound matches the embedded
/// API default).
const MIN_DEFAULT_POOL_BYTES: usize = 4 * 1024 * 1024;
const MAX_DEFAULT_POOL_BYTES: usize = DEFAULT_EMBEDDED_BUFFER_POOL_BYTES;

/// Default page cache: 1.5x the database file (room for growth from writes), clamped to
/// [4 MB, 64 MB]. The pool is allocated and zeroed up front, so a fixed 64 MB would cost every
/// small query ~5 ms of startup and 64 MB of RSS; sizing it from the file keeps small databases
/// as fast as before while medium ones avoid evicting dirty pages during bulk updates.
fn default_pool_bytes(db_path: &Path) -> usize {
    let file_len = fs::metadata(db_path).map(|m| m.len() as usize).unwrap_or(0);
    file_len
        .saturating_add(file_len / 2)
        .clamp(MIN_DEFAULT_POOL_BYTES, MAX_DEFAULT_POOL_BYTES)
}

pub fn run(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut format = OutputFormat::Table;
    let mut path_edges = false;
    let mut query_file: Option<PathBuf> = None;
    let mut buffer_pool_mb: Option<usize> = None;
    let mut read_only = false;
    let mut remote_url: Option<String> = None;
    let mut remote_db = String::from("default");
    let mut remote_token: Option<String> = env::var("TUCODB_TOKEN").ok().filter(|s| !s.is_empty());
    let mut remote_timeout_ms: Option<u64> = None;
    let mut graph_specs: Vec<(String, PathBuf)> = Vec::new();
    let mut graph_dir: Option<PathBuf> = None;
    let mut default_graph_name: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_usage(prog);
                return Ok(());
            }
            "--csv" => {
                format = OutputFormat::Csv;
            }
            "--path-edges" => {
                path_edges = true;
            }
            "--format" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --format requires an argument (table or csv).");
                    process::exit(1);
                }
                match args[i].as_str() {
                    "table" => format = OutputFormat::Table,
                    "csv" => format = OutputFormat::Csv,
                    other => {
                        eprintln!(
                            "Error: Unknown format '{}'. Expected 'table' or 'csv'.",
                            other
                        );
                        process::exit(1);
                    }
                }
            }
            "--url" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --url requires an HTTP URL.");
                    process::exit(1);
                }
                remote_url = Some(args[i].clone());
            }
            "--db" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --db requires a database name.");
                    process::exit(1);
                }
                remote_db = args[i].clone();
            }
            "--token" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --token requires a bearer token.");
                    process::exit(1);
                }
                remote_token = Some(args[i].clone());
            }
            "--timeout-ms" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<u64>().ok()) {
                    Some(ms) if ms > 0 => remote_timeout_ms = Some(ms),
                    _ => {
                        eprintln!("Error: --timeout-ms requires a positive integer.");
                        process::exit(1);
                    }
                }
            }
            "--read-only" => {
                read_only = true;
            }
            "--buffer-pool-mb" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(mb) if mb > 0 => buffer_pool_mb = Some(mb),
                    _ => {
                        eprintln!("Error: --buffer-pool-mb requires a positive number of MB.");
                        process::exit(1);
                    }
                }
            }
            "--graph" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --graph requires <name>=<path.db>.");
                    process::exit(1);
                }
                let spec = &args[i];
                let Some((gname, gpath)) = spec.split_once('=') else {
                    eprintln!("Error: --graph expects <name>=<path.db>, got '{}'.", spec);
                    process::exit(1);
                };
                if gname.is_empty() || gpath.is_empty() {
                    eprintln!("Error: --graph expects non-empty <name>=<path.db>.");
                    process::exit(1);
                }
                graph_specs.push((gname.to_string(), PathBuf::from(gpath)));
            }
            "--dir" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --dir requires a folder path.");
                    process::exit(1);
                }
                graph_dir = Some(PathBuf::from(&args[i]));
            }
            "--default" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: --default requires a graph name.");
                    process::exit(1);
                }
                default_graph_name = Some(args[i].clone());
            }
            "-f" | "--file" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("Error: {} requires a file path.", args[i - 1]);
                    process::exit(1);
                }
                query_file = Some(PathBuf::from(&args[i]));
            }
            arg if arg.starts_with('-') => {
                eprintln!("Error: Unknown option '{}'.", arg);
                print_usage(prog);
                process::exit(1);
            }
            arg => {
                positional.push(arg.to_string());
            }
        }
        i += 1;
    }

    let is_workspace_mode = !graph_specs.is_empty() || graph_dir.is_some();
    if is_workspace_mode && remote_url.is_some() {
        eprintln!("Error: Cannot combine --url with --graph or --dir.");
        process::exit(1);
    }

    let (target, display_target, inline_query) = if let Some(url) = remote_url {
        if positional.len() > 1 || (query_file.is_some() && !positional.is_empty()) {
            eprintln!("Error: Too many arguments.");
            print_usage(prog);
            process::exit(1);
        }
        let client = match RemoteClient::new(&url, remote_db, remote_token, remote_timeout_ms) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Error: {}", e);
                process::exit(1);
            }
        };
        let label = client.display_target();
        let inline = positional.into_iter().next();
        (QueryTarget::Remote(client), label, inline)
    } else if is_workspace_mode {
        if positional.len() > 1 || (query_file.is_some() && !positional.is_empty()) {
            eprintln!("Error: Too many arguments.");
            print_usage(prog);
            process::exit(1);
        }
        let mut all_graphs: Vec<(String, PathBuf)> = Vec::new();
        if let Some(ref dir) = graph_dir {
            if !dir.is_dir() {
                eprintln!("Error: --dir '{}' is not a directory.", dir.display());
                process::exit(1);
            }
            discover_dir_graphs(dir, dir, &mut all_graphs)?;
        }
        all_graphs.extend(graph_specs);
        if all_graphs.is_empty() {
            eprintln!("Error: No .db files found to attach.");
            process::exit(1);
        }

        let ws = GraphWorkspace::new();
        let mut attached_names = Vec::with_capacity(all_graphs.len());
        for (gname, raw_path) in all_graphs {
            let db_path = match resolve_existing_db_file(&raw_path) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error opening graph '{}': {}", gname, e);
                    process::exit(1);
                }
            };
            let pool_bytes = match buffer_pool_mb {
                Some(mb) => mb.saturating_mul(1024 * 1024),
                None => default_pool_bytes(&db_path),
            };
            let db = Database::open_with_config(
                &db_path,
                DatabaseConfig::default()
                    .with_buffer_pool_bytes(pool_bytes)
                    .with_read_only(read_only),
            )?;
            ws.attach(&gname, Arc::new(db))?;
            attached_names.push(gname);
        }
        if let Some(ref def) = default_graph_name {
            ws.set_default(def)?;
        } else if attached_names.iter().any(|n| n == "default") {
            ws.set_default("default")?;
        }
        let label = format!("workspace [{}]", attached_names.join(", "));
        let inline = positional.into_iter().next();
        (QueryTarget::Workspace(ws), label, inline)
    } else {
        if positional.is_empty() {
            print_usage(prog);
            process::exit(1);
        }

        if positional.len() > 2 || (query_file.is_some() && positional.len() > 1) {
            eprintln!("Error: Too many arguments.");
            print_usage(prog);
            process::exit(1);
        }

        let db_file = Path::new(&positional[0]);
        let db_path = match resolve_existing_db_file(db_file) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Error: {}", e);
                process::exit(1);
            }
        };

        let pool_bytes = match buffer_pool_mb {
            Some(mb) => mb.saturating_mul(1024 * 1024),
            None => default_pool_bytes(&db_path),
        };
        let db = Database::open_with_config(
            &db_path,
            DatabaseConfig::default()
                .with_buffer_pool_bytes(pool_bytes)
                .with_read_only(read_only),
        )?;
        let label = db_path.display().to_string();
        let inline = positional.get(1).cloned();
        (QueryTarget::Local(db), label, inline)
    };

    // Execute query from --file if provided
    if let Some(qfile) = query_file {
        let query = fs::read_to_string(&qfile)
            .map_err(|e| format!("Failed to read query file '{}': {}", qfile.display(), e))?;
        match execute_target_query(&target, &query, format, path_edges) {
            Ok(()) => return Ok(()),
            Err(DatabaseError::Interrupted) => {
                eprintln!("Error: Query cancelled.");
                process::exit(130);
            }
            Err(e) => {
                eprintln!("Error executing query: {}", e);
                process::exit(1);
            }
        }
    }

    // If query string is passed directly as positional argument
    if let Some(query) = inline_query {
        match execute_target_query(&target, &query, format, path_edges) {
            Ok(()) => return Ok(()),
            Err(DatabaseError::Interrupted) => {
                eprintln!("Error: Query cancelled.");
                process::exit(130);
            }
            Err(e) => {
                eprintln!("Error executing query: {}", e);
                process::exit(1);
            }
        }
    }

    // Otherwise, start interactive REPL
    println!("========================================================");
    println!(" TucoDB MQL Shell");
    println!(" Connected to database: {}", display_target);
    println!(" Type your query and press Enter.");
    #[cfg(target_os = "linux")]
    println!(" Use Shift+Enter (or Alt+Enter / Ctrl+J) for multi-line queries.");
    #[cfg(target_os = "macos")]
    println!(" Use Ctrl+J (or Option+Enter) for multi-line queries.");
    #[cfg(windows)]
    println!(" Use Shift+Enter (or Ctrl+Enter / Ctrl+J) for multi-line queries.");
    #[cfg(windows)]
    println!(" Type 'exit', 'quit', or press Ctrl+D / Ctrl+Z to leave.");
    #[cfg(not(windows))]
    println!(" Type 'exit', 'quit', or press Ctrl+D to leave.");
    println!("========================================================\n");

    let stdin = io::stdin();
    let is_terminal = stdin.is_terminal();

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    let mut line_editor = if is_terminal {
        Some(crate::cli::line_editor::LineEditor::new())
    } else {
        None
    };

    loop {
        let repl_input = {
            #[cfg(any(target_os = "linux", target_os = "macos", windows))]
            {
                if let Some(editor) = line_editor.as_mut() {
                    match editor.read_line("tucodb> ") {
                        Ok(crate::cli::line_editor::LineRead::Line(line)) => ReplInput::Line(line),
                        Ok(crate::cli::line_editor::LineRead::Interrupted) => continue,
                        Ok(crate::cli::line_editor::LineRead::Eof) => ReplInput::Eof {
                            needs_newline: true,
                        },
                        Err(_) => {
                            line_editor = None;
                            print!("tucodb> ");
                            io::stdout().flush()?;
                            let mut reader = stdin.lock();
                            read_repl_line(&mut reader, is_terminal)?
                        }
                    }
                } else {
                    print!("tucodb> ");
                    io::stdout().flush()?;
                    let mut reader = stdin.lock();
                    read_repl_line(&mut reader, is_terminal)?
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            {
                print!("tucodb> ");
                io::stdout().flush()?;
                let mut reader = stdin.lock();
                read_repl_line(&mut reader, is_terminal)?
            }
        };

        let line = match repl_input {
            ReplInput::Line(line) => line,
            ReplInput::Eof { needs_newline } => {
                if is_terminal {
                    if needs_newline {
                        println!();
                    }
                    println!("Exiting...");
                }
                break;
            }
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if trimmed.eq_ignore_ascii_case("exit") || trimmed.eq_ignore_ascii_case("quit") {
            println!("Exiting.");
            break;
        }

        match execute_target_query(&target, trimmed, format, path_edges) {
            Ok(()) => {}
            Err(DatabaseError::Interrupted) => {
                eprintln!("Query cancelled.\n");
            }
            Err(e @ DatabaseError::NeedsRecovery(_)) => {
                eprintln!("Fatal: {}", e);
                process::exit(1);
            }
            Err(e) => {
                eprintln!("Error: {}\n", e);
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tucodb::Tensor;

    /// Tables shorten long tensors, also inside lists; CSV never loses elements.
    #[test]
    fn long_tensors_are_shortened_only_in_tables() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::create(dir.path().join("g")).unwrap();
        let show = |v: &Value, f| CellFormatter::new(db.catalog(), f, false).format_cell(v);
        let tensor =
            |n: usize| Value::Tensor(Tensor::F32((0..n).map(|i| i as f32 / 2.0).collect()));

        let full8 = "tensor([0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5], FLOAT32)";
        assert_eq!(show(&tensor(8), OutputFormat::Table), full8);
        let short = "tensor([0.0, 0.5, 1.0, ...], FLOAT32) (9 values)";
        assert_eq!(show(&tensor(9), OutputFormat::Table), short);
        let csv = show(&tensor(9), OutputFormat::Csv);
        assert_eq!(csv, full8.replace("3.5]", "3.5, 4.0]"));

        let list = Value::list(vec![tensor(9)]);
        assert_eq!(show(&list, OutputFormat::Table), format!("[{short}]"));
        assert_eq!(show(&list, OutputFormat::Csv), format!("[{csv}]"));
    }

    fn csv_field(s: &str) -> String {
        let mut out = Vec::new();
        write_csv_field(&mut out, s).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn csv_field_quotes_only_when_needed() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field(""), "");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("l1\nl2"), "\"l1\nl2\"");
        assert_eq!(csv_field("cr\r"), "\"cr\r\"");
        assert_eq!(csv_field("q\"uo"), "\"q\"\"uo\"");
        assert_eq!(csv_field("\"\""), "\"\"\"\"\"\"");
        assert_eq!(csv_field("\"edge\""), "\"\"\"edge\"\"\"");
    }

    #[test]
    fn csv_header_writes_escaped_fields() {
        let mut out = Vec::new();
        write_csv_header(&mut out, &["?a".to_string(), "x,y".to_string()]).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "?a,\"x,y\"\n");
    }

    #[test]
    fn repl_line_handles_normal_query() {
        let mut cursor = Cursor::new(b"MATCH (?x) RETURN ?x\n".to_vec());
        assert_eq!(
            read_repl_line(&mut cursor, false).unwrap(),
            ReplInput::Line("MATCH (?x) RETURN ?x\n".to_string())
        );
    }

    #[test]
    fn repl_line_handles_eof() {
        let mut cursor = Cursor::new(Vec::new());
        assert_eq!(
            read_repl_line(&mut cursor, false).unwrap(),
            ReplInput::Eof {
                needs_newline: false
            }
        );
    }

    #[test]
    fn repl_line_handles_ctrl_d_byte() {
        let mut cursor = Cursor::new(b"\x04".to_vec());
        assert_eq!(
            read_repl_line(&mut cursor, false).unwrap(),
            ReplInput::Eof {
                needs_newline: true
            }
        );
    }
}
