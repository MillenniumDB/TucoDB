use tempfile::NamedTempFile;

use tucodb::storage::bplus_tree::BPlusTree;
use tucodb::storage::bplus_tree::Record;
use tucodb::storage::buffer_manager::BufferManager;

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

#[test]
fn test_bpt_iter_gallop_seek_sibling_hop_and_reposition() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(128).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<16>::create(bm.clone(), gid).unwrap();

    let make_rec = |prefix: u64, suffix: u64| -> Record<16> {
        let mut buf = [0u8; 16];
        buf[0..8].copy_from_slice(&prefix.to_be_bytes());
        buf[8..16].copy_from_slice(&suffix.to_be_bytes());
        Record::new(buf)
    };

    // Populate 6,000 records across dozens of leaves: prefixes 0..600, 10 even suffixes each
    for p in 0u64..600 {
        for s in 0u64..10 {
            tree.insert(&make_rec(p, s * 2)).unwrap();
        }
    }
    tree.check().unwrap();

    // 1. Same-leaf galloping seek + sibling-leaf hops + multi-leaf root-descent skips
    let mut it = tree
        .get_range(&Record::zero(), &Record::max_value())
        .unwrap();
    for &(p, s_target, exp_p, exp_s) in &[
        (0, 0, 0, 0),
        (0, 1, 0, 2),   // gap inside same leaf (+1)
        (0, 6, 0, 6),   // exact hit (+2)
        (0, 19, 1, 0),  // advance to next prefix
        (1, 0, 1, 0),   // idempotent seek at current pos
        (25, 3, 25, 4), // cross-leaf sibling hop
        (26, 14, 26, 14),
        (350, 7, 350, 8), // multi-leaf skip (root descent)
        (350, 18, 350, 18),
        (599, 17, 599, 18), // last record in tree
    ] {
        it.seek(&make_rec(p, s_target)).unwrap();
        assert_eq!(it.peek().unwrap(), Some(make_rec(exp_p, exp_s)));
    }
    // Seeking past the last record exhausts cleanly without error
    it.seek(&make_rec(600, 0)).unwrap();
    assert_eq!(it.peek().unwrap(), None);

    // 2. Subrange cursor cloning & seek_and_peek across prefixes
    let mut sub = tree
        .get_range(&make_rec(10, 0), &make_rec(10, u64::MAX))
        .unwrap();
    let vals: Vec<u64> = std::iter::from_fn(|| {
        sub.next()
            .map(|r| u64::from_be_bytes(r.unwrap()[8..16].try_into().unwrap()))
    })
    .collect();
    assert_eq!(vals, vec![0, 2, 4, 6, 8, 10, 12, 14, 16, 18]);

    let mut sp = tree.get_range(&make_rec(2, 0), &make_rec(2, 10)).unwrap();
    assert_eq!(
        sp.seek_and_peek(&make_rec(2, 5)).unwrap(),
        Some(make_rec(2, 6))
    );
    assert_eq!(
        sp.seek_and_peek(&make_rec(2, 10)).unwrap(),
        Some(make_rec(2, 10))
    );
    assert_eq!(sp.seek_and_peek(&make_rec(2, 12)).unwrap(), None);
}

#[test]
fn test_bpt_rev_iter_matches_reversed_forward_scan() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(128).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();

    let tree = BPlusTree::<8>::create(bm, gid).unwrap();
    for i in 0u64..4_000 {
        tree.insert(&Record::new((i * 3).to_be_bytes())).unwrap();
    }
    tree.check().unwrap();

    // 1. Full reverse scan must equal exact reversed forward scan
    let fwd: Vec<Record<8>> = tree
        .get_range(&Record::zero(), &Record::max_value())
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let rev: Vec<Record<8>> = tree
        .get_range_rev(&Record::zero(), &Record::max_value())
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    let mut expected = fwd.clone();
    expected.reverse();
    assert_eq!(rev, expected);

    // 2. Bounded reverse scan with between-key min/max (not exact hits)
    let lo = Record::new(301u64.to_be_bytes()); // first hit >= 301 is 303
    let hi = Record::new(2999u64.to_be_bytes()); // last hit <= 2999 is 2997
    let mut expected_sub: Vec<Record<8>> = tree
        .get_range(&lo, &hi)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    expected_sub.reverse();
    let rev_sub: Vec<Record<8>> = tree
        .get_range_rev(&lo, &hi)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(rev_sub, expected_sub);

    // 3. Exact single-element match and empty range (min > max)
    let exact = Record::new(900u64.to_be_bytes());
    let single: Vec<Record<8>> = tree
        .get_range_rev(&exact, &exact)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(single, vec![exact]);

    let empty: Vec<Record<8>> = tree
        .get_range_rev(&hi, &lo)
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(empty.is_empty());
}

/// Randomized inserts/deletes checked against a `BTreeSet` model. Rare "wide" records (a high
/// byte set) widen a leaf's compression bitset; deleting them leaves that bitset loose, which
/// used to make the next split index out of bounds (finding S2).
mod randomized_insert_delete {
    use std::collections::BTreeSet;

    use super::*;

    struct XorShift(u64);
    impl XorShift {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn run<const N: usize>(seed: u64, ops: usize) {
        let temp_file = NamedTempFile::new().unwrap();
        let bm = BufferManager::with_page_count(512).unwrap();
        let gid = bm.register_graph(temp_file.path()).unwrap();
        let tree = BPlusTree::<N>::create(bm.clone(), gid).unwrap();
        let mut model = BTreeSet::<[u8; N]>::new();
        let mut rng = XorShift(seed);

        for op in 0..ops {
            if rng.below(100) < 30 && !model.is_empty() {
                // Delete: prefer wide records so leaves keep loose bitsets.
                let wide = model.iter().find(|r| r[0] != 0).copied();
                let victim = match wide {
                    Some(w) if rng.below(2) == 0 => w,
                    _ => *model
                        .iter()
                        .nth(rng.below(model.len() as u64) as usize)
                        .unwrap(),
                };
                assert!(
                    tree.delete(&Record::new(victim)).unwrap(),
                    "seed {seed} op {op}"
                );
                model.remove(&victim);
            } else {
                let mut r = [0u8; N];
                let v = rng.below(1 << 20);
                r[N - 3..].copy_from_slice(&v.to_be_bytes()[5..8]);
                if rng.below(100) < 3 {
                    r[0] = 1 + rng.below(255) as u8;
                    r[rng.below(N as u64) as usize] = rng.next() as u8;
                }
                assert_eq!(
                    tree.insert(&Record::new(r)).unwrap(),
                    model.insert(r),
                    "seed {seed} op {op}"
                );
            }

            if op % 2000 == 1999 || op == ops - 1 {
                tree.check().unwrap();
                let got: Vec<[u8; N]> = tree
                    .get_range(&Record::zero(), &Record::max_value())
                    .unwrap()
                    .map(|r| *r.unwrap().as_bytes())
                    .collect();
                let want: Vec<[u8; N]> = model.iter().copied().collect();
                assert_eq!(got, want, "seed {seed} op {op}");
                for r in model.iter().step_by(97) {
                    let rec = Record::new(*r);
                    assert_eq!(tree.first_in_range(&rec, &rec).unwrap(), Some(rec));
                }
            }
        }
    }

    #[test]
    fn matches_model_n8() {
        for seed in 1..=6u64 {
            run::<8>(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), 12_000);
        }
    }

    #[test]
    fn matches_model_n19() {
        for seed in 1..=4u64 {
            run::<19>(seed.wrapping_mul(0xD1B5_4A32_D192_ED03), 12_000);
        }
    }
}
