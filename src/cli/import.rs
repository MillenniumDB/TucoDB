use std::fs;
use std::io::{self, BufReader, IsTerminal};
use std::path::{Path, PathBuf};
use std::process;
use std::time::Instant;

use tucodb::catalog::import::{BulkImporter, ImportConfig};

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!(
        "  {} import [OPTIONS] <input_graph_file> <output_db_file>",
        prog
    );
    eprintln!("  {} import [OPTIONS] - <output_db_file>", prog);
    eprintln!("  <stream> | {} import [OPTIONS] <output_db_file>", prog);
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  {} import data/graph.qm data/my_graph.db", prog);
    eprintln!("  {} import data/graph.qm.bz2 data/my_graph.db", prog);
    eprintln!("  {} import data/graph.qm.gz data/my_graph.db", prog);
    eprintln!("  {} import data/graph.qm.zst data/my_graph.db", prog);
    eprintln!("  {} import data/graph.qm.xz data/my_graph.db", prog);
    eprintln!(
        "  {} import --temp-dir /tmp/sort --mem-limit 1000000 data/graph.qm.zst data/my_graph.db",
        prog
    );
    eprintln!(
        "  cat data/graph.qm.zst | {} import - data/my_graph.db",
        prog
    );
    eprintln!(
        "  pbzip2 -dc data/huge.qm.bz2 | {} import data/my_graph.db",
        prog
    );
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --temp-dir <dir>       Directory for external-sort spill files");
    eprintln!(
        "  --mem-limit <tuples>   In-memory tuple limit before spilling to disk (default: 2000000)"
    );
    eprintln!("  -h, --help             Show this help message");
}

pub fn run(prog: &str, args: &[String]) {
    let mut temp_dir: Option<PathBuf> = None;
    let mut mem_limit: Option<usize> = None;
    let mut positional: Vec<&str> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_usage(prog);
                return;
            }
            "--temp-dir" => {
                i += 1;
                let Some(dir) = args.get(i) else {
                    eprintln!("Error: --temp-dir requires a directory path.");
                    process::exit(1);
                };
                temp_dir = Some(PathBuf::from(dir));
            }
            "--mem-limit" => {
                i += 1;
                match args.get(i).and_then(|v| v.parse::<usize>().ok()) {
                    Some(n) if n > 0 => mem_limit = Some(n),
                    _ => {
                        eprintln!("Error: --mem-limit requires a positive integer tuple count.");
                        process::exit(1);
                    }
                }
            }
            arg if arg.starts_with('-') && arg != "-" => {
                eprintln!("Error: Unknown option '{}'.", arg);
                print_usage(prog);
                process::exit(1);
            }
            arg => positional.push(arg),
        }
        i += 1;
    }

    let (input_path, output_dir): (Option<&Path>, &Path) = match positional.as_slice() {
        ["-", out] => (None, Path::new(out)),
        [input, out] => (Some(Path::new(input)), Path::new(out)),
        [out] if !io::stdin().is_terminal() => (None, Path::new(out)),
        _ => {
            if positional.len() > 2 {
                eprintln!("Error: Too many arguments.");
            }
            print_usage(prog);
            process::exit(1);
        }
    };

    if output_dir.is_dir() {
        eprintln!(
            "Error: Output path '{}' is an existing directory; expected a database file path.",
            output_dir.display()
        );
        process::exit(1);
    }

    let mut config = ImportConfig::default();
    if let Some(limit) = mem_limit {
        config.mem_limit_tuples = limit;
        if temp_dir.is_none() {
            temp_dir = Some(std::env::temp_dir());
        }
    }
    if let Some(dir) = temp_dir {
        if dir.is_file() {
            eprintln!(
                "Error: --temp-dir path '{}' is an existing file; expected a directory.",
                dir.display()
            );
            process::exit(1);
        }
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!(
                "Error creating temporary directory {}: {}",
                dir.display(),
                e
            );
            process::exit(1);
        }
        config.temp_dir = Some(dir);
    }

    println!("Starting bulk import...");
    if let Some(path) = input_path {
        println!("  Input:  {}", path.display());
    } else {
        println!("  Input:  <stdin>");
    }
    println!("  Output: {}", output_dir.display());

    let start_total = Instant::now();
    let mut importer = match BulkImporter::new(config) {
        Ok(imp) => imp,
        Err(e) => {
            eprintln!("Error initializing BulkImporter: {}", e);
            process::exit(1);
        }
    };

    let summary = if let Some(path) = input_path {
        match importer.import_from_file(path, output_dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error during bulk import from {}: {}", path.display(), e);
                process::exit(1);
            }
        }
    } else {
        let stdin = io::stdin();
        let mut reader = BufReader::with_capacity(4 * 1024 * 1024, stdin.lock());
        match importer.import_from_reader(&mut reader, output_dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error during bulk import from stdin: {}", e);
                process::exit(1);
            }
        }
    };

    let total_elapsed = start_total.elapsed().as_secs_f64();
    let read_secs = summary.timings.read_secs;
    println!("Import completed successfully in {:.3}s!", total_elapsed);
    println!("Summary:");
    println!("  Nodes imported:        {}", summary.node_count);
    println!("  Edges imported:        {}", summary.edge_count);
    println!("  Node label tuples:     {}", summary.node_label_count);
    println!("  Node property tuples:  {}", summary.node_key_count);
    println!("  Edge property tuples:  {}", summary.edge_key_count);
    println!(
        "  Total pages written:   {} ({} KB)",
        summary.total_pages,
        summary.total_pages * 4
    );
    println!("  Total import time:     {:.3}s", total_elapsed);
    let t = &summary.timings;
    let pct = |s: f64| {
        if total_elapsed > 0.0 {
            (s / total_elapsed) * 100.0
        } else {
            0.0
        }
    };
    println!("Phase timings:");
    if input_path.is_some() {
        println!(
            "  File read:             {:.3}s ({:5.1}%) ({} bytes)",
            read_secs,
            pct(read_secs),
            t.bytes_read
        );
    } else {
        println!(
            "  Stream read:           {:.3}s ({:5.1}%) ({} bytes)",
            read_secs,
            pct(read_secs),
            t.bytes_read
        );
    }
    println!(
        "  Parse & intern:        {:.3}s ({:5.1}%)",
        t.parse_secs,
        pct(t.parse_secs)
    );
    println!(
        "  Ext2ID prep:           {:.3}s ({:5.1}%)",
        t.ext2id_prep_secs,
        pct(t.ext2id_prep_secs)
    );
    println!(
        "  B+Tree permute/sort:   {:.3}s ({:5.1}%)",
        t.bpt_sort_secs,
        pct(t.bpt_sort_secs)
    );
    println!(
        "  B+Tree pack & write:   {:.3}s ({:5.1}%)",
        t.bpt_write_secs,
        pct(t.bpt_write_secs)
    );
    println!(
        "  Catalog finalize:      {:.3}s ({:5.1}%)",
        t.finalize_secs,
        pct(t.finalize_secs)
    );
    println!("  Per-tree breakdown (sort / write / pages):");
    for tree in &t.trees {
        println!(
            "    {:<20} {:7.3}s / {:7.3}s / {} pages",
            tree.name, tree.sort_secs, tree.write_secs, tree.pages
        );
    }
    if summary.parsing_errors > 0 {
        eprintln!("  Parsing warnings:      {}", summary.parsing_errors);
    }
}
