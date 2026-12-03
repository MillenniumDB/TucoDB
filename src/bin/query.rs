use std::env;
use std::fs;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::Arc;
use std::time::Instant;

use rust_db::catalog::{GraphCatalog, Value};
use rust_db::query::logical::op::Op;
use rust_db::query::optimizer::Optimizer;
use rust_db::query::parse_query_with_catalog;
use rust_db::query::var::{Var, VarManager};
use rust_db::storage::buffer_manager::BufferManager;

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

    let op = parse_query_with_catalog(query_str, &mut var_mgr, catalog.clone())?;

    // Determine projected columns and their display headers (prefixed with '?')
    let columns: Vec<(String, Var)> = match &op {
        Op::Return { projection, .. } => projection
            .iter()
            .map(|(expr, var)| {
                let header = if !var.name.starts_with('.') {
                    format!("?{}", var.name)
                } else {
                    format!("{}", expr)
                };
                (header, var.clone())
            })
            .collect(),
        _ => {
            let mut vars: Vec<Var> = op.get_all_vars().into_iter().collect();
            vars.sort_by_key(|v| v.id);
            vars.into_iter()
                .map(|v| (format!("?{}", v.name), v))
                .collect()
        }
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer
        .optimize(&op)
        .map_err(|e| format!("Optimizer error: {}", e))?;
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

fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  1. Single query execution:");
    eprintln!("     {} [OPTIONS] <db_file> \"<query>\"", prog);
    eprintln!("     {} [OPTIONS] <db_file> --file <query_file>", prog);
    eprintln!(
        "     Example: {} test.db \"MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age\"",
        prog
    );
    eprintln!();
    eprintln!("  2. Interactive query shell (REPL):");
    eprintln!("     {} [OPTIONS] <db_file>", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --csv                  Output results in CSV format");
    eprintln!("  --format <table|csv>   Output format (default: table)");
    eprintln!("  -f, --file <path>      Read query from file");
    eprintln!("  -h, --help             Show this help message");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let prog = &args[0];

    let mut format = OutputFormat::Table;
    let mut query_file: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 1;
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

    let db_path = Path::new(&positional[0]);
    if !db_path.exists() {
        eprintln!("Error: Database file '{}' not found.", db_path.display());
        process::exit(1);
    }

    let buffer_manager = BufferManager::with_page_count(1024)?;
    let graph_id = buffer_manager.register_graph(db_path)?;
    let catalog = Arc::new(GraphCatalog::open(buffer_manager, graph_id)?);

    // Execute query from --file if provided
    if let Some(qfile) = query_file {
        let query = fs::read_to_string(&qfile).map_err(|e| {
            format!("Failed to read query file '{}': {}", qfile.display(), e)
        })?;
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
    println!(" rust-db MQL Shell");
    println!(" Connected to database: {}", db_path.display());
    println!(" Type your query and press Enter.");
    println!(" Type 'exit' or 'quit' to leave.");
    println!("========================================================\n");

    let stdin = io::stdin();
    let mut reader = stdin.lock();

    loop {
        print!("rust-db> ");
        io::stdout().flush()?;

        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break; // EOF
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if trimmed.eq_ignore_ascii_case("exit") || trimmed.eq_ignore_ascii_case("quit") {
            println!("Goodbye!");
            break;
        }

        if let Err(e) = execute_query(catalog.clone(), trimmed, format) {
            eprintln!("Error: {}\n", e);
        }
    }

    Ok(())
}
