//! Regression tests for bugs found in the December 2026 code review (see `docs/review_findings.md`).
//!
//! Every test in this file is EXPECTED TO FAIL until the corresponding bug is fixed.
//! Each test name carries the finding ID from the report (e.g. `s3_...` = finding S3).
//!
//! The leaf-split abort (finding S2) lives in `tests/known_bugs_leaf_split_test.rs` because it
//! aborts the whole test process.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use tempfile::TempDir;

use rust_db::catalog::tensor::{DistanceMetric, QueryTensor, TensorDType};
use rust_db::storage::PAGE_SIZE;
use rust_db::storage::bplus_tree::BPlusTreeDir;
use rust_db::storage::tensor_store::TensorFileStore;
use rust_db::{Database, DatabaseConfig, ImportConfig, Params, Value};

fn import(qm: &str) -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        dir.path(),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();
    (dir, db)
}

fn filler_graph() -> String {
    let mut qm = String::new();
    for i in 1..=21 {
        qm.push_str(&format!("F{i} :Filler\n"));
    }
    for i in 1..=20 {
        qm.push_str(&format!("F{i} -> F{} :Link\n", i + 1));
    }
    qm
}

fn hash_of(v: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

// ---------------------------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------------------------

/// S1: `BPlusTreeDir::MAX_RECORDS = (PAGE_SIZE-4)/(N+4)` forgets the extra child slot.
/// For N = 8 the last key ends at byte 4100 of a 4096-byte page.
#[test]
fn s1_dir_page_layout_fits_in_page_for_n8() {
    let end = BPlusTreeDir::<8>::KEYS_OFFSET + BPlusTreeDir::<8>::MAX_RECORDS * 8;
    assert!(
        end <= PAGE_SIZE,
        "BPlusTreeDir<8> keys end at byte {end}, past PAGE_SIZE {PAGE_SIZE}"
    );
}

/// Same invariant for every key width used by the engine.
#[test]
fn s1_dir_page_layout_fits_in_page_for_all_used_widths() {
    fn end<const N: usize>() -> usize {
        BPlusTreeDir::<N>::KEYS_OFFSET + BPlusTreeDir::<N>::MAX_RECORDS * N
    }
    for (n, e) in [
        (8, end::<8>()),
        (9, end::<9>()),
        (10, end::<10>()),
        (14, end::<14>()),
        (15, end::<15>()),
        (16, end::<16>()),
        (19, end::<19>()),
        (22, end::<22>()),
    ] {
        assert!(e <= PAGE_SIZE, "BPlusTreeDir<{n}> keys end at byte {e}");
    }
}

/// S3: `query_stream` drops its read permit when it returns, so a writer can mutate the trees
/// (split/recompress leaves) while the lazy `RowStream` is still iterating over pinned pages.
/// With the reader/writer gate holding, the writer must block until the stream is dropped.
#[test]
fn s3_row_stream_is_isolated_from_concurrent_writer() {
    let mut qm = String::new();
    for i in 0..2000 {
        qm.push_str(&format!("N{i} :Item\n"));
    }
    qm.push_str(&filler_graph());
    let (_dir, db) = import(&qm);
    let db = Arc::new(db);

    let mut stream = db
        .query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
        .unwrap();
    let mut seen = 0usize;
    for _ in 0..100 {
        stream.next_row().unwrap().unwrap();
        seen += 1;
    }

    let (tx, rx) = mpsc::channel();
    let writer_db = Arc::clone(&db);
    let writer = std::thread::spawn(move || {
        let mut stmt = String::new();
        for i in 0..2000 {
            stmt.push_str(&format!("INSERT (W{i} :Item) "));
        }
        let res = writer_db.execute(&stmt).map(|_| ());
        let _ = tx.send(());
        res
    });
    // With correct isolation the writer blocks until the stream is dropped; give it time to run
    // if it is (incorrectly) allowed to proceed.
    let writer_ran_during_stream = rx.recv_timeout(Duration::from_millis(1500)).is_ok();

    while let Some(_row) = stream.next_row().unwrap() {
        seen += 1;
    }
    drop(stream);
    writer.join().unwrap().unwrap();

    assert!(
        !writer_ran_during_stream,
        "a write transaction committed while a RowStream was still open: the stream holds no read permit"
    );
    assert_eq!(
        seen, 2000,
        "stream opened before the write observed {seen} rows instead of 2000"
    );
}

// ---------------------------------------------------------------------------------------------
// Tensor store
// ---------------------------------------------------------------------------------------------

fn tensor(x: &[f32]) -> Value {
    Value::TensorF32(Arc::from(x.to_vec()))
}

/// T1: `put_tensor` reuses a committed free slot inside a transaction without saving the old
/// meta record for undo; `rollback_to` restores `free_head` but the slot stays ALIVE.
#[test]
fn t1_tensor_rollback_restores_reused_free_slot() {
    let dir = TempDir::new().unwrap();
    let s = TensorFileStore::open_or_create(
        dir.path(),
        1,
        false,
        TensorDType::F32,
        2,
        0,
        u32::MAX,
        false,
    )
    .unwrap();

    // tx1: entities 10, 11, 12 -> slots 0, 1, 2
    s.begin_tx();
    for e in [10u64, 11, 12] {
        s.put_tensor(e, &tensor(&[1.0, 0.0]), None).unwrap();
    }
    s.prepare_commit().unwrap();
    s.finish_commit();

    // tx2: free slot 1
    s.begin_tx();
    s.free_slot(1).unwrap();
    let (slot_count, free_head) = s.prepare_commit().unwrap();
    s.finish_commit();

    // tx3: entity 99 reuses slot 1, then roll back
    s.begin_tx();
    s.put_tensor(99, &tensor(&[0.6, 0.8]), None).unwrap();
    s.rollback_to(slot_count, free_head).unwrap();

    let q = QueryTensor::from_value(&tensor(&[0.6, 0.8])).unwrap();
    let hits = s
        .parallel_top_k_scan(DistanceMetric::Cosine, &q, 10, true, |_| true)
        .unwrap();
    let hit_ids: Vec<u64> = hits.iter().map(|h| h.1).collect();
    assert!(
        !hit_ids.contains(&99),
        "rolled-back entity 99 is still returned by the scan: {hit_ids:?}"
    );

    // tx4: inserts after the rollback must succeed and must not clobber live slots 0 and 2.
    s.begin_tx();
    let (a, _) = s.put_tensor(200, &tensor(&[0.0, 1.0]), None).unwrap();
    let (b, _) = s.put_tensor(201, &tensor(&[0.0, -1.0]), None).unwrap();
    assert!(
        a != 0 && a != 2 && b != 0 && b != 2,
        "new tensors overwrote live slots: {a}, {b}"
    );
}

// ---------------------------------------------------------------------------------------------
// Catalog / values
// ---------------------------------------------------------------------------------------------

/// C3: `Double(0.0) == Double(-0.0)` but their hashes differ, breaking HashSet/HashMap users
/// (DISTINCT, GROUP BY, HashJoin).
#[test]
fn c3_value_hash_consistent_with_eq_for_signed_zero() {
    let a = Value::Double(0.0);
    let b = Value::Double(-0.0);
    assert_eq!(a, b);
    assert_eq!(hash_of(&a), hash_of(&b), "equal values must hash equally");
}

/// C6: inline strings lose trailing NUL bytes on decode.
#[test]
fn c6_inline_string_with_trailing_nul_round_trips() {
    let original = Value::string("a\0");
    let rec = original
        .to_record(|_| unreachable!("short string is inline"))
        .unwrap();
    let decoded = Value::from_record(&rec, |_| unreachable!()).unwrap();
    assert_eq!(decoded, original);
}

// ---------------------------------------------------------------------------------------------
// Query executor (updates)
// ---------------------------------------------------------------------------------------------

/// E1: DETACH DELETE removes incident edges but does not record them in
/// `deleted_edges_in_stmt`, so a later `SET ?e.w` writes properties onto deleted edges.
#[test]
fn e1_set_on_edges_removed_by_detach_delete_is_skipped() {
    let qm = format!(
        "UP1 :UpdDel\nUQ1\nUQ2\nUQ3\nUP1 -> UQ1 :UpdE\nUP1 -> UQ2 :UpdE\nUP1 -> UQ3 :UpdE\n{}",
        filler_graph()
    );
    let (_dir, db) = import(&qm);
    let before = db.stats().unwrap().edge_key_count;
    let summary = db
        .execute("MATCH (?a :UpdDel)-[?e :UpdE]->(?b) DETACH DELETE ?a SET ?e.w = 7")
        .unwrap();
    assert_eq!(summary.edges_deleted, 3);
    assert_eq!(
        summary.properties_set, 0,
        "properties were set on deleted edges"
    );
    assert_eq!(
        db.stats().unwrap().edge_key_count,
        before,
        "edge property index gained entries for deleted edges"
    );
}

/// E2: INSERT with a variable bound to a node deleted in the same statement writes labels and
/// properties onto the deleted node (a "ghost" with no node name).
#[test]
fn e2_insert_does_not_resurrect_node_deleted_in_same_statement() {
    let qm = format!("GH1 :Ghost\n{}", filler_graph());
    let (_dir, db) = import(&qm);
    let ghost_id = match db.query("MATCH (?a :Ghost) RETURN ?a").unwrap().rows()[0]
        .get(0)
        .unwrap()
    {
        Value::Node(n) => n.id,
        other => panic!("unexpected {other:?}"),
    };

    let res = db.execute("MATCH (?a :Ghost) DETACH DELETE ?a INSERT (?a :Zombie {w: 1})");
    if res.is_err() {
        return; // Rejecting the statement is an acceptable fix.
    }
    let rows = db.query("MATCH (?a :Zombie) RETURN ?a").unwrap();
    for row in rows.rows() {
        if let Some(Value::Node(n)) = row.get(0) {
            assert_ne!(n.id, ghost_id, "INSERT wrote onto deleted node {ghost_id}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Bulk import
// ---------------------------------------------------------------------------------------------

fn try_import(qm: &str) -> std::thread::Result<rust_db::Result<(TempDir, Database)>> {
    let qm = qm.to_string();
    catch_unwind(AssertUnwindSafe(move || {
        let dir = TempDir::new().unwrap();
        Database::import_from_str(
            &qm,
            dir.path(),
            ImportConfig::default(),
            DatabaseConfig::default().with_buffer_pool_mb(8),
        )
        .map(|(db, _)| (dir, db))
    }))
}

/// I2: label/property header counters are incremented before dedup.
#[test]
fn i2_import_header_counts_ignore_duplicate_tuples() {
    let qm = format!("A :P :P\nA :P\n{}", filler_graph());
    let (_dir, db) = import(&qm);
    let stats = db.stats().unwrap();
    // 21 filler labels + 1 (A, P)
    assert_eq!(stats.node_label_count, 22, "duplicate label tuples counted");
}

/// I3: a label or key name longer than ~4 KB panics in `write_dict_entry`.
#[test]
fn i3_import_long_label_name_does_not_panic() {
    let qm = format!("A :\"{}\"\n{}", "x".repeat(5000), filler_graph());
    let res = try_import(&qm);
    assert!(res.is_ok(), "import panicked on a 5000-byte label name");
}

/// I4: one invalid UTF-8 byte aborts the whole import (no line skip, no line number).
#[test]
fn i4_import_invalid_utf8_line_is_skipped_not_fatal() {
    let dir = TempDir::new().unwrap();
    let qm_path = dir.path().join("in.qm");
    let mut bytes = b"A :P name:\"caf\xe9\"\nB :P\n".to_vec();
    bytes.extend_from_slice(filler_graph().as_bytes());
    std::fs::write(&qm_path, bytes).unwrap();
    let out = dir.path().join("g");
    let res = Database::import_from_file(
        &qm_path,
        &out,
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    );
    let (db, _) = res.expect("import aborted on a single invalid UTF-8 line");
    let rows = db.query("MATCH (?n :P) RETURN ?n").unwrap();
    assert!(!rows.is_empty(), "valid line B was not imported");
}

/// I5: a malformed tensor literal aborts the whole import instead of a per-line warning.
#[test]
fn i5_import_malformed_tensor_is_line_error_not_fatal() {
    let qm = format!(
        "A :P v:tensorFloat(\"[1,2]\")\nB :P v:tensorFloat(\"[1,x]\")\nC :P\n{}",
        filler_graph()
    );
    let (_dir, db) = try_import(&qm)
        .expect("import panicked")
        .expect("import aborted on one malformed tensor");
    let rows = db.query("MATCH (?n :P) RETURN ?n").unwrap();
    assert!(rows.len() >= 2, "valid lines A and C were not imported");
}

/// I6: re-importing into a folder does not remove a stale `graph.db-journal`, which is then
/// replayed over the fresh import on first open.
#[test]
fn i6_reimport_ignores_stale_journal() {
    let dir = TempDir::new().unwrap();
    let cfg = || DatabaseConfig::default().with_buffer_pool_mb(8);
    let old_qm = format!("OLD1 :Old\n{}", filler_graph());
    let (db, _) =
        Database::import_from_str(&old_qm, dir.path(), ImportConfig::default(), cfg()).unwrap();

    // Leave a hot journal behind, as a crash in the middle of a write transaction would.
    let journal = dir.path().join("graph.db-journal");
    let saved = dir.path().join("saved-journal");
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (OLD2 :Old)").unwrap();
        let len =
            std::fs::copy(&journal, &saved).expect("journal file should exist during a write tx");
        assert!(len > 32, "journal has no page records yet ({len} bytes)");
        tx.rollback().unwrap();
    }
    drop(db);
    std::fs::rename(&saved, &journal).unwrap();

    // Structurally different graph, so restored "old" pages differ from the new ones.
    let mut new_qm = String::new();
    for i in 0..300 {
        new_qm.push_str(&format!("NEW{i} :Fresh{} score:{i}\n", i % 7));
    }
    new_qm.push_str(&filler_graph());
    let snapshot = |path: &std::path::Path| -> Vec<String> {
        let db = Database::open_with_config(path, cfg()).unwrap();
        let mut out = Vec::new();
        for q in [
            "MATCH (?n) RETURN ?n, LABELS(?n), ?n.score",
            "MATCH (?a)-[?e]->(?b) RETURN ?a, ?e, ?b",
        ] {
            match db.query(q) {
                Ok(r) => out.extend(r.rows().iter().map(|row| format!("{:?}", row.values()))),
                Err(e) => out.push(format!("ERR {e}")),
            }
        }
        out.sort();
        out
    };

    let clean = TempDir::new().unwrap();
    rust_db::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&new_qm, clean.path())
        .unwrap();
    rust_db::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&new_qm, dir.path())
        .unwrap();

    assert_eq!(
        snapshot(dir.path()),
        snapshot(clean.path()),
        "fresh import was altered by replaying the stale journal on first open"
    );
}

/// I9: a UTF-8 BOM at the start of the file makes the first line fail to parse.
#[test]
fn i9_import_skips_utf8_bom() {
    let qm = format!("\u{feff}A :P\nB :P\n{}", filler_graph());
    let (_dir, db) = import(&qm);
    let rows = db.query("MATCH (?n :P) RETURN ?n").unwrap();
    assert_eq!(rows.len(), 2, "first line after the BOM was dropped");
}
