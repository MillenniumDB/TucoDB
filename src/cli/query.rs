use std::fs;
use std::io::{self, BufRead, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use hupaludb::catalog::{GraphCatalog, Value};
use hupaludb::query::executor::execute_update;
use hupaludb::query::explain::run_explain;
use hupaludb::query::logical::expr::DerivedExpr;
use hupaludb::query::logical::op::Op;
use hupaludb::query::optimizer::Optimizer;
use hupaludb::query::params::Params;
use hupaludb::query::parse_query_with_catalog;
use hupaludb::query::var::{Var, VarManager};
use hupaludb::storage::buffer_manager::{BufferManager, DEFAULT_EMBEDDED_BUFFER_POOL_BYTES};
use hupaludb::storage::resolve_existing_graph_folder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputFormat {
    Table,
    Csv,
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn print_csv<W: Write>(out: &mut W, headers: &[&str], rows: &[Vec<String>]) -> io::Result<()> {
    if headers.is_empty() {
        return Ok(());
    }

    for (i, h) in headers.iter().enumerate() {
        if i > 0 {
            write!(out, ",")?;
        }
        write!(out, "{}", csv_escape(h))?;
    }
    writeln!(out)?;

    for r in rows {
        for (i, cell) in r.iter().enumerate() {
            if i > 0 {
                write!(out, ",")?;
            }
            write!(out, "{}", csv_escape(cell))?;
        }
        writeln!(out)?;
    }

    Ok(())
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

fn execute_query(
    catalog: Arc<GraphCatalog>,
    query_str: &str,
    format: OutputFormat,
) -> Result<(), String> {
    let start = Instant::now();
    let mut var_mgr = VarManager::new();

    let parse_start = Instant::now();
    let op = parse_query_with_catalog(query_str, &mut var_mgr, catalog.clone())?;
    let parse_time = parse_start.elapsed();

    if let Op::Explain { op: inner_op, analyze } = op {
        let report = run_explain(catalog, var_mgr, *inner_op, analyze, parse_time)?;
        let mut out = BufWriter::new(io::stdout().lock());
        writeln!(out, "{}", report).map_err(|e| format!("Output error: {}", e))?;
        out.flush().map_err(|e| format!("Output error: {}", e))?;
        return Ok(());
    }

    if let Op::Update { input, actions } = op {
        catalog
            .buffer_manager
            .begin_write_tx(catalog.graph_id)
            .map_err(|e| format!("Transaction start error: {}", e))?;
        catalog.begin_tensor_tx();

        let update_res = execute_update(
            catalog.clone(),
            var_mgr,
            input.as_deref(),
            &actions,
            Arc::new(Params::new()),
            Arc::new(AtomicBool::new(false)),
        );

        let summary = match update_res {
            Ok(summary) => {
                if let Err(e) = catalog
                    .prepare_tensor_commit()
                    .and_then(|_| catalog.save_stats())
                    .and_then(|_| catalog.notify_hooks_commit())
                    .and_then(|_| {
                        catalog
                            .buffer_manager
                            .commit_write_tx_with(catalog.graph_id, || catalog.apply_tensor_commit())
                    })
                {
                    let _ = catalog.buffer_manager.rollback_write_tx(catalog.graph_id);
                    let _ = catalog.reload_in_memory_state();
                    let _ = catalog.notify_hooks_rollback();
                    return Err(format!("Commit error: {}", e));
                }
                catalog.finish_tensor_commit();
                summary
            }
            Err(e) => {
                let _ = catalog.buffer_manager.rollback_write_tx(catalog.graph_id);
                let _ = catalog.reload_in_memory_state();
                let _ = catalog.notify_hooks_rollback();
                return Err(format!("Update error: {}", e));
            }
        };

        let elapsed = start.elapsed();
        let mut out = BufWriter::new(io::stdout().lock());
        writeln!(
            out,
            "OK ({} in {:.3} ms)",
            summary,
            elapsed.as_secs_f64() * 1000.0
        )
        .map_err(|e| format!("Output error: {}", e))?;
        out.flush().map_err(|e| format!("Output error: {}", e))?;
        return Ok(());
    }

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer
        .optimize(&op)
        .map_err(|e| format!("Optimizer error: {}", e))?;

    // Determine projected columns and their display headers (prefixed with '?')
    let columns: Vec<(String, Var)> = match &op {
        Op::Union {
            headers, out_vars, ..
        }
        | Op::ShowTextIndexes { headers, out_vars }
        | Op::ShowBm25Indexes { headers, out_vars } => headers
            .iter()
            .cloned()
            .zip(out_vars.iter().cloned())
            .collect(),
        Op::Return { projection, .. } => projection
            .iter()
            .map(|(expr, var)| {
                let header = if !var.is_anonymous() {
                    format!("?{}", var.name)
                } else {
                    format!("{}", expr)
                };
                (header, var.clone())
            })
            .collect(),
        _ => {
            let mut vars: Vec<Var> = op
                .get_all_vars()
                .into_iter()
                .filter(|v| !v.is_anonymous())
                .collect();
            vars.sort_by_key(|v| v.id);
            let mut cols: Vec<(String, Var)> = vars
                .into_iter()
                .map(|v| (format!("?{}", v.name), v))
                .collect();
            for derived in op.get_all_derived_exprs() {
                match derived {
                    DerivedExpr::Property { var, key } => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(prop_var) = optimizer.get_property_var(&var, &key)
                            && !cols.iter().any(|(_, v)| v == prop_var)
                        {
                            cols.push((format!("?{}.{}", var.name, key), prop_var.clone()));
                        }
                    }
                    DerivedExpr::Labels(var) => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(labels_var) = optimizer.get_labels_var(&var)
                            && !cols.iter().any(|(_, v)| v == labels_var)
                        {
                            cols.push((format!("?.LABELS({})", var), labels_var.clone()));
                        }
                    }
                    DerivedExpr::Properties(var) => {
                        if var.is_anonymous() {
                            continue;
                        }
                        if let Some(props_var) = optimizer.get_entity_properties_var(&var)
                            && !cols.iter().any(|(_, v)| v == props_var)
                        {
                            cols.push((format!("?.PROPERTIES({})", var), props_var.clone()));
                        }
                    }
                }
            }
            cols
        }
    };

    let mut ctx = optimizer.create_context();
    physical_plan
        .begin(&mut ctx)
        .map_err(|e| format!("Execution error: {}", e))?;

    let mut rows: Vec<Vec<String>> = Vec::new();
    while physical_plan
        .next(&mut ctx)
        .map_err(|e| format!("Execution error: {}", e))?
    {
        let mut row = Vec::with_capacity(columns.len());
        for (_header, var) in &columns {
            let val = ctx.binding.get(var);
            let val_str = match (format, val) {
                (OutputFormat::Table, Value::Node(nid)) => {
                    if let Ok(Some(Value::String(name))) = catalog.get_node_name(*nid) {
                        format!("{} ({})", name, nid.id)
                    } else {
                        format!("Node({})", nid.id)
                    }
                }
                (OutputFormat::Csv, Value::Node(nid)) => {
                    if let Ok(Some(Value::String(name))) = catalog.get_node_name(*nid) {
                        name.to_string()
                    } else {
                        format!("Node({})", nid.id)
                    }
                }
                (OutputFormat::Table, Value::Edge(eid)) => format!("Edge({})", eid.id),
                (OutputFormat::Csv, Value::Edge(eid)) => format!("_e{}", eid.id),
                (OutputFormat::Table, Value::String(s)) => format!("\"{}\"", s),
                (OutputFormat::Csv, Value::String(s)) => s.to_string(),
                (_, other) => format!("{}", other),
            };
            row.push(val_str);
        }
        rows.push(row);
    }

    let header_refs: Vec<&str> = columns.iter().map(|(h, _)| h.as_str()).collect();
    {
        let mut out = BufWriter::new(io::stdout().lock());
        match format {
            OutputFormat::Table => print_table(&mut out, &header_refs, &rows),
            OutputFormat::Csv => print_csv(&mut out, &header_refs, &rows),
        }
        .map_err(|e| format!("Output error: {}", e))?;
        out.flush().map_err(|e| format!("Output error: {}", e))?;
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

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  1. Single query execution:");
    eprintln!("     {} query [OPTIONS] <graph_folder> \"<query>\"", prog);
    eprintln!(
        "     {} query [OPTIONS] <graph_folder> --file <query_file>",
        prog
    );
    eprintln!(
        "     Example: {} query my_graph \"MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age\"",
        prog
    );
    eprintln!();
    eprintln!("  2. Interactive query shell (REPL):");
    eprintln!("     {} query [OPTIONS] <graph_folder>", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --csv                  Output results in CSV format");
    eprintln!("  --format <table|csv>   Output format (default: table)");
    eprintln!("  -f, --file <path>      Read query from file");
    eprintln!(
        "  --buffer-pool-mb <MB>  Page cache size (default: 1.5x the database file, 4-64 MB)"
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
    let mut query_file: Option<PathBuf> = None;
    let mut buffer_pool_mb: Option<usize> = None;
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

    if positional.is_empty() {
        print_usage(prog);
        process::exit(1);
    }

    if positional.len() > 2 || (query_file.is_some() && positional.len() > 1) {
        eprintln!("Error: Too many arguments.");
        print_usage(prog);
        process::exit(1);
    }

    let graph_folder = Path::new(&positional[0]);
    let db_path = match resolve_existing_graph_folder(graph_folder) {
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
    let buffer_manager = BufferManager::new(pool_bytes)?;
    let graph_id = buffer_manager.register_graph(&db_path)?;
    let catalog = Arc::new(GraphCatalog::open(buffer_manager, graph_id)?);

    // Execute query from --file if provided
    if let Some(qfile) = query_file {
        let query = fs::read_to_string(&qfile)
            .map_err(|e| format!("Failed to read query file '{}': {}", qfile.display(), e))?;
        if let Err(e) = execute_query(catalog, &query, format) {
            eprintln!("Error executing query: {}", e);
            process::exit(1);
        }
        return Ok(());
    }

    // If query string is passed directly as positional argument
    if positional.len() == 2 {
        let query = &positional[1];
        if let Err(e) = execute_query(catalog, query, format) {
            eprintln!("Error executing query: {}", e);
            process::exit(1);
        }
        return Ok(());
    }

    // Otherwise, start interactive REPL
    println!("========================================================");
    println!(" HupaluDB MQL Shell");
    println!(" Connected to database: {}", db_path.display());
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
                    match editor.read_line("hupaludb> ") {
                        Ok(crate::cli::line_editor::LineRead::Line(line)) => ReplInput::Line(line),
                        Ok(crate::cli::line_editor::LineRead::Interrupted) => continue,
                        Ok(crate::cli::line_editor::LineRead::Eof) => ReplInput::Eof {
                            needs_newline: true,
                        },
                        Err(_) => {
                            line_editor = None;
                            print!("hupaludb> ");
                            io::stdout().flush()?;
                            let mut reader = stdin.lock();
                            read_repl_line(&mut reader, is_terminal)?
                        }
                    }
                } else {
                    print!("hupaludb> ");
                    io::stdout().flush()?;
                    let mut reader = stdin.lock();
                    read_repl_line(&mut reader, is_terminal)?
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            {
                print!("hupaludb> ");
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

        if let Err(e) = execute_query(catalog.clone(), trimmed, format) {
            eprintln!("Error: {}\n", e);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
