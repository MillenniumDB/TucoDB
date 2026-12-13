use std::fs::OpenOptions;
use std::io::Write;
use tempfile::NamedTempFile;

use hupaludb::storage::bplus_tree::bulk_load::{DictCountStat, NoStat};
use hupaludb::storage::bplus_tree::{BPlusTree, Record};
use hupaludb::storage::buffer_manager::BufferManager;
use hupaludb::storage::page::{PAGE_SIZE, PageId};

#[test]
fn test_bulk_load_empty() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();

    let records: Vec<Record<10>> = Vec::new();
    let res = BPlusTree::<10>::bulk_load(&mut file, records, 0, NoStat).unwrap();
    file.flush().unwrap();

    assert_eq!(res.leaf_pages_count, 1);
    assert_eq!(res.dir_pages_count, 1);
    assert_eq!(res.root_page_number, 1);

    let bm = BufferManager::with_page_count(10).unwrap();
    let gid = bm.register_graph(&path).unwrap();

    let tree = BPlusTree::<10>::open(bm.clone(), PageId::new(gid, res.root_page_number));

    let min = Record::zero();
    let max = Record::max_value();
    let count = tree.get_range(&min, &max).unwrap().count();
    assert_eq!(count, 0);
}

#[test]
fn test_bulk_load_single_leaf() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();

    // 50 records fit easily in one leaf page
    let mut records = Vec::new();
    for i in 0..50u32 {
        let mut bytes = [0u8; 10];
        bytes[0..4].copy_from_slice(&i.to_be_bytes());
        bytes[4..8].copy_from_slice(&(i * 3).to_be_bytes());
        records.push(Record::new(bytes));
    }
    records.sort();

    let res = BPlusTree::<10>::bulk_load(&mut file, records.clone(), 0, NoStat).unwrap();
    file.flush().unwrap();

    assert_eq!(res.leaf_pages_count, 1);
    assert_eq!(res.dir_pages_count, 1);
    assert_eq!(res.root_page_number, 1);

    let bm = BufferManager::with_page_count(10).unwrap();
    let gid = bm.register_graph(&path).unwrap();

    let tree = BPlusTree::<10>::open(bm.clone(), PageId::new(gid, res.root_page_number));

    let min = Record::zero();
    let max = Record::max_value();
    let loaded: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(loaded, records);
}

#[test]
fn test_bulk_load_multi_leaf() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();

    // 1,000 records: with N = 10, spans ~3-5 leaf pages
    let mut records = Vec::new();
    for i in 0..1000u32 {
        let mut bytes = [0u8; 10];
        bytes[0..4].copy_from_slice(&i.to_be_bytes());
        bytes[4..8].copy_from_slice(&(i * 7).to_be_bytes());
        bytes[8] = (i % 256) as u8;
        bytes[9] = ((i / 256) % 256) as u8;
        records.push(Record::new(bytes));
    }
    records.sort();

    let res = BPlusTree::<10>::bulk_load(&mut file, records.clone(), 0, NoStat).unwrap();
    file.flush().unwrap();

    assert!(res.leaf_pages_count > 1);
    assert_eq!(res.root_page_number, res.leaf_pages_count);

    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(&path).unwrap();

    let tree = BPlusTree::<10>::open(bm.clone(), PageId::new(gid, res.root_page_number));

    let min = Record::zero();
    let max = Record::max_value();
    let loaded: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(loaded.len(), 1000);
    assert_eq!(loaded, records);

    // Verify sub-range scan
    let sub_min = records[250];
    let sub_max = records[750];
    let sub_loaded: Vec<_> = tree
        .get_range(&sub_min, &sub_max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(sub_loaded, records[250..=750]);
}

#[test]
fn test_bulk_load_large_multi_level_directory() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();

    // 25,000 records: spans ~100 leaves, causes directory splits
    let mut records = Vec::with_capacity(25_000);
    for i in 0..25_000u32 {
        let mut bytes = [0u8; 10];
        bytes[0..4].copy_from_slice(&i.to_be_bytes());
        bytes[4..8].copy_from_slice(&(i.wrapping_mul(31)).to_be_bytes());
        bytes[8] = (i % 256) as u8;
        bytes[9] = ((i / 256) % 256) as u8;
        records.push(Record::new(bytes));
    }
    records.sort();

    let res = BPlusTree::<10>::bulk_load(&mut file, records.clone(), 0, NoStat).unwrap();
    file.flush().unwrap();

    assert!(res.leaf_pages_count > 10);
    assert!(res.dir_pages_count >= 1);

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&path).unwrap();

    let tree = BPlusTree::<10>::open(bm.clone(), PageId::new(gid, res.root_page_number));

    let min = Record::zero();
    let max = Record::max_value();
    let loaded: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(loaded.len(), 25_000);
    assert_eq!(loaded, records);
}

#[test]
fn test_bulk_load_at_non_zero_offset_and_stats() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();

    // Write 5 dummy pages (e.g. Page 0 is catalog, Pages 1..4 are strings)
    let dummy_pages = [0xAAu8; PAGE_SIZE * 5];
    file.write_all(&dummy_pages).unwrap();

    let first_leaf_page = 5;

    // Create records with grouped prefix IDs (first 4 bytes)
    // 50 records for ID 1, 100 records for ID 2, 75 records for ID 10
    let mut records = Vec::new();
    for i in 0..50u32 {
        let mut b = [0u8; 10];
        b[0..4].copy_from_slice(&1u32.to_be_bytes());
        b[4..8].copy_from_slice(&i.to_be_bytes());
        records.push(Record::new(b));
    }
    for i in 0..100u32 {
        let mut b = [0u8; 10];
        b[0..4].copy_from_slice(&2u32.to_be_bytes());
        b[4..8].copy_from_slice(&i.to_be_bytes());
        records.push(Record::new(b));
    }
    for i in 0..75u32 {
        let mut b = [0u8; 10];
        b[0..4].copy_from_slice(&10u32.to_be_bytes());
        b[4..8].copy_from_slice(&i.to_be_bytes());
        records.push(Record::new(b));
    }
    records.sort();

    let mut dict_stat = DictCountStat::new();
    let res =
        BPlusTree::<10>::bulk_load(&mut file, records.clone(), first_leaf_page, &mut dict_stat)
            .unwrap();
    dict_stat.finish();
    file.flush().unwrap();

    // Verify stats
    assert_eq!(dict_stat.total, 225);
    assert_eq!(dict_stat.counts.get(&1), Some(&50));
    assert_eq!(dict_stat.counts.get(&2), Some(&100));
    assert_eq!(dict_stat.counts.get(&10), Some(&75));

    // Verify pages start at first_leaf_page
    assert!(res.root_page_number >= first_leaf_page);

    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(&path).unwrap();

    let tree = BPlusTree::<10>::open(bm.clone(), PageId::new(gid, res.root_page_number));

    let min = Record::zero();
    let max = Record::max_value();
    let loaded: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(loaded, records);
}
