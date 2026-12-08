use std::fs;
use std::io::{self, BufReader, IsTerminal};
use std::path::Path;
use std::process;
use std::time::Instant;

use rust_db::catalog::import::{BulkImporter, ImportConfig};

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  {} import <input_graph_file> <output_graph_folder>", prog);
    eprintln!("  {} import - <output_graph_folder>", prog);
    eprintln!("  <stream> | {} import <output_graph_folder>", prog);
    eprintln!();
    eprintln!("Examples:");
    eprintln!("  {} import data/graph.qm data/my_graph", prog);
    eprintln!("  bzcat data/graph.qm.bz2 | {} import - data/my_graph", prog);
    eprintln!("  bzcat data/graph.qm.bz2 | {} import data/my_graph", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  -h, --help    Show this help message");
}

pub fn run(prog: &str, args: &[String]) {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage(prog);
        return;
    }

    let (input_path, output_dir): (Option<&Path>, &Path) = match args {
        [input, out] if input == "-" => (None, Path::new(out)),
        [input, out] => (Some(Path::new(input)), Path::new(out)),
        [out] if !io::stdin().is_terminal() => (None, Path::new(out)),
        _ => {
            if args.len() > 2 {
                eprintln!("Error: Too many arguments.");
            }
            print_usage(prog);
            process::exit(1);
        }
    };

    if output_dir.is_file() {
        eprintln!(
            "Error: Output path '{}' is an existing file; expected a graph folder path.",
            output_dir.display()
        );
        process::exit(1);
    }
    if let Err(e) = fs::create_dir_all(output_dir) {
        eprintln!(
            "Error creating graph folder {}: {}",
            output_dir.display(),
            e
        );
        process::exit(1);
    }

    println!("Starting bulk import...");
    if let Some(path) = input_path {
        println!("  Input:  {}", path.display());
    } else {
        println!("  Input:  <stdin>");
    }
    println!("  Output: {}", output_dir.display());

    let start_total = Instant::now();
    let mut importer = match BulkImporter::new(ImportConfig::default()) {
        Ok(imp) => imp,
        Err(e) => {
            eprintln!("Error initializing BulkImporter: {}", e);
            process::exit(1);
        }
    };

    let (summary, read_secs, elapsed) = if let Some(path) = input_path {
        let content = match fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("Error reading input file {}: {}", path.display(), e);
                process::exit(1);
            }
        };
        let read_secs = start_total.elapsed().as_secs_f64();
        println!("File read in {:.3}s ({} bytes)", read_secs, content.len());

        let start_import = Instant::now();
        let summary = match importer.import_from_str(&content, output_dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error during bulk import: {}", e);
                process::exit(1);
            }
        };
        (summary, read_secs, start_import.elapsed().as_secs_f64())
    } else {
        let stdin = io::stdin();
        let mut reader = BufReader::with_capacity(4 * 1024 * 1024, stdin.lock());
        let summary = match importer.import_from_reader(&mut reader, output_dir) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("Error during bulk import from stdin: {}", e);
                process::exit(1);
            }
        };
        let elapsed = start_total.elapsed().as_secs_f64();
        let read_secs = summary.timings.read_secs;
        (summary, read_secs, elapsed)
    };

    let total_elapsed = start_total.elapsed().as_secs_f64();
    println!("Import completed successfully in {:.3}s!", elapsed);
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
            "  File read:             {:.3}s ({:5.1}%)",
            read_secs,
            pct(read_secs)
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
