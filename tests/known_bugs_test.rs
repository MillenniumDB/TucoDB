//! Regression tests for bugs found in the December 2026 code review (see `docs/dev/review_findings.md`).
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

use tucodb::catalog::tensor::{DistanceMetric, QueryTensor, Tensor, TensorDType};
use tucodb::storage::PAGE_SIZE;
use tucodb::storage::bplus_tree::BPlusTreeDir;

use tucodb::{Database, DatabaseConfig, ImportConfig, Params, Value};

fn import(qm: &str) -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        dir.path().join("db.tuco"),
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

/// S3 follow-up: verify same-thread write rejection (no deadlock), concurrent reads while a
/// stream is open, permit release on exhaustion/cancellation/early drop, and write-tx isolation.
#[test]
fn s3_row_stream_permit_lifecycle_and_same_thread_guard() {
    let qm = format!("A :Item\nB :Item\nC :Item\n{}", filler_graph());
    let (_dir, db) = import(&qm);
    let db = Arc::new(db);

    // 1. Open stream: same-thread writes error cleanly (no deadlock), same-thread reads succeed.
    let mut stream = db
        .query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
        .unwrap();
    assert!(stream.next_row().unwrap().is_some());

    let err = db.execute("INSERT (X1 :Item)").unwrap_err();
    assert!(
        err.to_string().contains("query stream is still open"),
        "expected same-thread stream error, got: {err}"
    );
    assert!(db.begin_write().is_err());
    assert!(db.flush().is_err());

    // Concurrent reads on the same thread still succeed while the stream is open.
    assert_eq!(db.query("MATCH (?n :Item) RETURN ?n").unwrap().len(), 3);
    assert!(db.explain("MATCH (?n :Item) RETURN ?n", false).is_ok());

    // 2. Exhausting the stream releases the read permit even while `stream` remains in scope.
    while stream.next_row().unwrap().is_some() {}
    db.execute("INSERT (X1 :Item)").unwrap();
    drop(stream);

    // 3. Cancelling a stream releases the permit on the Interrupted error, even before drop.
    let mut cancelled = db
        .query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
        .unwrap();
    cancelled.cancel();
    assert!(matches!(
        cancelled.next_row(),
        Err(tucodb::DatabaseError::Interrupted)
    ));
    db.execute("INSERT (X2 :Item)").unwrap();
    drop(cancelled);

    // 4. Early drop unblocks a writer waiting on another thread.
    let mut partial = db
        .query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
        .unwrap();
    assert!(partial.next_row().unwrap().is_some());
    let (tx, rx) = mpsc::channel();
    let writer_db = Arc::clone(&db);
    let writer = std::thread::spawn(move || {
        let res = writer_db.execute("INSERT (X3 :Item)").map(|_| ());
        let _ = tx.send(());
        res
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(150)).is_err(),
        "writer committed before partially consumed stream was dropped"
    );
    drop(partial);
    rx.recv_timeout(Duration::from_secs(5))
        .expect("writer stayed blocked after stream drop");
    writer.join().unwrap().unwrap();

    // 5. An active WriteTransaction blocks a cross-thread query_stream until commit.
    let mut wtx = db.begin_write().unwrap();
    wtx.execute("INSERT (X4 :Item)").unwrap();
    assert!(
        db.query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
            .is_err(),
        "same-thread query_stream during WriteTransaction should error"
    );
    let (rtx, rrx) = mpsc::channel();
    let reader_db = Arc::clone(&db);
    let reader = std::thread::spawn(move || {
        let s = reader_db
            .query_stream("MATCH (?n :Item) RETURN ?n", &Params::new())
            .unwrap();
        let count = s.collect_all().unwrap().len();
        let _ = rtx.send(count);
    });
    assert!(
        rrx.recv_timeout(Duration::from_millis(150)).is_err(),
        "reader opened stream while write transaction was active"
    );
    wtx.commit().unwrap();
    let count = rrx
        .recv_timeout(Duration::from_secs(5))
        .expect("reader stayed blocked after commit");
    reader.join().unwrap();
    assert_eq!(count, 7);
}

// ---------------------------------------------------------------------------------------------
// Tensor store
// ---------------------------------------------------------------------------------------------

fn tensor(x: &[f32]) -> Tensor {
    Tensor::F32(Arc::from(x.to_vec()))
}

/// T1: a transaction that reuses a committed free slot and rolls back leaves the slot free
/// and its new tensor invisible; later inserts do not clobber live slots.
#[test]
fn t1_tensor_rollback_restores_reused_free_slot() {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("t1.db")).unwrap();
    db.execute("INSERT (A :T {v: tensor([1.0, 0.0])}), (B :T {v: tensor([1.0, 0.0])}), (C :T {v: tensor([1.0, 0.0])})")
        .unwrap();
    db.execute("MATCH (?n :T) WHERE ?n == B DETACH DELETE ?n")
        .unwrap();

    let mut tx = db.begin_write().unwrap();
    tx.execute("INSERT (D :T {v: tensor([0.6, 0.8])})").unwrap();
    tx.rollback().unwrap();
    assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());

    let c = db.catalog();
    let key = c.get_key_id("v");
    let store = c
        .get_tensor_store(
            key,
            tucodb::catalog::TensorType::new(TensorDType::F32, 2),
            false,
        )
        .unwrap()
        .unwrap();
    let q = QueryTensor::new(tensor(&[0.6, 0.8]));
    let hits = store
        .parallel_top_k_scan(DistanceMetric::Cosine, &q, 10, true, |_| true)
        .unwrap();
    assert_eq!(hits.len(), 2, "only A and C are alive: {hits:?}");

    db.execute("INSERT (E :T {v: tensor([0.0, 1.0])}), (F :T {v: tensor([0.0, -1.0])})")
        .unwrap();
    assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
    let rows = db.query("MATCH (?n :T) RETURN ?n.v ORDER BY ?n").unwrap();
    assert_eq!(rows.rows().len(), 4);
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

/// C4: grouping equality (`PartialEq`/`Hash`) treats all NaNs as one value; MQL `==` stays
/// IEEE; sorting puts NaN after every number and before booleans.
#[test]
fn c4_nan_grouping_equality_and_sort_order() {
    use std::cmp::Ordering;
    let nan = Value::Double(f64::NAN);
    let other_nan = Value::Double(-f64::NAN);
    assert_eq!(nan, other_nan, "Eq must be reflexive for NaN");
    assert_eq!(hash_of(&nan), hash_of(&other_nan));
    assert_ne!(nan, Value::Double(0.0));
    assert_ne!(
        Value::Int(1),
        Value::Double(1.0),
        "grouping equality stays type-strict"
    );
    // MQL `==` is IEEE, also inside lists.
    assert!(!nan.query_eq(&nan));
    assert!(!Value::List(vec![nan.clone()]).query_eq(&Value::List(vec![nan.clone()])));
    assert!(
        Value::List(vec![Value::Double(-0.0)]).query_eq(&Value::List(vec![Value::Double(0.0)]))
    );
    assert!(!Value::List(vec![Value::Int(1)]).query_eq(&Value::List(vec![Value::Double(1.0)])));
    assert_eq!(nan.partial_cmp(&Value::Int(1)), None);
    // Sorting: numbers < NaN == NaN < Bool.
    assert_eq!(
        nan.sort_cmp(&Value::Double(f64::INFINITY)),
        Ordering::Greater
    );
    assert_eq!(Value::Int(i64::MAX).sort_cmp(&nan), Ordering::Less);
    assert_eq!(nan.sort_cmp(&other_nan), Ordering::Equal);
    assert_eq!(nan.sort_cmp(&Value::Bool(false)), Ordering::Less);
    assert_eq!(
        Value::List(vec![Value::Int(1), nan.clone()])
            .sort_cmp(&Value::List(vec![Value::Int(1), Value::Int(5)])),
        Ordering::Greater
    );
}

/// T2: text-index document counts stay exact when values are replaced or removed. A key can
/// hold repeated values in databases imported before the I1 fix; SET and REMOVE delete them
/// all, so the indexes must drop them all. And removing a value the index never held (here
/// added behind its back) must not decrement anything.
#[test]
fn t2_text_index_doc_counts_stay_exact() {
    let (_dir, db) = import(&format!(
        "{}D1 :Doc body:\"apple pie\"\nD2 :Doc body:\"apple tart\"\nD3 :Doc body:\"apple jam\"\n",
        filler_graph()
    ));
    let node = |name: &str| {
        let res = db
            .query(&format!("MATCH (?n :Doc) WHERE ?n == {name} RETURN ?n"))
            .unwrap();
        match res.rows()[0].values()[0] {
            Value::Node(id) => id,
            ref v => panic!("expected a node, got {v:?}"),
        }
    };
    let body = db.catalog().get_key_id("body");
    // A repeated value, as a database imported before the I1 fix can hold; both are indexed.
    db.catalog()
        .insert_node_property(node("D1"), body, &Value::string("apple crumble"))
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body" }"#)
        .unwrap();
    db.execute(r#"CREATE TEXT INDEX "t" WITH { property: "body" }"#)
        .unwrap();
    let bm25 = db.catalog().get_bm25_index("b").unwrap().1;
    let text = db.catalog().get_text_index("t").unwrap().1;
    let df = |term: &str| {
        (
            bm25.doc_frequency(term).unwrap(),
            text.doc_frequency(term).unwrap(),
        )
    };
    assert_eq!(df("crumble"), (1, 1));
    // D1's two values give one identical "apple" posting: df counts entities D1, D2, D3.
    assert_eq!(df("apple"), (3, 3));

    // SET replaces both stored values of D1.
    db.execute(r#"MATCH (?n :Doc) WHERE ?n == D1 SET ?n.body = "banana""#)
        .unwrap();
    assert_eq!(df("crumble"), (0, 0), "the second old value stayed indexed");
    assert_eq!(df("pie"), (0, 0));
    assert_eq!(df("apple"), (2, 2), "D2 and D3 still contain apple");

    // A value the indexes never saw (inserted without an index event), then REMOVE: only the
    // indexed value's postings are removed, so df counts only D3 afterwards.
    db.catalog()
        .insert_node_property(node("D2"), body, &Value::string("apple fritter"))
        .unwrap();
    db.execute("MATCH (?n :Doc) WHERE ?n == D2 REMOVE ?n.body")
        .unwrap();
    assert_eq!(
        df("apple"),
        (1, 1),
        "removing an unindexed value decremented df"
    );
    assert_eq!(df("tart"), (0, 0));
}

/// Q3 + C4: hash-join keys follow `==`: null keys (missing properties) match each other, NaN
/// keys match nothing, and numbers match across types.
#[test]
fn q3_hash_join_keys_follow_query_equality() {
    let (_dir, db) = import(&format!(
        "{}A1 :JA v:1\nA2 :JA\nA3 :JA\nB1 :JB v:1.0\nB2 :JB\nB3 :JB\n",
        filler_graph()
    ));
    let p = Params::new().set("nan", f64::NAN);
    db.execute_with_params("MATCH (?n) WHERE ?n == A3 OR ?n == B3 SET ?n.v = $nan", &p)
        .unwrap();
    let q = "MATCH (?a :JA), (?b :JB) WHERE ?a.v == ?b.v RETURN ?a.v, ?b.v";
    let plan = db.explain(q, false).unwrap().to_string();
    assert!(plan.contains("HashJoin"), "expected a hash join:\n{plan}");
    let mut rows: Vec<String> = db
        .query(q)
        .unwrap()
        .rows()
        .iter()
        .map(|r| format!("{:?}", r.values()))
        .collect();
    rows.sort();
    // A1-B1 (1 == 1.0) and A2-B2 (null == null); not A3-B3 (NaN).
    assert_eq!(rows, ["[Int(1), Double(1.0)]", "[Null, Null]"]);
}

/// Q5: variable first referenced in an expression (`Unassigned`) or `LET` (`Variant`), then bound
/// by a later `MATCH` (as Node, Edge, or Label), must upgrade its slot cleanly and never leak
/// values across outer nested-loop iterations.
#[test]
fn q5_var_used_before_match_variants() {
    let qm = format!(
        "DL1 :Dist k:10\nDL2 :Dist k:20\nDL3 :Dist k:30\nDL4 :Dist k:40\n\
         DL1 -> DL2 :Hop\nDL2 -> DL3 :Hop\n{}",
        filler_graph()
    );
    let (_dir, db) = import(&qm);

    // 1. WHERE ?b IS NULL before MATCH (?b :Dist) -> full 4x4 = 16 rows (not just 4).
    let res = db
        .query("MATCH (?a :Dist) WHERE ?b IS NULL MATCH (?b :Dist) RETURN ?a, ?b")
        .unwrap();
    assert_eq!(res.len(), 16);

    // 2. Another node ?c allocated between WHERE ?b and MATCH (?b) shifts binding_id_pos.
    let res = db
        .query(
            "MATCH (?a :Dist) WHERE ?b IS NULL MATCH (?c :Dist) MATCH (?b :Dist) RETURN ?a, ?b, ?c",
        )
        .unwrap();
    assert_eq!(res.len(), 64);

    // 3. RETURN * must not duplicate ?b due to stale pre-upgrade Var copies.
    let res = db
        .query("MATCH (?a :Dist) WHERE ?b IS NULL MATCH (?b :Dist) RETURN *")
        .unwrap();
    assert_eq!(res.columns(), &["?a", "?b"]);
    assert_eq!(res.len(), 16);

    // 4. OPTIONAL binding ?b after WHERE ?b IS NULL must not leak ?b into left's next row.
    let res = db
        .query("MATCH (?a :Dist) WHERE ?b IS NULL MATCH (?a) OPTIONAL { (?b :Dist) } RETURN ?a, ?b")
        .unwrap();
    assert_eq!(res.len(), 16);

    // 5. Property read on ?b before MATCH (?b) must re-read ?b.k after ?b is bound.
    let res = db
        .query("MATCH (?a :Dist) WHERE ?b.k IS NULL MATCH (?b :Dist) RETURN ?a, ?b.k")
        .unwrap();
    assert_eq!(res.len(), 16);
    assert!(
        res.rows()
            .iter()
            .all(|r| !matches!(r.get(1), Some(Value::Null) | None)),
        "expected ?b.k to be fetched from bound ?b after MATCH"
    );

    // 6. LET ?b = ?a (creates ?b as Variant size 0) followed by MATCH (?b :Dist).
    let res = db
        .query("MATCH (?a :Dist) LET ?b = ?a MATCH (?b :Dist) RETURN ?a, ?b")
        .unwrap();
    assert_eq!(res.len(), 4);

    // 7. Edge and label variables used in WHERE before being bound by MATCH.
    let res = db
        .query("MATCH (?a :Dist) WHERE ?e IS NULL MATCH (?a)-[?e :Hop]->(?b) RETURN ?a, ?e, ?b")
        .unwrap();
    assert_eq!(res.len(), 2);

    let res = db
        .query("MATCH (?a :Dist) WHERE ?l IS NULL MATCH (?a)-[:?l]->(?b) RETURN ?a, ?l, ?b")
        .unwrap();
    assert_eq!(res.len(), 2);
}

/// C2: `SET` changing temporal form or timezone at the same UTC instant (on nodes, edges, and
/// nested lists) must count as a change and persist the new form.
#[test]
fn c2_datetime_set_same_instant_other_form_or_tz() {
    let qm = format!("N1 :DT\nN2 :DT\nN1 -> N2 :Rel\n{}", filler_graph());
    let (_dir, db) = import(&qm);

    let s1 = db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.t = DATE("2000-01-01")"#)
        .unwrap();
    assert_eq!(s1.properties_set, 1);
    let s2 = db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.t = DATETIME("2000-01-01T00:00:00Z")"#)
        .unwrap();
    assert_eq!(
        s2.properties_set, 1,
        "date -> datetime at same instant must update"
    );
    let s3 = db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.t = DATETIME("2000-01-01T01:00:00+01:00")"#)
        .unwrap();
    assert_eq!(
        s3.properties_set, 1,
        "timezone-only change at same instant must update"
    );
    let s4 = db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.t = DATETIME("2000-01-01T01:00:00+01:00")"#)
        .unwrap();
    assert_eq!(
        s4.properties_set, 0,
        "identical stored datetime must still be a no-op"
    );

    let val = db
        .query("MATCH (?n) WHERE ?n == N1 RETURN ?n.t")
        .unwrap()
        .rows()[0]
        .get(0)
        .unwrap()
        .to_string();
    assert_eq!(val, r#"datetime("2000-01-01T01:00:00+01:00")"#);

    // Same for edge properties
    db.execute(r#"MATCH (N1)-[?e :Rel]->(N2) SET ?e.t = DATE("2025-05-01")"#)
        .unwrap();
    let se = db
        .execute(r#"MATCH (N1)-[?e :Rel]->(N2) SET ?e.t = DATETIME("2025-05-01T00:00:00Z")"#)
        .unwrap();
    assert_eq!(se.properties_set, 1);
}

/// Q6: `RETURN` aliases must not clobber pattern variables or duplicate alias columns, while
/// `ORDER BY` / `HAVING` alias substitution keeps working.
#[test]
fn q6_return_alias_swap_and_duplicate_aliases() {
    let qm = format!(
        "AX1 :A v:10\nAY1 :B v:20\nAX1 -> AY1 :AliasE\n{}",
        filler_graph()
    );
    let (_dir, db) = import(&qm);

    let res = db
        .query("MATCH (?x)-[:AliasE]->(?y) RETURN ?y AS ?x, ?x AS ?y")
        .unwrap();
    assert_eq!(res.columns(), &["?x", "?y"]);
    assert_eq!(res.len(), 1);
    let name_of = |v: &Value| match v {
        Value::Node(nid) => db.node_name(*nid).unwrap().unwrap().to_string(),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(name_of(res.rows()[0].get(0).unwrap()), "AY1");
    assert_eq!(name_of(res.rows()[0].get(1).unwrap()), "AX1");

    // Duplicate alias name in RETURN must keep distinct columns.
    let dup = db
        .query("MATCH (?x)-[:AliasE]->(?y) RETURN ?x.v AS ?c, ?y.v AS ?c")
        .unwrap();
    assert_eq!(dup.rows()[0].values(), &[Value::Int(10), Value::Int(20)]);
}

/// Q7: `-<digit>` after a value expression is binary subtraction, while unary `-` still handles
/// negative literals (including `i64::MIN`), inline properties, and `DECIMAL(-...)`.
#[test]
fn q7_subtraction_without_spaces_and_negative_literals() {
    let qm = format!("D1 :D v:2\nD2 :D v:-5\n{}", filler_graph());
    let (_dir, db) = import(&qm);

    let res = db
        .query("MATCH (?x :D) WHERE ?x.v-1 == 1 RETURN ?x.v-1 AS ?a, 10-3 AS ?b, 1--1 AS ?c")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(
        res.rows()[0].values(),
        &[Value::Int(1), Value::Int(7), Value::Int(2)]
    );

    // Inline negative property, range pushdown on negative bound, i64::MIN, and DECIMAL(-...).
    assert_eq!(
        db.query("MATCH (?x :D {v: -5}) RETURN ?x").unwrap().len(),
        1
    );
    assert_eq!(
        db.query("MATCH (?x :D) WHERE ?x.v >= -5 RETURN ?x")
            .unwrap()
            .len(),
        2
    );
    let neg_min = db
        .query("RETURN -9223372036854775808 AS ?m, DECIMAL(-1.5) AS ?d")
        .unwrap();
    assert_eq!(neg_min.rows()[0].get(0), Some(&Value::Int(i64::MIN)));
    assert!(matches!(neg_min.rows()[0].get(1), Some(Value::Decimal(_))));
    assert_eq!(neg_min.rows()[0].get(1).unwrap().to_string(), "-1.5");
}

/// E3: `TensorTopKScan` matches the exact prefix of no-LIMIT `ORDER BY` for ASC (NULLs first),
/// DESC (NULLs last), missing embeddings, zero-norm vectors, dim/dtype mismatches, and OFFSET.
#[test]
fn e3_tensor_top_k_preserves_null_distances() {
    let qm = format!(
        "TQ :Art e:tensor([1.0, 0.0])\n\
         TA :Art e:tensor([0.9, 0.1])\n\
         TB :Art e:tensor([0.0, 1.0])\n\
         TZ :Art e:tensor([0.0, 0.0])\n\
         TC :Art title:\"no emb\"\n{}",
        filler_graph()
    );
    let (_dir, db) = import(&qm);

    // Helper comparing LIMIT/OFFSET query against no-LIMIT prefix on distance values.
    let dists = |q: &str| -> Vec<Option<i64>> {
        db.query(q)
            .unwrap()
            .rows()
            .iter()
            .map(|r| match r.get(1).unwrap() {
                Value::Null => None,
                Value::Double(d) => Some((*d * 1000.0).round() as i64),
                other => panic!("unexpected {other:?}"),
            })
            .collect()
    };

    let full_asc = dists(
        "LET ?f = TQ MATCH (?s :Art) LET ?d = COSINE_DISTANCE(?f.e, ?s.e) ORDER BY ?d RETURN ?s, ?d",
    );
    // TQ(0), TA, TB, then the 2 nulls (TZ, TC) last
    assert_eq!(full_asc.len(), 5);
    assert_eq!(full_asc[3], None);
    assert_eq!(full_asc[4], None);
    for lim in 1..=5 {
        let got = dists(&format!(
            "LET ?f = TQ MATCH (?s :Art) LET ?d = COSINE_DISTANCE(?f.e, ?s.e) ORDER BY ?d RETURN ?s, ?d LIMIT {lim}"
        ));
        assert_eq!(got, &full_asc[..lim], "ASC LIMIT {lim}");
    }
    let off = dists(
        "LET ?f = TQ MATCH (?s :Art) LET ?d = COSINE_DISTANCE(?f.e, ?s.e) ORDER BY ?d RETURN ?s, ?d LIMIT 2 OFFSET 1",
    );
    assert_eq!(off, &full_asc[1..3], "ASC OFFSET 1 LIMIT 2");

    let full_desc = dists(
        "LET ?f = TQ MATCH (?s :Art) LET ?d = COSINE_DISTANCE(?f.e, ?s.e) ORDER BY ?d DESC RETURN ?s, ?d",
    );
    assert_eq!(full_desc[3], None);
    assert_eq!(full_desc[4], None);
    for lim in 1..=5 {
        let got = dists(&format!(
            "LET ?f = TQ MATCH (?s :Art) LET ?d = COSINE_DISTANCE(?f.e, ?s.e) ORDER BY ?d DESC RETURN ?s, ?d LIMIT {lim}"
        ));
        assert_eq!(got, &full_desc[..lim], "DESC LIMIT {lim}");
    }

    // Zero-norm query tensor and dim-mismatch query tensor still return NULL rows up to LIMIT.
    let zero_q = dists(
        r#"MATCH (?s :Art) LET ?d = COSINE_DISTANCE(tensor([0.0, 0.0]), ?s.e) ORDER BY ?d RETURN ?s, ?d LIMIT 3"#,
    );
    assert_eq!(zero_q, vec![None, None, None]);

    let mismatch_q = dists(
        r#"MATCH (?s :Art) LET ?d = COSINE_DISTANCE(tensor([1.0, 0.0, 0.0]), ?s.e) ORDER BY ?d RETURN ?s, ?d LIMIT 2"#,
    );
    assert_eq!(mismatch_q, vec![None, None]);
}

/// E5: selective `Filter`, `DistinctHash`, `Slice`, `IndexNestedLoopJoin`, `IndexScan`,
/// `NodeScan`, and `BGPIter` must check cancellation inside `next()` instead of running to
/// completion before noticing an interruption.
#[test]
fn e5_operators_cancel_mid_scan() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use tucodb::error::DatabaseError;
    use tucodb::query::{
        BGPIter, BindingIdIter, BindingIter, DistinctHash, EmptyBindingIter, ExecutionContext,
        Filter, IndexNestedLoopJoin, IndexScan, NodeScan, OutputVar, Slice, Var, VarManager,
        VarType, val,
    };

    #[derive(Debug)]
    struct CancelAfterIter {
        var: Var,
        total: usize,
        cancel_at: usize,
        seen: Arc<AtomicUsize>,
    }

    impl BindingIter for CancelAfterIter {
        fn begin(&mut self, _ctx: &mut ExecutionContext) -> tucodb::Result<()> {
            Ok(())
        }
        fn next(&mut self, ctx: &mut ExecutionContext) -> tucodb::Result<bool> {
            let n = self.seen.fetch_add(1, Ordering::Relaxed) + 1;
            if n > self.total {
                return Ok(false);
            }
            ctx.binding.set(&self.var, Value::Int(1));
            if n == self.cancel_at {
                ctx.request_interruption();
            }
            Ok(true)
        }
        fn assign_nulls(&mut self, ctx: &mut ExecutionContext) {
            ctx.binding.set(&self.var, Value::Null);
        }
        fn explain(&self) -> tucodb::query::explain::PlanNode {
            tucodb::query::explain::PlanNode::new("CancelAfterIter")
        }
    }

    let qm = format!(
        "N0 :Item\nN1 :Item\nN2 :Item\nN3 :Item\nN4 :Item\n{}",
        filler_graph()
    );
    let (_dir, db) = import(&qm);

    // 1. Filter with an always-false predicate stops immediately at cancel_at instead of scanning 10k rows.
    {
        let mut vm = VarManager::new();
        let v = vm.create_var("x", VarType::Variant);
        let seen = Arc::new(AtomicUsize::new(0));
        let mut op = Filter::new(
            Box::new(CancelAfterIter {
                var: v,
                total: 10_000,
                cancel_at: 5,
                seen: Arc::clone(&seen),
            }),
            vec![val(false)],
        );
        let mut ctx = vm.create_context(db.catalog().clone());
        op.begin(&mut ctx).unwrap();
        assert!(matches!(op.next(&mut ctx), Err(DatabaseError::Interrupted)));
        assert_eq!(seen.load(Ordering::Relaxed), 5);
    }

    // 2. DistinctHash seeing duplicate rows stops at cancel_at instead of scanning 10k rows.
    {
        let mut vm = VarManager::new();
        let v = vm.create_var("x", VarType::Variant);
        let seen = Arc::new(AtomicUsize::new(0));
        let mut op = DistinctHash::new(
            Box::new(CancelAfterIter {
                var: v.clone(),
                total: 10_000,
                cancel_at: 5,
                seen: Arc::clone(&seen),
            }),
            vec![v],
        );
        let mut ctx = vm.create_context(db.catalog().clone());
        op.begin(&mut ctx).unwrap();
        assert!(op.next(&mut ctx).unwrap());
        assert!(matches!(op.next(&mut ctx), Err(DatabaseError::Interrupted)));
        assert_eq!(seen.load(Ordering::Relaxed), 5);
    }

    // 3. Slice skipping a large OFFSET stops at cancel_at instead of skipping 5,000 rows.
    {
        let mut vm = VarManager::new();
        let v = vm.create_var("x", VarType::Variant);
        let seen = Arc::new(AtomicUsize::new(0));
        let mut op = Slice::new(
            Box::new(CancelAfterIter {
                var: v,
                total: 10_000,
                cancel_at: 5,
                seen: Arc::clone(&seen),
            }),
            5_000,
            10,
        );
        let mut ctx = vm.create_context(db.catalog().clone());
        op.begin(&mut ctx).unwrap();
        assert!(matches!(op.next(&mut ctx), Err(DatabaseError::Interrupted)));
        assert_eq!(seen.load(Ordering::Relaxed), 5);
    }

    // 4. IndexNestedLoopJoin with an empty RHS stops at cancel_at instead of scanning all LHS rows.
    {
        let mut vm = VarManager::new();
        let v = vm.create_var("x", VarType::Variant);
        let seen = Arc::new(AtomicUsize::new(0));
        let mut op = IndexNestedLoopJoin::new(
            Box::new(CancelAfterIter {
                var: v,
                total: 10_000,
                cancel_at: 5,
                seen: Arc::clone(&seen),
            }),
            Box::new(EmptyBindingIter::new()),
        );
        let mut ctx = vm.create_context(db.catalog().clone());
        op.begin(&mut ctx).unwrap();
        assert!(matches!(op.next(&mut ctx), Err(DatabaseError::Interrupted)));
        assert_eq!(seen.load(Ordering::Relaxed), 5);
    }

    // 5. IndexScan, NodeScan, and BGPIter honor cancellation in `next()`.
    {
        let mut vm = VarManager::new();
        let n = vm.create_var("n", VarType::Node);
        let mut ctx = vm.create_context(db.catalog().clone());
        let mut scan = IndexScan::<10>::new(
            db.catalog().label_node.clone(),
            vec![Box::new(OutputVar::<10, 6>::new(n.binding_id_pos, 4))],
        );
        scan.begin(&mut ctx).unwrap();
        assert!(scan.next(&mut ctx).unwrap());
        ctx.request_interruption();
        assert!(matches!(
            scan.next(&mut ctx),
            Err(DatabaseError::Interrupted)
        ));

        let mut node_ctx = vm.create_context(db.catalog().clone());
        let mut node_scan = NodeScan::new(db.catalog().node_name.clone(), n.clone(), false);
        node_scan.begin(&mut node_ctx).unwrap();
        assert!(node_scan.next(&mut node_ctx).unwrap());
        node_ctx.request_interruption();
        assert!(matches!(
            node_scan.next(&mut node_ctx),
            Err(DatabaseError::Interrupted)
        ));

        let mut bgp_ctx = vm.create_context(db.catalog().clone());
        let mut bgp = BGPIter::new(
            Box::new(NodeScan::new(
                db.catalog().node_name.clone(),
                n.clone(),
                false,
            )),
            vec![n],
        );
        bgp.begin(&mut bgp_ctx).unwrap();
        assert!(bgp.next(&mut bgp_ctx).unwrap());
        bgp_ctx.request_interruption();
        assert!(matches!(
            bgp.next(&mut bgp_ctx),
            Err(DatabaseError::Interrupted)
        ));
    }

    // 6. End-to-end: pre-cancelled selective query via Database::query_with_cancel fails cleanly.
    let cancel = Arc::new(AtomicBool::new(true));
    let res = db.query_with_cancel(
        "MATCH (?n :Item) WHERE ?n.missing == 1 RETURN DISTINCT ?n OFFSET 10",
        &Params::new(),
        cancel,
    );
    assert!(matches!(res, Err(DatabaseError::Interrupted)));
}

/// T7: BM25 retrieval (both unbounded MaxScore and selective-seek paths, and `CALL BM25_SEARCH`)
/// must honor cancellation tokens mid-scan.
#[test]
fn t7_bm25_search_cancels_mid_scan() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use tucodb::error::DatabaseError;
    use tucodb::storage::sparse_search::{
        EntityFilter, PostingCursor, PostingPayload, maxscore_top_k_with_cancel,
    };

    struct CancelCursor {
        cur: u64,
        total: u64,
        cancel_at: usize,
        steps: Arc<AtomicUsize>,
        cancel: Arc<AtomicBool>,
    }

    impl PostingCursor for CancelCursor {
        fn term_id(&self) -> u32 {
            0
        }
        fn doc_id(&self) -> Option<u64> {
            (self.cur < self.total).then_some(self.cur)
        }
        fn payload(&self) -> PostingPayload {
            PostingPayload::Bm25 { tf: 1, doc_len: 10 }
        }
        fn score_current(&self) -> f64 {
            1.0
        }
        fn upper_bound(&self) -> f64 {
            2.0
        }
        fn next(&mut self) -> tucodb::Result<()> {
            self.cur += 1;
            let n = self.steps.fetch_add(1, Ordering::Relaxed) + 1;
            if n == self.cancel_at {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(())
        }
        fn seek(&mut self, target: u64) -> tucodb::Result<()> {
            if self.cur < target {
                self.cur = target;
            }
            let n = self.steps.fetch_add(1, Ordering::Relaxed) + 1;
            if n == self.cancel_at {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    // 1. Unbounded MaxScore (top_k = usize::MAX, i.e. BM25 without LIMIT) cancels mid-scan.
    {
        let steps = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let cursor = CancelCursor {
            cur: 0,
            total: 10_000,
            cancel_at: 5,
            steps: Arc::clone(&steps),
            cancel: Arc::clone(&cancel),
        };
        let res =
            maxscore_top_k_with_cancel(vec![cursor], usize::MAX, &EntityFilter::All, Some(&cancel));
        assert!(matches!(res, Err(DatabaseError::Interrupted)));
        assert_eq!(steps.load(Ordering::Relaxed), 5);
    }

    // 2. Selective-seek fast path also cancels mid-scan.
    {
        let steps = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let cursor = CancelCursor {
            cur: 0,
            total: 10_000,
            cancel_at: 5,
            steps: Arc::clone(&steps),
            cancel: Arc::clone(&cancel),
        };
        let filter = EntityFilter::from_sorted_ids((0..500).collect());
        let res = maxscore_top_k_with_cancel(vec![cursor], 10, &filter, Some(&cancel));
        assert!(matches!(res, Err(DatabaseError::Interrupted)));
        assert_eq!(steps.load(Ordering::Relaxed), 5);
    }

    // 3. End-to-end `CALL BM25_SEARCH` without LIMIT respects cancellation token.
    let mut qm = String::new();
    for i in 0..50 {
        qm.push_str(&format!(
            "D{i} :Doc body:\"rust graph database bm25 doc{i}\"\n"
        ));
    }
    qm.push_str(&filler_graph());
    let (_dir, db) = import(&qm);
    db.execute(r#"CREATE BM25 INDEX "doc_bm25" WITH { property: "body" }"#)
        .unwrap();

    let cancel = Arc::new(AtomicBool::new(true));
    let res = db.query_with_cancel(
        r#"CALL BM25_SEARCH("doc_bm25", "rust graph") YIELD ?object, ?score RETURN ?object, ?score"#,
        &Params::new(),
        cancel,
    );
    assert!(matches!(res, Err(DatabaseError::Interrupted)));
}

/// C4 end to end: NaN from parameters groups once in DISTINCT / GROUP BY, sorts after numbers
/// in both directions, and never satisfies `==`.
#[test]
fn c4_nan_in_queries() {
    let (_dir, db) = import(&format!(
        "{}V1 :V x:1\nV2 :V x:2\nV3 :V x:3\nV4 :V x:4\n",
        filler_graph()
    ));
    let p = Params::new().set("nan", f64::NAN);
    let rows = |q: &str| -> Vec<String> {
        db.query_with_params(q, &p)
            .unwrap()
            .rows()
            .iter()
            .map(|r| format!("{:?}", r.values()))
            .collect()
    };
    // y is NaN for odd x and x itself for even x (NaN round-trips through storage).
    db.execute_with_params("MATCH (?v :V) WHERE ?v.x % 2 == 1 SET ?v.y = $nan", &p)
        .unwrap();
    db.execute("MATCH (?v :V) WHERE ?v.x % 2 == 0 SET ?v.y = ?v.x")
        .unwrap();
    let base = "MATCH (?v :V) LET ?y = ?v.y";
    let mut distinct = rows(&format!("{base} RETURN DISTINCT ?y"));
    distinct.sort();
    assert_eq!(distinct, ["[Double(NaN)]", "[Int(2)]", "[Int(4)]"]);
    let mut grouped = rows(&format!("{base} GROUP BY ?y RETURN ?y, COUNT(*) AS ?c"));
    grouped.sort();
    assert_eq!(
        grouped,
        [
            "[Double(NaN), Int(2)]",
            "[Int(2), Int(1)]",
            "[Int(4), Int(1)]"
        ]
    );
    assert_eq!(
        rows(&format!("{base} RETURN ?y ORDER BY ?y")),
        ["[Int(2)]", "[Int(4)]", "[Double(NaN)]", "[Double(NaN)]"]
    );
    assert_eq!(
        rows(&format!("{base} RETURN ?y ORDER BY ?y DESC")),
        ["[Double(NaN)]", "[Double(NaN)]", "[Int(4)]", "[Int(2)]"]
    );
    // Top-k (ORDER BY + LIMIT) uses the same order.
    assert_eq!(
        rows(&format!("{base} RETURN ?y ORDER BY ?y DESC LIMIT 1")),
        ["[Double(NaN)]"]
    );
    assert_eq!(
        rows(&format!("{base} RETURN ?y ORDER BY ?y LIMIT 1")),
        ["[Int(2)]"]
    );
    // `==` stays IEEE.
    assert!(
        rows(&format!(
            "{base} WHERE ?y == ?y AND ?v.x % 2 == 1 RETURN ?v"
        ))
        .is_empty()
    );
    assert!(rows(&format!("{base} WHERE ?y == $nan RETURN ?v")).is_empty());
}

/// C6: inline strings lose trailing NUL bytes on decode.
#[test]
fn c6_inline_string_with_trailing_nul_round_trips() {
    // A short string ending in NUL is stored externally, so it round-trips exactly.
    let original = Value::string("a\0");
    let mut stored = Vec::new();
    let rec = original
        .to_record(|bytes| {
            stored = bytes.to_vec();
            Ok(7)
        })
        .unwrap();
    assert_eq!(stored, b"a\0");
    let decoded = Value::from_record(&rec, |off| {
        assert_eq!(off, 7);
        Ok(stored.clone())
    })
    .unwrap();
    assert_eq!(decoded, original);
}

/// C6: trailing NULs survive storage, equality lookups, range pushdown and a reopen.
#[test]
fn c6_trailing_nul_strings_are_distinct_values() {
    let (_dir, db) = import(&format!("{}S0 :S s:\"a\"\n", filler_graph()));
    for (name, v) in [
        ("S1", "a\0"),
        ("S2", "\0"),
        ("S3", "a\0\0"),
        ("S4", "abcdefgh\0"),
    ] {
        db.execute_with_params(
            &format!("INSERT ({name} :S {{s: $v}})"),
            &Params::new().set("v", v),
        )
        .unwrap();
    }
    let check = |db: &Database| {
        let names = |q: &str, params: &Params| -> Vec<String> {
            let mut v: Vec<String> = db
                .query_with_params(q, params)
                .unwrap()
                .rows()
                .iter()
                .map(|r| format!("{:?}", r.values()[0]))
                .collect();
            v.sort();
            v
        };
        let p = Params::new();
        let all = names("MATCH (?x :S) RETURN ?x.s", &p);
        assert_eq!(
            all,
            [
                "String(\"\\0\")",
                "String(\"a\")",
                "String(\"a\\0\")",
                "String(\"a\\0\\0\")",
                "String(\"abcdefgh\\0\")"
            ],
            "values must round-trip exactly"
        );
        let q = |cond: &str| format!("MATCH (?x :S) WHERE {cond} RETURN ?x.s");
        let n = |cond: &str, params: &Params| names(&q(cond), params).len();
        // Equality, via literal and parameter, is exact.
        assert_eq!(names(&q("?x.s == \"a\0\""), &p), ["String(\"a\\0\")"]);
        assert_eq!(
            names(&q("?x.s == $v"), &Params::new().set("v", "a")),
            ["String(\"a\")"]
        );
        assert_eq!(n("?x.s == \"abcdefgh\0\"", &p), 1);
        assert_eq!(n("?x.s == \"abcdefgh\"", &p), 0);
        // Range bounds ending in NUL: "\0" < "a" < "a\0" < "a\0\0" < "abcdefgh\0".
        assert_eq!(n("?x.s IS NOT NULL AND ?x.s < \"a\0\"", &p), 2);
        assert_eq!(n("?x.s IS NOT NULL AND ?x.s <= \"a\0\"", &p), 3);
        assert_eq!(n("?x.s IS NOT NULL AND ?x.s <= \"\0\"", &p), 1);
        assert_eq!(n("?x.s IS NOT NULL AND ?x.s < \"\0\"", &p), 0);
        assert_eq!(n("?x.s > \"a\"", &p), 3);
        assert_eq!(n("?x.s >= \"a\0\0\" AND ?x.s < \"b\"", &p), 2);
    };
    check(&db);
    let db_path = db.path().to_path_buf();
    drop(db);
    let db = Database::open(&db_path).unwrap();
    check(&db);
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

fn try_import(qm: &str) -> std::thread::Result<tucodb::Result<(TempDir, Database)>> {
    let qm = qm.to_string();
    catch_unwind(AssertUnwindSafe(move || {
        let dir = TempDir::new().unwrap();
        Database::import_from_str(
            &qm,
            dir.path().join("try_import.db"),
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

/// I3: a label or key name longer than ~4 KB panicked in `write_dict_entry`. Names are now
/// limited to 255 bytes: longer ones are a line error on import and an error at runtime.
#[test]
fn i3_import_long_label_name_does_not_panic() {
    let qm = format!("A :\"{}\"\n{}", "x".repeat(5000), filler_graph());
    let res = try_import(&qm);
    assert!(res.is_ok(), "import panicked on a 5000-byte label name");
    assert!(
        res.unwrap().is_ok(),
        "an over-long label is a line error, not a failed import"
    );
}

#[test]
fn i3_label_and_key_names_are_limited_to_255_bytes() {
    let ok = "k".repeat(255);
    let long = "x".repeat(256);
    // Multibyte: 128 x 'é' is 256 bytes (128 chars); 127 x 'é' + 'y' is 255 bytes.
    let long_utf8 = "é".repeat(128);
    let ok_utf8 = format!("{}y", "é".repeat(127));
    let qm = format!(
        "N1 :\"{ok}\" {ok}:1\n\
         N2 :\"{ok_utf8}\"\n\
         N3 :Good :\"{long}\" after:1\n\
         N4 :Good :\"{long_utf8}\" after:1\n\
         N5 :Good {long}:\"v\"\n\
         N1 -> N2 :\"{long}\"\n\
         N1 -> N2 :Edge {long}:1\n\
         {}",
        filler_graph()
    );
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("i3.db");
    let (db, summary) = Database::import_from_str(
        &qm,
        &db_path,
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();
    assert_eq!(summary.parsing_errors, 5, "{:?}", summary.error_messages);
    for (msg, line) in summary.error_messages.iter().zip([3, 4, 5, 6, 7]) {
        assert!(msg.starts_with(&format!("Line {line}: ")), "{msg}");
        assert!(msg.contains("limited to 255 bytes"), "{msg}");
    }
    let count = |q: &str| db.query(q).unwrap().rows().len();
    // 255-byte names work.
    assert_eq!(
        count(&format!("MATCH (?n :{ok}) WHERE ?n.{ok} == 1 RETURN ?n")),
        1
    );
    assert_eq!(count(&format!("MATCH (?n :{ok_utf8}) RETURN ?n")), 1);
    // What came before the bad name on its line is kept (N3, N4, N5 with :Good); the rest is not.
    assert_eq!(count("MATCH (?n :Good) RETURN ?n"), 3);
    assert_eq!(count("MATCH (?n) WHERE ?n.after == 1 RETURN ?n"), 0);
    // The edge with the long label is not created; the one with a long key keeps its label.
    assert_eq!(count("MATCH (?a)-[?e]->(?b) WHERE ?a == N1 RETURN ?e"), 1);

    // Runtime: new over-long names are rejected and the database stays usable.
    for stmt in [
        format!("INSERT (X1 :{long})"),
        format!("INSERT (X2 {{{long_utf8}: 1}})"),
        format!("MATCH (?n :Good) SET ?n.{long} = 1"),
        format!("MATCH (?n :Good) SET ?n :{long_utf8}"),
    ] {
        let err = db
            .execute(&stmt)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("limited to 255 bytes"), "{stmt}: {err}");
    }
    db.execute(&format!("INSERT (X3 :{ok} {{{ok}: 2}})"))
        .unwrap();
    assert_eq!(count(&format!("MATCH (?n :{ok}) RETURN ?n")), 2);
    // The rejected INSERT created nothing.
    let err = db
        .query("MATCH (?n) WHERE ?n == X1 RETURN ?n")
        .err()
        .unwrap();
    assert!(err.to_string().contains("'X1' not found"), "{err}");
    drop(db);
    let db = Database::open(&db_path).unwrap();
    assert_eq!(
        db.query(&format!("MATCH (?n :{ok}) RETURN ?n"))
            .unwrap()
            .rows()
            .len(),
        2
    );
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

/// I4: each line with invalid UTF-8 is a warning with its line number, and only that line
/// is skipped, whatever the chunking of the input.
#[test]
fn i4_invalid_utf8_lines_are_warned_and_skipped() {
    let mut input: Vec<u8> = Vec::new();
    input.extend_from_slice(b"\xffBAD0 :P\n"); // line 1: invalid first byte of the file
    input.extend_from_slice(b"A :P name:\"ok\"\n"); // 2
    input.extend_from_slice(b"B :P name:\"caf\xe9\" x:1\n"); // 3: invalid in a string
    input.extend_from_slice("C :P name:\"café\"\n".as_bytes()); // 4: valid multibyte
    input.extend_from_slice(b"D :P\xc3\n"); // 5: truncated sequence before the newline
    input.extend_from_slice(b"\n"); // 6: empty
    input.extend_from_slice(b"E :P\n"); // 7
    input.extend_from_slice(b"A -> C :R w:\"\xed\xa0\x80\"\n"); // 8: UTF-16 surrogate
    input.extend_from_slice(b"A -> E :R\n"); // 9
    input.extend_from_slice(filler_graph().as_bytes()); // 10..50
    input.extend_from_slice(b"Z :P \xe2\x82"); // 51: truncated at EOF, no newline
    let expected_lines = [1, 3, 5, 8, 51];

    let mut snapshots = Vec::new();
    for chunk in [1usize, 7, 16, 64, 1 << 20] {
        let dir = TempDir::new().unwrap();
        let db_file = dir.path().join("i4.db");
        let summary = tucodb::BulkImporter::new(ImportConfig::default())
            .unwrap()
            .import_from_reader_with_chunk_size(&mut std::io::Cursor::new(&input), &db_file, chunk)
            .unwrap_or_else(|e| panic!("chunk {chunk}: import failed: {e}"));
        let lines: Vec<String> = summary.error_messages.clone();
        assert_eq!(
            lines.len(),
            expected_lines.len(),
            "chunk {chunk}: {lines:?}"
        );
        for (msg, line) in lines.iter().zip(expected_lines) {
            assert!(
                msg.starts_with(&format!("Line {line}: Invalid UTF-8")),
                "chunk {chunk}: {msg}"
            );
        }
        let db = Database::open(&db_file).unwrap();
        let mut rows: Vec<String> = Vec::new();
        for q in [
            "MATCH (?n :P) RETURN ?n, ?n.name",
            "MATCH (?a)-[?e :R]->(?b) RETURN ?a, ?b",
        ] {
            rows.extend(
                db.query(q)
                    .unwrap()
                    .rows()
                    .iter()
                    .map(|r| format!("{:?}", r.values())),
            );
        }
        rows.sort();
        snapshots.push((chunk, rows, summary.node_count, summary.edge_count));
    }
    let (_, rows, nodes, edges) = &snapshots[0];
    // A, C, E (and the 21 filler nodes); only the A -> E edge of the two :R edges.
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows.iter().any(|r| r.contains("café")), "{rows:?}");
    assert_eq!((*nodes, *edges), (24, 21));
    for (chunk, other, n, e) in &snapshots[1..] {
        assert_eq!((other, n, e), (rows, nodes, edges), "chunk {chunk} differs");
    }
}

/// I5: a malformed tensor literal aborts the whole import instead of a per-line warning.
#[test]
fn i5_import_malformed_tensor_is_line_error_not_fatal() {
    let qm = format!(
        "A :P v:tensor([1,2])\nB :P v:tensor([1,x])\nC :P\n{}",
        filler_graph()
    );
    let (_dir, db) = try_import(&qm)
        .expect("import panicked")
        .expect("import aborted on one malformed tensor");
    let rows = db.query("MATCH (?n :P) RETURN ?n").unwrap();
    assert!(rows.len() >= 2, "valid lines A and C were not imported");
}

/// I6: re-importing into an existing database does not remove a stale rollback journal, which
/// would otherwise be replayed over the fresh import on first open.
#[test]
fn i6_reimport_into_existing_database_is_rejected() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("i6.db");
    let cfg = || DatabaseConfig::default().with_buffer_pool_mb(8);
    let old_qm = format!("OLD1 :Old\n{}", filler_graph());
    let (db, _) =
        Database::import_from_str(&old_qm, &db_path, ImportConfig::default(), cfg()).unwrap();

    // Leave a hot journal behind, as a crash in the middle of a write transaction would.
    let journal = dir.path().join("i6.db-journal");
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
    let db_len = std::fs::metadata(&db_path).unwrap().len();

    let mut new_qm = String::new();
    for i in 0..300 {
        new_qm.push_str(&format!("NEW{i} :Fresh{} score:{i}\n", i % 7));
    }
    new_qm.push_str(&filler_graph());
    let err = tucodb::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&new_qm, &db_path)
        .unwrap_err();
    assert!(
        matches!(err, tucodb::DatabaseError::ImportTargetExists(..)),
        "unexpected error: {err}"
    );

    // Nothing was touched: the old database (and its journal) are as they were.
    assert!(journal.exists());
    assert_eq!(std::fs::metadata(&db_path).unwrap().len(), db_len);
    let db = Database::open_with_config(&db_path, cfg()).unwrap();
    let rows = db.query("MATCH (?n :Old) RETURN ?n").unwrap();
    let names: Vec<String> = rows
        .rows()
        .iter()
        .map(|r| format!("{:?}", r.values()))
        .collect();
    assert_eq!(
        names.len(),
        1,
        "journal rollback should leave only OLD1: {names:?}"
    );
    assert!(
        db.query("MATCH (?n :Fresh0) RETURN ?n")
            .unwrap()
            .rows()
            .is_empty()
    );
}

#[test]
fn i6_import_rejects_leftover_journal() {
    let qm = filler_graph();
    {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("mygraph");
        let leftover = "mygraph-journal";
        std::fs::write(dir.path().join(leftover), b"stale").unwrap();
        let err = tucodb::BulkImporter::new(ImportConfig::default())
            .unwrap()
            .import_from_str(&qm, &db_path)
            .unwrap_err();
        assert!(
            matches!(err, tucodb::DatabaseError::ImportTargetExists(..)),
            "{leftover}: unexpected error: {err}"
        );
        // The rejected import created nothing.
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec![leftover.to_string()]);
        // Creating an empty database there is refused for the same reason.
        let Err(err) = Database::create(&db_path) else {
            panic!("{leftover}: create should fail");
        };
        assert!(
            err.to_string().contains("already contains one"),
            "{leftover}: {err}"
        );
    }
    // Unrelated files in the same directory do not block importing a new database file.
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"hello").unwrap();
    tucodb::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&qm, dir.path().join("fresh.db"))
        .unwrap();
}

#[test]
fn i6_failed_import_leaves_target_reusable() {
    // The input stream fails with an I/O error after the tensor line was imported, so the
    // tensor spill files already exist when the import fails.
    struct FailingReader;
    impl std::io::Read for FailingReader {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("input stream broke"))
        }
    }
    let bad_import = |target: &std::path::Path| -> tucodb::DatabaseError {
        let input = format!("T1 :Vec v:tensor([1.0, 2.0, 3.0])\n{}", filler_graph());
        let mut reader = std::io::BufReader::new(std::io::Read::chain(
            std::io::Cursor::new(input.into_bytes()),
            FailingReader,
        ));
        let res = tucodb::BulkImporter::new(ImportConfig::default())
            .unwrap()
            .import_from_reader_with_chunk_size(&mut reader, target, 16);
        let Err(err) = res else {
            panic!("import should fail")
        };
        err
    };
    let good = format!("{}T1 :Vec v:tensor([1.0, 2.0, 3.0])\n", filler_graph());
    let entries = |p: &std::path::Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    };

    // 1. Into a new nested path: the file and newly created parent folder are removed again.
    let parent = TempDir::new().unwrap();
    let target = parent.path().join("sub").join("g.db");
    let err = bad_import(&target);
    assert!(err.to_string().contains("input stream broke"), "{err}");
    assert!(!target.exists());
    assert!(!parent.path().join("sub").exists());

    // 2. Into a new file inside an existing folder: no leftovers, and a retry succeeds.
    let dir = TempDir::new().unwrap();
    let target2 = dir.path().join("retry_graph");
    bad_import(&target2);
    assert!(
        entries(dir.path()).is_empty(),
        "left behind: {:?}",
        entries(dir.path())
    );
    tucodb::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&good, &target2)
        .unwrap();
    let db = Database::open(&target2).unwrap();
    assert_eq!(
        db.query("MATCH (?t :Vec) RETURN ?t").unwrap().rows().len(),
        1
    );
    drop(db);

    // 3. Into an existing empty file: the file stays, emptied.
    let dir = TempDir::new().unwrap();
    let db_file = dir.path().join("preexisting.db");
    std::fs::write(&db_file, b"").unwrap();
    bad_import(&db_file);
    assert_eq!(entries(dir.path()), vec!["preexisting.db".to_string()]);
    assert_eq!(std::fs::metadata(&db_file).unwrap().len(), 0);
}

#[test]
fn i6_import_refuses_locked_target() {
    let dir = TempDir::new().unwrap();
    let db_file = dir.path().join("locked.db");
    let holder = std::fs::File::create(&db_file).unwrap();
    holder.try_lock().unwrap();
    let err = tucodb::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str(&filler_graph(), &db_file)
        .unwrap_err();
    assert!(
        matches!(err, tucodb::DatabaseError::DatabaseLocked(_)),
        "{err}"
    );
    drop(holder);
    assert_eq!(std::fs::metadata(&db_file).unwrap().len(), 0);
}

/// I9: a UTF-8 BOM at the start of the file makes the first line fail to parse.
#[test]
fn i9_import_skips_utf8_bom() {
    let qm = format!("\u{feff}A :P\nB :P\n{}", filler_graph());
    let (_dir, db) = import(&qm);
    let rows = db.query("MATCH (?n :P) RETURN ?n").unwrap();
    assert_eq!(rows.len(), 2, "first line after the BOM was dropped");
}

/// I9: a BOM is skipped at the start of streamed input too (any chunking); elsewhere it is a
/// stray character, reported readably and without internal page details.
#[test]
fn i9_bom_only_skipped_at_start_and_warnings_are_clean() {
    let input = format!(
        "\u{feff}A :P\nB :P\n\u{feff}C :P\n%bad :P\n{}",
        filler_graph()
    );
    for chunk in [1usize, 3, 4, 64, 1 << 20] {
        let dir = TempDir::new().unwrap();
        let db_file = dir.path().join("i9.db");
        let summary = tucodb::BulkImporter::new(ImportConfig::default())
            .unwrap()
            .import_from_reader_with_chunk_size(
                &mut std::io::Cursor::new(input.as_bytes()),
                &db_file,
                chunk,
            )
            .unwrap();
        assert_eq!(
            summary.error_messages,
            vec![
                "Line 3: Unexpected character '\\u{feff}' where a node name was expected"
                    .to_string(),
                "Line 4: Unexpected character '%' where a node name was expected".to_string(),
            ],
            "chunk {chunk}"
        );
        let db = Database::open(&db_file).unwrap();
        assert_eq!(
            db.query("MATCH (?n :P) RETURN ?n").unwrap().rows().len(),
            2,
            "chunk {chunk}"
        );
    }
    // A file that is only a BOM imports as empty.
    let dir = TempDir::new().unwrap();
    let summary = tucodb::BulkImporter::new(ImportConfig::default())
        .unwrap()
        .import_from_str("\u{feff}", dir.path().join("bom_empty.db"))
        .unwrap();
    assert_eq!((summary.node_count, summary.parsing_errors), (0, 0));
}
