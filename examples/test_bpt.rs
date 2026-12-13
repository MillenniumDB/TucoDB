use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process;

use hupaludb::storage::bplus_tree::{BPlusTree, Record};
use hupaludb::storage::buffer_manager::BufferManager;

struct TempDbFile(PathBuf);

impl Drop for TempDbFile {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: {} <filepath>", args[0]);
        process::exit(1);
    }

    let input_path = Path::new(&args[1]);
    let file = match File::open(input_path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("Error opening file {:?}: {}", input_path, e);
            process::exit(1);
        }
    };

    // Create temporary database file for the buffer manager
    let temp_db_path = env::temp_dir().join(format!(
        "test_bpt_{}_{}.db",
        process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _cleanup_guard = TempDbFile(temp_db_path.clone());

    // Buffer manager with 1024 pages (4 MB pool)
    let buffer_manager = match BufferManager::with_page_count(1024) {
        Ok(bm) => bm,
        Err(e) => {
            eprintln!("Error creating buffer manager: {}", e);
            process::exit(1);
        }
    };

    let graph_id = match buffer_manager.register_graph(&temp_db_path) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("Error registering database file: {}", e);
            process::exit(1);
        }
    };

    // Create a new B+Tree for 4-byte records
    let btree = match BPlusTree::<4>::create(buffer_manager.clone(), graph_id) {
        Ok(tree) => tree,
        Err(e) => {
            eprintln!("Error creating B+Tree: {}", e);
            process::exit(1);
        }
    };

    // Read the file line by line and insert positive integers
    let reader = BufReader::new(file);
    for (line_num, line_res) in reader.lines().enumerate() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("Error reading line {}: {}", line_num + 1, e);
                process::exit(1);
            }
        };

        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }

        let number: u32 = match trimmed.parse() {
            Ok(num) => num,
            Err(e) => {
                eprintln!(
                    "Error parsing integer '{}' on line {}: {}",
                    trimmed,
                    line_num + 1,
                    e
                );
                process::exit(1);
            }
        };

        // Big-endian encoding preserves unsigned integer numerical order in byte comparison
        let bytes = number.to_be_bytes();
        let record = Record::new(bytes);

        if let Err(e) = btree.insert(&record) {
            eprintln!("Error inserting record {}: {}", number, e);
            process::exit(1);
        }
    }

    // Iterate over all records in the B+Tree from min to max
    let min = Record::<4>::zero();
    let max = Record::<4>::max_value();

    let iter = match btree.get_range(&min, &max) {
        Ok(it) => it,
        Err(e) => {
            eprintln!("Error retrieving range from B+Tree: {}", e);
            process::exit(1);
        }
    };

    // Recreate the integer from the 4 big-endian bytes and print it
    for item in iter {
        match item {
            Ok(record) => {
                let number = u32::from_be_bytes(*record);
                println!("{}", number);
            }
            Err(e) => {
                eprintln!("Error during iteration: {}", e);
                process::exit(1);
            }
        }
    }
}
