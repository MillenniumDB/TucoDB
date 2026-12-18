use std::path::Path;
use std::process;

use tucodb::catalog::NodeName;
use tucodb::catalog::ids::{EdgeId, KeyId, NodeId};
use tucodb::storage::bplus_tree::Record;
use tucodb::storage::resolve_existing_graph_folder;
use tucodb::{Database, DatabaseConfig, PAGE_SIZE};

pub fn print_usage(prog: &str) {
    eprintln!("Usage:");
    eprintln!("  {} inspect [--check] <graph_folder>", prog);
    eprintln!();
    eprintln!("Example:");
    eprintln!("  {} inspect my_graph", prog);
    eprintln!();
    eprintln!("Options:");
    eprintln!("  --check       Only check the file's structure (B+trees, paired trees, stats,");
    eprintln!("                pages, free list, search indexes); exit 1 if a problem is found");
    eprintln!("  -h, --help    Show this help message");
}

pub fn run(prog: &str, args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage(prog);
        return Ok(());
    }

    let check_only = args.iter().any(|a| a == "--check");
    let args: Vec<&String> = args.iter().filter(|a| *a != "--check").collect();
    if args.len() != 1 {
        if args.len() > 1 {
            eprintln!("Error: Too many arguments.");
        }
        print_usage(prog);
        process::exit(1);
    }

    let graph_folder = Path::new(args[0]);
    let db_path = match resolve_existing_graph_folder(graph_folder) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error: {}", e);
            process::exit(1);
        }
    };

    let file_metadata = std::fs::metadata(&db_path)?;
    let file_size = file_metadata.len();
    let total_pages = file_size / 4096;

    let db = Database::open_with_config(
        &db_path,
        DatabaseConfig::default()
            .with_buffer_pool_bytes(1024 * PAGE_SIZE)
            .with_read_only(true),
    )?;
    let catalog = db.catalog();
    let graph_id = catalog.graph_id;

    if check_only {
        let problems = db.check_integrity()?;
        if problems.is_empty() {
            println!(
                "OK: {} ({} pages) passed every structural check",
                db_path.display(),
                total_pages
            );
            return Ok(());
        }
        for p in &problems {
            println!("PROBLEM: {p}");
        }
        eprintln!("{} problem(s) found", problems.len());
        process::exit(1);
    }

    println!("========================================================");
    println!(" GRAPH FOLDER:  {}", graph_folder.display());
    println!(" DATABASE FILE: {}", db_path.display());
    println!(" Format version: {}", catalog.format_version());
    println!(" File size: {} bytes ({} pages)", file_size, total_pages);
    println!("========================================================");

    // Global Statistics
    let stats = catalog.stats.read().unwrap();
    println!("\n--- CATALOG STATISTICS ---");
    println!("  Total Nodes:           {}", stats.node_count);
    println!("  Total Edges:           {}", stats.edge_count);
    println!("  Node Label Tuples:     {}", stats.node_label_count);
    println!("  Node Property Tuples:  {}", stats.node_key_count);
    println!("  Edge Property Tuples:  {}", stats.edge_key_count);

    // Dictionaries
    println!("\n--- LABELS DICTIONARY ---");
    if stats.labels.is_empty() {
        println!("  (none)");
    } else {
        let mut labels: Vec<_> = stats.labels.iter().collect();
        labels.sort_by_key(|(_, info)| info.id);
        for (name, info) in labels {
            println!(
                "  [{}] \"{}\" -> nodes: {}, edges: {}",
                info.id, name, info.node_count, info.edge_count
            );
        }
    }

    println!("\n--- PROPERTY KEYS DICTIONARY ---");
    if stats.keys.is_empty() {
        println!("  (none)");
    } else {
        let mut keys: Vec<_> = stats.keys.iter().collect();
        keys.sort_by_key(|(_, info)| info.id);
        for (name, info) in keys {
            println!(
                "  [{}] \"{}\" -> nodes: {}, edges: {}",
                info.id, name, info.node_count, info.edge_count
            );
        }
    }

    println!("\n--- TENSOR KEYS ---");
    if stats.tensor_types.is_empty() {
        println!("  (none)");
    } else {
        for meta in stats.tensor_types.values() {
            let kname = stats
                .keys_vec
                .get(meta.key_id as usize)
                .cloned()
                .unwrap_or_else(|| format!("<key:{}>", meta.key_id));
            // `(tensors, extents)` of the node or edge store.
            let count = |is_edge: bool| -> tucodb::Result<(u32, usize)> {
                if meta.store(is_edge).next_slot == 0 {
                    return Ok((0, 0));
                }
                let extents = catalog.tensors.get_or_open_store(meta, is_edge)?.extents();
                let live: Vec<_> = extents.iter().filter(|e| !e.is_released()).collect();
                Ok((live.iter().map(|e| e.alive).sum(), live.len()))
            };
            let ((nodes, node_extents), (edges, edge_extents)) = (count(false)?, count(true)?);
            println!(
                "  [{}] \"{}\" -> {} (nodes: {} in {} extents, edges: {} in {} extents)",
                meta.key_id, kname, meta.ty, nodes, node_extents, edges, edge_extents
            );
        }
    }

    println!("\n--- SECONDARY INDEXES ---");
    if stats.secondary_indexes.is_empty() {
        println!("  (none)");
    } else {
        let mut indexes: Vec<_> = stats.secondary_indexes.values().collect();
        indexes.sort_by_key(|m| m.id);
        for meta in indexes {
            println!(
                "  [{}] \"{}\" ({} on {} \"{}\") -> root_page: {}, aux_page: {}, config: {}B",
                meta.id,
                meta.name,
                meta.kind,
                meta.target,
                meta.key_or_label,
                meta.root_page,
                meta.aux_page,
                meta.config.len()
            );
        }
    }

    // Helper closures to resolve names
    let get_label_name = |lid: u32| -> String {
        stats
            .labels_vec
            .get(lid as usize)
            .cloned()
            .unwrap_or_else(|| format!("<label:{}>", lid))
    };
    let get_key_name = |kid: u32| -> String {
        stats
            .keys_vec
            .get(kid as usize)
            .cloned()
            .unwrap_or_else(|| format!("<key:{}>", kid))
    };

    // Helper to decode Node name
    let resolve_node_name = |nid: NodeId| -> String {
        if let Ok(Some(name)) = catalog.get_node_name_typed(nid) {
            name.to_string()
        } else {
            format!("<node:{}>", nid)
        }
    };

    // Nodes
    println!("\n--- NODES (scanned from node_name B+Tree) ---");
    let node_iter = catalog
        .node_name
        .get_range(&Record::zero(), &Record::max_value())?;
    let mut node_count = 0;
    for rec_res in node_iter {
        let rec = rec_res?;
        let nid = NodeId::from_6_bytes(rec[0..6].try_into().unwrap(), graph_id);
        let val_rec = Record::<9>::from_slice(&rec[6..15]);
        let name = NodeName::from_record(&val_rec, |off| catalog.get_ext_bytes(off))?;
        println!("  Node #{}: name = {}", nid, name);
        node_count += 1;
    }
    if node_count == 0 {
        println!("  (none)");
    }

    // Node Labels
    println!("\n--- NODE LABELS (scanned from node_label B+Tree) ---");
    let nl_iter = catalog
        .node_label
        .get_range(&Record::zero(), &Record::max_value())?;
    let mut nl_count = 0;
    for rec_res in nl_iter {
        let rec = rec_res?;
        let nid = NodeId::from_6_bytes(rec[0..6].try_into().unwrap(), graph_id);
        let lid = u32::from_be_bytes(rec[6..10].try_into().unwrap());
        println!(
            "  Node {} has label :{}",
            resolve_node_name(nid),
            get_label_name(lid)
        );
        nl_count += 1;
    }
    if nl_count == 0 {
        println!("  (none)");
    }

    // Node Properties
    println!("\n--- NODE PROPERTIES (scanned from node_key_value B+Tree) ---");
    let nkv_iter = catalog
        .node_key_value
        .get_range(&Record::zero(), &Record::max_value())?;
    let mut nkv_count = 0;
    for rec_res in nkv_iter {
        let rec = rec_res?;
        let nid = NodeId::from_6_bytes(rec[0..6].try_into().unwrap(), graph_id);
        let kid = u32::from_be_bytes(rec[6..10].try_into().unwrap());
        let val_rec = Record::<9>::from_slice(&rec[10..19]);
        let val = catalog.decode_property_value(KeyId::new(kid, graph_id), false, &val_rec)?;
        println!(
            "  Node {} . {}: {}",
            resolve_node_name(nid),
            get_key_name(kid),
            val
        );
        nkv_count += 1;
    }
    if nkv_count == 0 {
        println!("  (none)");
    }

    // Edges
    println!("\n--- EDGES (scanned from from_to_label_edge B+Tree) ---");
    let ftle_iter = catalog
        .from_to_label_edge
        .get_range(&Record::zero(), &Record::max_value())?;
    let mut edge_count = 0;
    for rec_res in ftle_iter {
        let rec = rec_res?;
        let from_nid = NodeId::from_6_bytes(rec[0..6].try_into().unwrap(), graph_id);
        let to_nid = NodeId::from_6_bytes(rec[6..12].try_into().unwrap(), graph_id);
        let lid = u32::from_be_bytes(rec[12..16].try_into().unwrap());
        let eid = EdgeId::from_6_bytes(rec[16..22].try_into().unwrap(), graph_id);
        println!(
            "  Edge #{} : {} -> {} :{}",
            eid,
            resolve_node_name(from_nid),
            resolve_node_name(to_nid),
            get_label_name(lid)
        );
        edge_count += 1;
    }
    if edge_count == 0 {
        println!("  (none)");
    }

    // Edge Properties
    println!("\n--- EDGE PROPERTIES (scanned from edge_key_value B+Tree) ---");
    let ekv_iter = catalog
        .edge_key_value
        .get_range(&Record::zero(), &Record::max_value())?;
    let mut ekv_count = 0;
    for rec_res in ekv_iter {
        let rec = rec_res?;
        let eid = EdgeId::from_6_bytes(rec[0..6].try_into().unwrap(), graph_id);
        let kid = u32::from_be_bytes(rec[6..10].try_into().unwrap());
        let val_rec = Record::<9>::from_slice(&rec[10..19]);
        let val = catalog.decode_property_value(KeyId::new(kid, graph_id), true, &val_rec)?;
        println!("  Edge #{} . {}: {}", eid, get_key_name(kid), val);
        ekv_count += 1;
    }
    if ekv_count == 0 {
        println!("  (none)");
    }

    println!("\n========================================================");
    Ok(())
}
