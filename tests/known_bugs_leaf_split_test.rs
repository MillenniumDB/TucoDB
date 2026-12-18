//! Finding S2 (see `docs/dev/review_findings.md`): fixed; kept as a regression test.
//!
//! Kept in its own test binary because the bug aborts the process: the split panics while
//! holding a page write lock, the lock is poisoned, and `BufferManager::drop` then panics inside
//! a destructor while flushing.
//!
//! `delete_record` never recomputes a leaf's `redundant_bitset`. When a leaf with a stale (loose)
//! bitset later splits and every record fits in one page under the tight bitset, both split
//! sizes stay 0 and `all_records[total]` is indexed out of bounds (`leaf.rs` split path).

use tempfile::NamedTempFile;

use tucodb::storage::bplus_tree::{BPlusTree, Record};
use tucodb::storage::buffer_manager::BufferManager;

#[test]
fn s2_leaf_split_after_delete_does_not_panic() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(256).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();
    let tree = BPlusTree::<8>::create(bm.clone(), gid).unwrap();

    let mut wide = [0u8; 8];
    wide[0] = 1;
    assert!(tree.insert(&Record::new([0u8; 8])).unwrap());
    assert!(tree.insert(&Record::new(wide)).unwrap());
    assert!(tree.delete(&Record::new(wide)).unwrap());

    for i in 1..=3000u16 {
        let mut r = [0u8; 8];
        r[6..8].copy_from_slice(&i.to_be_bytes());
        assert!(tree.insert(&Record::new(r)).unwrap());
    }
    tree.check().unwrap();

    let all: Vec<_> = tree
        .get_range(&Record::zero(), &Record::max_value())
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(all.len(), 3001);
}
