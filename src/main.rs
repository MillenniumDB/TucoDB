use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process;

use rust_db::storage::bplus_tree::{BPlusTree, Record};
use rust_db::storage::buffer_manager::BufferManager;

struct TempDbFile(PathBuf);

impl Drop for TempDbFile {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn run_file_test(filepath: &str) -> Result<(), Box<dyn std::error::Error>> {
    let input_path = Path::new(filepath);
    let file = File::open(input_path)?;

    // Create temporary database file for the buffer manager
    let temp_db_path = env::temp_dir().join(format!(
        "main_bpt_{}_{}.db",
        process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let _cleanup_guard = TempDbFile(temp_db_path.clone());

    // Buffer manager with 1024 pages (4 MB pool)
    let buffer_manager = BufferManager::with_page_count(1024)?;
    let graph_id = buffer_manager.register_graph(&temp_db_path)?;

    // Create a new B+Tree for 4-byte records
    let btree = BPlusTree::<4>::create(buffer_manager.clone(), graph_id)?;

    // Read the file line by line and insert positive integers
    let reader = BufReader::new(file);
    for (line_num, line_res) in reader.lines().enumerate() {
        let line = line_res?;
        let trimmed = line.trim().trim_start_matches('\u{feff}');
        if trimmed.is_empty() {
            continue;
        }

        let number: u32 = match trimmed.parse() {
            Ok(n) => n,
            Err(e) => {
                eprintln!("Warning: skipping line {}: {}", line_num + 1, e);
                continue;
            }
        };

        // Big-endian encoding preserves unsigned integer numerical order in byte comparison
        let bytes = number.to_be_bytes();
        let record = Record::new(bytes);
        btree.insert(&record)?;
    }

    // Iterate over all records in the B+Tree from min to max
    let min = Record::<4>::zero();
    let max = Record::<4>::max_value();
    let iter = btree.get_range(&min, &max)?;

    // Recreate the integer from the 4 big-endian bytes and print it
    for record in iter {
        let rec = record?;
        let number = u32::from_be_bytes(*rec);
        println!("{}", number);
    }

    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();

    if args.len() >= 2 {
        run_file_test(&args[1])?;
    } else {
        println!("Usage: {} <filepath>", args[0]);
        println!("Example: cargo run -- numbers.txt");
    }

    Ok(())
}
