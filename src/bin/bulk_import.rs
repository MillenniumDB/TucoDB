use std::env;
use std::fs;
use std::path::Path;
use std::process;
use std::time::Instant;

use rust_db::catalog::import::{BulkImporter, ImportConfig};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("Usage: {} <input_graph_file> <output_graph_folder>", args[0]);
        eprintln!("Example: {} data/graph.qm data/my_graph", args[0]);
        process::exit(1);
    }

    let input_path = Path::new(&args[1]);
    let output_dir = Path::new(&args[2]);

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
    println!("  Input:  {}", input_path.display());
    println!("  Output: {}", output_dir.display());

    let start_read = Instant::now();
    let content = match fs::read_to_string(input_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Error reading input file {}: {}", input_path.display(), e);
            process::exit(1);
        }
    };
    println!(
        "File read in {:.2}s ({} bytes)",
        start_read.elapsed().as_secs_f64(),
        content.len()
    );

    let start_import = Instant::now();
    let mut importer = match BulkImporter::new(ImportConfig::default()) {
        Ok(imp) => imp,
        Err(e) => {
            eprintln!("Error initializing BulkImporter: {}", e);
            process::exit(1);
        }
    };

    let summary = match importer.import_from_str(&content, output_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error during bulk import: {}", e);
            process::exit(1);
        }
    };

    let elapsed = start_import.elapsed().as_secs_f64();
    println!("Import completed successfully in {:.2}s!", elapsed);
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
    if summary.parsing_errors > 0 {
        eprintln!("  Parsing warnings/errors: {}", summary.parsing_errors);
        for msg in &summary.error_messages {
            eprintln!("    {}", msg);
        }
    }
}
