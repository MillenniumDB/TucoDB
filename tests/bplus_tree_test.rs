use tempfile::NamedTempFile;

use rust_db::storage::bplus_tree::BPlusTree;
use rust_db::storage::bplus_tree::Record;
use rust_db::storage::buffer_manager::BufferManager;

#[test]
fn test_bplus_tree_basic_insert_and_duplicate() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(10).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<10>::create(bm.clone(), gid).unwrap();
    tree.check().unwrap();

    let r1 = Record::new([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    let r2 = Record::new([1, 2, 3, 4, 5, 6, 7, 8, 9, 20]);
    let r3 = Record::new([1, 2, 3, 4, 5, 6, 7, 8, 9, 15]);

    assert!(tree.insert(&r1).unwrap());
    assert!(tree.insert(&r2).unwrap());
    assert!(tree.insert(&r3).unwrap());

    // Duplicate check
    assert!(!tree.insert(&r1).unwrap());
    assert!(!tree.insert(&r2).unwrap());
    assert!(!tree.insert(&r3).unwrap());

    tree.check().unwrap();

    // Range scan all
    let min = Record::zero();
    let max = Record::max_value();
    let records: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(records.len(), 3);
    assert_eq!(records[0], r1);
    assert_eq!(records[1], r3);
    assert_eq!(records[2], r2);
}

#[test]
fn test_bplus_tree_leaf_split_and_ordering() {
    let temp_file = NamedTempFile::new().unwrap();
    // 50 pages in buffer pool
    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<10>::create(bm.clone(), gid).unwrap();

    // Insert 500 records. For N = 10, a page holds ~200-400 records depending on compression.
    // 500 records will definitely cause leaf splits and directory entries!
    let mut expected = Vec::new();
    for i in (0..500u32).rev() {
        let mut bytes = [0u8; 10];
        bytes[0..4].copy_from_slice(&i.to_be_bytes());
        bytes[4..8].copy_from_slice(&(i * 7).to_be_bytes());
        bytes[8] = (i % 256) as u8;
        bytes[9] = ((i / 256) % 256) as u8;

        let rec = Record::new(bytes);
        assert!(tree.insert(&rec).unwrap());
        expected.push(rec);
    }

    tree.check().unwrap();
    expected.sort();

    // Verify all 500 records via range scan
    let min = Record::zero();
    let max = Record::max_value();
    let records: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(records.len(), 500);
    assert_eq!(records, expected);

    // Verify sub-range scan
    let sub_min = expected[100];
    let sub_max = expected[200];
    let sub_records: Vec<_> = tree
        .get_range(&sub_min, &sub_max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(sub_records.len(), 101);
    assert_eq!(sub_records, expected[100..=200]);
}

#[test]
fn test_bplus_tree_large_multi_level_split() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(200).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    // Test with N = 16 (common quad / path record size in graph databases)
    let tree = BPlusTree::<16>::create(bm.clone(), gid).unwrap();

    // Insert 2500 records with varying prefixes
    let mut expected = Vec::new();
    for i in 0..2500u32 {
        let mut bytes = [0u8; 16];
        // Create realistic graph triple keys: (subject, predicate, object)
        let s = i % 50;
        let p = (i * 3) % 20;
        let o = i;
        bytes[0..4].copy_from_slice(&s.to_be_bytes());
        bytes[4..8].copy_from_slice(&p.to_be_bytes());
        bytes[8..12].copy_from_slice(&o.to_be_bytes());
        bytes[12..16].copy_from_slice(&(i * 11).to_be_bytes());

        let rec = Record::new(bytes);
        assert!(tree.insert(&rec).unwrap());
        expected.push(rec);
    }

    tree.check().unwrap();
    expected.sort();

    let min = Record::zero();
    let max = Record::max_value();
    let records: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(records.len(), 2500);
    assert_eq!(records, expected);

    // Test cardinality estimation
    let est = tree.estimate_records(&min, &max).unwrap();
    assert!(est > 0.0);
}

#[test]
fn test_bplus_tree_delete() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<10>::create(bm.clone(), gid).unwrap();

    let mut records = Vec::new();
    for i in 0..200u32 {
        let mut bytes = [0u8; 10];
        bytes[0..4].copy_from_slice(&i.to_be_bytes());
        let rec = Record::new(bytes);
        assert!(tree.insert(&rec).unwrap());
        records.push(rec);
    }

    tree.check().unwrap();

    // Delete every second record
    for (i, rec) in records.iter().enumerate() {
        if i % 2 == 0 {
            assert!(tree.delete(rec).unwrap());
            // Double delete should return false
            assert!(!tree.delete(rec).unwrap());
        }
    }

    tree.check().unwrap();

    // Verify remaining 100 records
    let min = Record::zero();
    let max = Record::max_value();
    let remaining: Vec<_> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();

    assert_eq!(remaining.len(), 100);
    let expected_remaining: Vec<_> = records
        .into_iter()
        .enumerate()
        .filter(|(i, _)| i % 2 != 0)
        .map(|(_, r)| r)
        .collect();
    assert_eq!(remaining, expected_remaining);
}

#[test]
fn test_bplus_tree_4_byte_integers() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<4>::create(bm.clone(), gid).unwrap();

    // Insert 1000 numbers in pseudo-random order
    let numbers: Vec<u32> = (1..=1000).map(|x| (x * 37) % 1000 + 1).collect();
    // Dedup to know exact expected set
    let mut unique_numbers = numbers.clone();
    unique_numbers.sort_unstable();
    unique_numbers.dedup();

    for &num in &numbers {
        let rec = Record::new(num.to_be_bytes());
        let _ = tree.insert(&rec).unwrap();
    }

    tree.check().unwrap();

    let min = Record::zero();
    let max = Record::max_value();
    let retrieved: Vec<u32> = tree
        .get_range(&min, &max)
        .unwrap()
        .map(|r| u32::from_be_bytes(*r.unwrap()))
        .collect();

    assert_eq!(retrieved, unique_numbers);
}
