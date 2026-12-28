use std::fs::File;
use std::io;
use std::path::Path;
use std::process;
use std::time::Instant;

use tucodb::storage::resolve_existing_db_file;
use tucodb::{Database, DatabaseConfig};

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  {} export <db_file> [output.qm | -]", prog);
    eprintln!();
    eprintln!("Streams a TucoDB database file in lossless Quad Model (.qm) text format.");
    eprintln!("Writes to stdout when the output path is omitted or '-'.");
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  {} export data/my_graph.db backup.qm", prog);
    eprintln!(
        "  {} export data/my_graph.db - | zstd > backup.qm.zst",
        prog
    );
    eprintln!("  {} export data/my_graph > backup.qm", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  -h, --help    Show this help message");
}

pub fn run(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut positional: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage(prog);
                return Ok(());
            }
            other if other.starts_with('-') && other != "-" => {
                eprintln!("Error: Unknown option '{other}'.");
                print_usage(prog);
                process::exit(1);
            }
            pos => positional.push(pos),
        }
    }

    let (graph_path, output_path): (&Path, Option<&Path>) = match positional.as_slice() {
        [graph] => (Path::new(graph), None),
        [graph, "-"] => (Path::new(graph), None),
        [graph, out] => (Path::new(graph), Some(Path::new(out))),
        _ => {
            if positional.len() > 2 {
                eprintln!("Error: Too many arguments.");
            }
            print_usage(prog);
            process::exit(1);
        }
    };

    let started = Instant::now();
    let db_path = match resolve_existing_db_file(graph_path) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error: {e}");
            process::exit(1);
        }
    };
    let db = Database::open_with_config(&db_path, DatabaseConfig::default().with_read_only(true))?;

    match output_path {
        None => {
            let stdout = io::stdout();
            let mut lock = stdout.lock();
            db.export_qm_to_writer(&mut lock)?;
        }
        Some(out_path) => {
            let mut file = File::create(out_path)?;
            let summary = db.export_qm_to_writer(&mut file)?;
            eprintln!(
                "Exported {} node(s) and {} edge(s) to '{}' ({:.3}s)",
                summary.node_count,
                summary.edge_count,
                out_path.display(),
                started.elapsed().as_secs_f64()
            );
        }
    }

    Ok(())
}
