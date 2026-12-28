use std::path::{Path, PathBuf};
use std::process;

use tucodb::storage::resolve_existing_db_file;
use tucodb::{CompactConfig, Database, DatabaseConfig};

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  {} compact <db_file> [OPTIONS]", prog);
    eprintln!();
    eprintln!("Defragments and regenerates a TucoDB database file with optimal page layout:");
    eprintln!("  - Bottom-up bulk-loads all B+Trees (100%-packed, strictly adjacent leaves)");
    eprintln!("  - Deduplicates and garbage-collects external string/list/dict blobs");
    eprintln!("  - Repacks tensor extents with zero free slots or free extents");
    eprintln!("  - Rebuilds all TEXT and BM25 secondary indexes onto contiguous pages");
    eprintln!("  - Reclaims all free-list pages and shrinks the file on disk");
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  {} compact data/my_graph.db", prog);
    eprintln!("  {} compact data/my_graph.db --verify", prog);
    eprintln!(
        "  {} compact data/my_graph.db -o data/my_graph_compact.db",
        prog
    );
    eprintln!();
    eprintln!("Options:");
    eprintln!(
        "  -o, --output <file>        Write compacted database to a new file (keeps input unchanged)"
    );
    eprintln!(
        "      --verify               Run full structural check_integrity() on the compacted file"
    );
    eprintln!("      --temp-dir <dir>       Directory for temporary external-sort spillover files");
    eprintln!(
        "      --mem-limit-tuples <N> Max tuples in memory per sort stream (default: 2000000)"
    );
    eprintln!("      --buffer-pool-mb <MB>  Buffer pool size in MB (default: 64)");
    eprintln!("  -h, --help                 Show this help message");
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn run(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let mut db_arg: Option<&str> = None;
    let mut output_path: Option<PathBuf> = None;
    let mut compact_cfg = CompactConfig::default();
    let mut buffer_pool_mb: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_usage(prog);
                return Ok(());
            }
            "-o" | "--output" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Error: Missing value for '{}'.", args[i - 1]);
                    process::exit(1);
                };
                output_path = Some(PathBuf::from(val));
            }
            "--verify" => {
                compact_cfg.verify = true;
            }
            "--temp-dir" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Error: Missing value for '--temp-dir'.");
                    process::exit(1);
                };
                compact_cfg.temp_dir = Some(PathBuf::from(val));
            }
            "--mem-limit-tuples" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Error: Missing value for '--mem-limit-tuples'.");
                    process::exit(1);
                };
                let parsed: usize = val.parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid '--mem-limit-tuples' value '{val}'.");
                    process::exit(1);
                });
                compact_cfg.mem_limit_tuples = parsed;
            }
            "--buffer-pool-mb" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    eprintln!("Error: Missing value for '--buffer-pool-mb'.");
                    process::exit(1);
                };
                let parsed: usize = val.parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid '--buffer-pool-mb' value '{val}'.");
                    process::exit(1);
                });
                buffer_pool_mb = Some(parsed);
            }
            other if other.starts_with('-') => {
                eprintln!("Error: Unknown option '{other}'.");
                print_usage(prog);
                process::exit(1);
            }
            pos => {
                if db_arg.is_some() {
                    eprintln!("Error: Unexpected positional argument '{pos}'.");
                    print_usage(prog);
                    process::exit(1);
                }
                db_arg = Some(pos);
            }
        }
        i += 1;
    }

    let Some(db_arg) = db_arg else {
        print_usage(prog);
        process::exit(1);
    };

    let db_path = match resolve_existing_db_file(Path::new(db_arg)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error: {e}");
            process::exit(1);
        }
    };

    let mut db_cfg = DatabaseConfig::default();
    if let Some(mb) = buffer_pool_mb {
        let bytes = mb.saturating_mul(1024 * 1024);
        db_cfg = db_cfg.with_buffer_pool_bytes(bytes);
        compact_cfg.buffer_pool_bytes = bytes;
    }

    let (summary, target_label) = match output_path {
        Some(out) => {
            let db = Database::open_with_config(&db_path, db_cfg.with_read_only(true))?;
            let summary = db.compact_to_with_config(&out, &compact_cfg)?;
            (summary, out.display().to_string())
        }
        None => {
            let summary = Database::compact_file_with_config(&db_path, &compact_cfg, db_cfg)?;
            (summary, format!("{} (in-place)", db_path.display()))
        }
    };

    let delta_pct = if summary.bytes_before > 0 {
        let saved = summary.bytes_before as f64 - summary.bytes_after as f64;
        (saved / summary.bytes_before as f64) * 100.0
    } else {
        0.0
    };

    println!("Compacted -> {target_label}");
    println!(
        "  Pages:     {} -> {} ({} free reclaimed)",
        summary.pages_before, summary.pages_after, summary.free_pages_reclaimed
    );
    println!(
        "  Size:      {} -> {} ({:+.1}%)",
        format_bytes(summary.bytes_before),
        format_bytes(summary.bytes_after),
        -delta_pct
    );
    println!(
        "  Graph:     {} node(s), {} edge(s), {} secondary index(es) rebuilt",
        summary.node_count, summary.edge_count, summary.secondary_indexes_rebuilt
    );
    println!("  Elapsed:   {:.3}s", summary.elapsed_secs);
    if compact_cfg.verify {
        println!("  Integrity: OK");
    }

    Ok(())
}
