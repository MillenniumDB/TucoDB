use std::sync::Arc;

use tempfile::TempDir;

use hupaludb::catalog::{BulkImporter, ImportConfig, MAX_TENSOR_DIM, Tensor, TensorDType, TensorType, parse_tensor};
use hupaludb::storage::{MAIN_DB_FILENAME, tensor_meta_path, tensor_vec_path};
use hupaludb::{Database, DatabaseConfig, Params, Value};

#[test]
fn test_graph_folder_layout_and_bulk_import_tensors() {
    let tmp = TempDir::new().unwrap();
    let graph_dir = tmp.path().join("articles_graph");

    let qm = r#"
art101811 :AcademicArticle title:"Seed Paper" embedding:tensor([1.0, 0.0, 0.0, 0.0]) coords:tensor([1.0, 2.0, 3.0], FLOAT64)
art101812 :AcademicArticle title:"Very Close" embedding:tensor([0.98, 0.2, 0.0, 0.0]) coords:tensor([1.0, 2.5, 3.0], FLOAT64)
art101813 :AcademicArticle title:"Orthogonal" embedding:tensor([0.0, 1.0, 0.0, 0.0]) coords:tensor([4.0, 2.0, 3.0], FLOAT64)
art101814 :AcademicArticle title:"Opposite" embedding:tensor([-1.0, 0.0, 0.0, 0.0]) coords:tensor([-1.0, -2.0, -3.0], FLOAT64)
art101815 :AcademicArticle title:"Zero Vec" embedding:tensor([0.0, 0.0, 0.0, 0.0])
author1 :Author name:"Ada"
art101811->art101812 :CITES embedding:tensor([1.0, 0.0, 0.0, 0.0])
art101811->art101813 :CITES embedding:tensor([0.0, 1.0, 0.0, 0.0])
"#;

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(qm, &graph_dir).unwrap();
    assert_eq!(summary.parsing_errors, 0);
    assert_eq!(summary.node_count, 6);
    assert_eq!(summary.edge_count, 2);

    // Graph folder must contain `graph.db` and sibling tensor sidecar files
    assert!(graph_dir.is_dir());
    assert!(graph_dir.join(MAIN_DB_FILENAME).is_file());

    let db = Database::open(&graph_dir).unwrap();
    let emb_kid = db.catalog().get_key_id("embedding");
    let coords_kid = db.catalog().get_key_id("coords");
    assert!(tensor_vec_path(&graph_dir, emb_kid.id, TensorType::new(TensorDType::F32, 4), false).is_file());
    assert!(tensor_meta_path(&graph_dir, emb_kid.id, TensorType::new(TensorDType::F32, 4), false).is_file());
    assert!(tensor_vec_path(&graph_dir, emb_kid.id, TensorType::new(TensorDType::F32, 4), true).is_file());
    assert!(tensor_meta_path(&graph_dir, emb_kid.id, TensorType::new(TensorDType::F32, 4), true).is_file());
    assert!(tensor_vec_path(&graph_dir, coords_kid.id, TensorType::new(TensorDType::F64, 3), false).is_file());
    // Edge files for `coords` should NOT be created because edges don't use `coords`
    assert!(!tensor_vec_path(&graph_dir, coords_kid.id, TensorType::new(TensorDType::F64, 3), true).exists());

    let meta = db.catalog().tensor_types(emb_kid)[0];
    assert_eq!(meta.ty, TensorType::new(TensorDType::F32, 4));
    assert_eq!(meta.node_slot_count, 5);
    assert_eq!(meta.edge_slot_count, 2);

    // Run the exact user similarity query (art101815 has a zero vector -> NULL cosine distance,
    // which sorts first in ASC, matching the no-LIMIT ORDER BY prefix).
    let mql = r#"
LET ?fixedArticle = art101811
MATCH (?similarArticle :AcademicArticle)
LET ?distance = COSINE_DISTANCE(?fixedArticle.embedding, ?similarArticle.embedding)
ORDER BY ?distance
RETURN ?similarArticle, ?distance
LIMIT 4
"#;

    // Confirm optimizer uses TensorTopKScan
    let report = db.explain(mql, false).unwrap();
    let phys_tree = report.physical_plan.format_tree(None);
    assert!(
        phys_tree.contains("TensorTopKScan"),
        "Expected TensorTopKScan in physical plan, got:\n{}",
        phys_tree
    );

    let res = db.query(mql).unwrap();
    assert_eq!(res.len(), 4);
    let names: Vec<String> = res
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Node(nid) => db.node_name(*nid).unwrap().unwrap().to_string(),
            other => panic!("Expected node, got {:?}", other),
        })
        .collect();
    assert_eq!(names, vec!["art101815", "art101811", "art101812", "art101813"]);

    // Distances: null (zero vector), 0.0, ~0.02, 1.0
    assert_eq!(res.rows()[0].get(1), Some(&Value::Null));
    let d0 = match res.rows()[1].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    let d1 = match res.rows()[2].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    let d2 = match res.rows()[3].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    assert!(d0.abs() < 1e-12);
    assert!(d1 > 0.0 && d1 < 0.05);
    assert!((d2 - 1.0).abs() < 1e-12);

    // Test all 4 metrics on FLOAT64
    let res_metrics = db
        .query(
            r#"
MATCH (?a :AcademicArticle)
WHERE ?a == art101812
RETURN
  EUCLIDEAN_DISTANCE(?a.coords, tensor([1.0, 2.0, 3.0], FLOAT64)) AS ?euc,
  MANHATTAN_DISTANCE(?a.coords, tensor([1.0, 2.0, 3.0], FLOAT64)) AS ?man,
  DOT_PRODUCT(?a.coords, tensor([1.0, 2.0, 3.0], FLOAT64)) AS ?dot
"#,
        )
        .unwrap();
    assert_eq!(res_metrics.len(), 1);
    assert_eq!(res_metrics.rows()[0].get(0), Some(&Value::Double(0.5)));
    assert_eq!(res_metrics.rows()[0].get(1), Some(&Value::Double(0.5)));
    assert_eq!(res_metrics.rows()[0].get(2), Some(&Value::Double(15.0)));

    // Exact equality lookup (inline pattern and WHERE clause, including -0.0 canonicalization)
    let exact_inline = db
        .query(r#"MATCH (?a :AcademicArticle {embedding: tensor([-1.0, -0.0, 0.0, 0.0])}) RETURN ?a.title AS ?t"#)
        .unwrap();
    assert_eq!(exact_inline.len(), 1);
    assert_eq!(exact_inline.rows()[0].get(0), Some(&Value::from("Opposite")));

    let exact_where = db
        .query(r#"MATCH (?a :AcademicArticle) WHERE ?a.embedding == tensor([0.0, 1.0, 0.0, 0.0]) RETURN ?a.title AS ?t"#)
        .unwrap();
    assert_eq!(exact_where.len(), 1);
    assert_eq!(exact_where.rows()[0].get(0), Some(&Value::from("Orthogonal")));

    // Edge tensor distance & exact edge lookup
    let edge_res = db
        .query(
            r#"
MATCH (art101811)-[?e :CITES]->(?to)
LET ?d = COSINE_DISTANCE(?e.embedding, tensor([1.0, 0.0, 0.0, 0.0]))
ORDER BY ?d
RETURN ?to, ?d
"#,
        )
        .unwrap();
    assert_eq!(edge_res.len(), 2);
    assert_eq!(edge_res.rows()[0].get(1), Some(&Value::Double(0.0)));
    assert_eq!(edge_res.rows()[1].get(1), Some(&Value::Double(1.0)));

    // Zero vector returns NULL for COSINE_DISTANCE, finite value for EUCLIDEAN_DISTANCE
    let zero_res = db
        .query(
            r#"
MATCH (?a :AcademicArticle)
WHERE ?a == art101815
RETURN
  COSINE_DISTANCE(?a.embedding, tensor([1.0, 0.0, 0.0, 0.0])) AS ?cos,
  EUCLIDEAN_DISTANCE(?a.embedding, tensor([1.0, 0.0, 0.0, 0.0])) AS ?euc
"#,
        )
        .unwrap();
    assert_eq!(zero_res.len(), 1);
    assert_eq!(zero_res.rows()[0].get(0), Some(&Value::Null));
    assert_eq!(zero_res.rows()[0].get(1), Some(&Value::Double(1.0)));
}

#[test]
fn test_invalid_tensors_are_refused_by_import_and_crud() {
    let tmp = TempDir::new().unwrap();

    // Bulk import rejects the same values, but as line warnings: the offending line is
    // skipped and the rest of the input is imported.
    let import_warn = |name: &str, qm: &str, line: usize, needle: &str| -> Database {
        let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
        let path = tmp.path().join(name);
        let summary = imp.import_from_str(qm, &path).unwrap();
        assert_eq!(summary.error_messages.len(), 1, "{name}: {:?}", summary.error_messages);
        let msg = &summary.error_messages[0];
        assert!(
            msg.starts_with(&format!("Line {line}: ")) && msg.contains(needle),
            "{name}: {msg}"
        );
        Database::open(&path).unwrap()
    };
    let emb_count = |db: &Database, q: &str| db.query(q).unwrap().rows().len();

    // 1. NaN, Inf, dim < 2
    for (i, bad) in [
        "N1 :A emb:tensor([1.0, NaN])\n",
        "N1 :A emb:tensor([1.0, inf])\n",
        "N1 :A emb:tensor([1.0], FLOAT64)\n",
    ]
    .into_iter()
    .enumerate()
    {
        let db = import_warn(&format!("bad_val{i}"), bad, 1, "literal for key 'emb'");
        assert_eq!(emb_count(&db, "MATCH (?n :A) RETURN ?n"), 1, "{bad}");
        assert_eq!(emb_count(&db, "MATCH (?n :A) WHERE ?n.emb IS NOT NULL RETURN ?n"), 0);
    }

    // 2. Runtime CRUD enforces the exact same rules
    let db_dir = tmp.path().join("crud_schema");
    let db = Database::create(&db_dir).unwrap();
    db.execute(r#"INSERT (N1 :Doc {emb: tensor([1.0, 2.0, 3.0]), tag: "ml"})"#)
        .unwrap();

    // Non-finite via programmatic Params
    let mut params = Params::new();
    params.insert("bad", Value::Tensor(Tensor::F32(Arc::from(vec![1.0, f32::NAN, 3.0]))));
    assert!(db
        .execute_with_params("MATCH (?n) WHERE ?n == N1 SET ?n.emb = $bad", &params)
        .is_err());

    // Original committed value must remain completely intact after all rejected updates!
    let res = db.query("MATCH (?n) WHERE ?n == N1 RETURN ?n.emb AS ?e").unwrap();
    assert_eq!(
        res.rows()[0].get(0),
        Some(&Value::Tensor(Tensor::F32(parse_tensor("[1.0, 2.0, 3.0]").unwrap())))
    );
}

#[test]
fn test_tensor_transactions_rollback_slot_reuse_and_reopen() {
    let tmp = TempDir::new().unwrap();
    let db_dir = tmp.path().join("tx_tensors");

    {
        let db = Database::create(&db_dir).unwrap();
        db.execute(
            r#"INSERT
                (N1 :Item {emb: tensor([1.0, 0.0, 0.0])}),
                (N2 :Item {emb: tensor([0.0, 1.0, 0.0])})"#,
        )
        .unwrap();

        // Update + insert inside a transaction, then ROLLBACK
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.emb = tensor([0.0, 0.0, 1.0])"#)
                .unwrap();
            tx.execute(r#"INSERT (N3 :Item {emb: tensor([1.0, 1.0, 1.0])})"#)
                .unwrap();
            // Read-your-own-writes inside tx
            let inside = tx
                .query(
                    r#"
MATCH (?n :Item)
LET ?d = COSINE_DISTANCE(?n.emb, tensor([0.0, 0.0, 1.0]))
ORDER BY ?d
RETURN ?n, ?d
LIMIT 1
"#,
                )
                .unwrap();
            assert_eq!(inside.len(), 1);
            assert_eq!(inside.rows()[0].get(1), Some(&Value::Double(0.0)));
            tx.rollback().unwrap();
        }

        // After rollback, N1 still has [1, 0, 0] and N3 does not exist
        let after_rb = db
            .query(r#"MATCH (?n :Item) RETURN ?n, ?n.emb AS ?e"#)
            .unwrap();
        assert_eq!(after_rb.len(), 2);
        let n1_val = db
            .query(r#"MATCH (?n) WHERE ?n == N1 RETURN ?n.emb AS ?e"#)
            .unwrap();
        assert_eq!(
            n1_val.rows()[0].get(0),
            Some(&Value::Tensor(Tensor::F32(parse_tensor("[1.0, 0.0, 0.0]").unwrap())))
        );

        // Delete N2, commit, then insert N4 -> must reuse freed slot without growing slot_count!
        db.execute(r#"MATCH (?n) WHERE ?n == N2 DELETE ?n"#).unwrap();
        let kid = db.catalog().get_key_id("emb");
        let slots_after_delete = db.catalog().tensor_types(kid)[0].node_slot_count;
        assert_eq!(slots_after_delete, 2);

        db.execute(r#"INSERT (N4 :Item {emb: tensor([0.0, 0.0, 1.0])})"#)
            .unwrap();
        let slots_after_reuse = db.catalog().tensor_types(kid)[0].node_slot_count;
        assert_eq!(
            slots_after_reuse, 2,
            "Freed tensor slot should be reused before appending"
        );
    }

    // Reopen and verify persistence
    let db = Database::open(&db_dir).unwrap();
    let res = db
        .query(
            r#"
MATCH (?n :Item)
LET ?d = COSINE_DISTANCE(?n.emb, tensor([0.0, 0.0, 1.0]))
ORDER BY ?d
RETURN ?n, ?d
LIMIT 2
"#,
        )
        .unwrap();
    assert_eq!(res.len(), 2);
    if let Some(Value::Double(d0)) = res.rows()[0].get(1) {
        assert!(d0.abs() < 1e-12, "expected ~0.0, got {}", d0);
    } else {
        panic!("expected double distance");
    }
    assert_eq!(res.rows()[1].get(1), Some(&Value::Double(1.0)));
}

#[test]
fn test_high_dimensional_3072_and_max_65536_and_parallel_scan() {
    let tmp = TempDir::new().unwrap();

    // 1. Test 3072d (primary target dimension) and 65536d (2^16 max dimension)
    let dim_dir = tmp.path().join("high_dim");
    let db = Database::create(&dim_dir).unwrap();

    let mut v3072_a = vec![0.0f32; 3072];
    v3072_a[0] = 1.0;
    v3072_a[3071] = 1.0;

    let mut v3072_b = vec![0.0f32; 3072];
    v3072_b[0] = 1.0;

    let mut v65536 = vec![0.0f64; MAX_TENSOR_DIM];
    v65536[0] = 3.0;
    v65536[MAX_TENSOR_DIM - 1] = 4.0;

    let mut params = Params::new();
    params.insert("va", Value::Tensor(Tensor::F32(Arc::from(v3072_a))));
    params.insert("vb", Value::Tensor(Tensor::F32(Arc::from(v3072_b))));
    params.insert("vmax", Value::Tensor(Tensor::F64(Arc::from(v65536))));

    db.execute_with_params(
        "INSERT (A :Doc {emb3072: $va, big: $vmax}), (B :Doc {emb3072: $vb})",
        &params,
    )
    .unwrap();

    let res = db
        .query(
            r#"
LET ?q = A
MATCH (?d :Doc)
LET ?dist = COSINE_DISTANCE(?q.emb3072, ?d.emb3072)
ORDER BY ?dist
RETURN ?d, ?dist
LIMIT 2
"#,
        )
        .unwrap();
    assert_eq!(res.len(), 2);
    if let Some(Value::Double(d0)) = res.rows()[0].get(1) {
        assert!(d0.abs() < 1e-12, "expected ~0.0, got {}", d0);
    } else {
        panic!("expected double distance");
    }
    let expected_d = 1.0 - (1.0 / std::f64::consts::SQRT_2);
    if let Some(Value::Double(actual)) = res.rows()[1].get(1) {
        assert!((actual - expected_d).abs() < 1e-6);
    } else {
        panic!("expected double distance");
    }

    // Verify 2^16 tensor round-trips cleanly
    let big_res = db
        .query("MATCH (?d :Doc) WHERE ?d == A RETURN DOT_PRODUCT(?d.big, ?d.big) AS ?n2")
        .unwrap();
    assert_eq!(big_res.rows()[0].get(0), Some(&Value::Double(25.0)));

    // 2. Test multi-threaded parallel scan (> 2048 vectors)
    let par_dir = tmp.path().join("parallel_scan");
    let mut qm = String::new();
    let n_vecs = 2500usize;
    for i in 0..n_vecs {
        let angle = (i as f64) * std::f64::consts::PI / (n_vecs as f64);
        let x = angle.cos() as f32;
        let y = angle.sin() as f32;
        qm.push_str(&format!(
            "V{} :Vec emb:tensor([{:.6}, {:.6}, 0.0, 0.0])\n",
            i, x, y
        ));
    }

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(&qm, &par_dir).unwrap();

    let db_par = Database::open_with_config(
        &par_dir,
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();
    let top5 = db_par
        .query(
            r#"
LET ?q = V0
MATCH (?v :Vec)
LET ?d = COSINE_DISTANCE(?q.emb, ?v.emb)
ORDER BY ?d
RETURN ?v, ?d
LIMIT 5
"#,
        )
        .unwrap();
    assert_eq!(top5.len(), 5);
    let top_names: Vec<String> = top5
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Node(nid) => db_par.node_name(*nid).unwrap().unwrap().to_string(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(top_names, vec!["V0", "V1", "V2", "V3", "V4"]);
}

// ---------------------------------------------------------------------------------------------
// Reused free slots inside write transactions (finding T1 in docs/review_findings.md)
// ---------------------------------------------------------------------------------------------

mod reused_free_slot_transactions {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Arc;

    use hupaludb::catalog::{Tensor, TensorType, TensorTypeMeta};
    use hupaludb::catalog::tensor::{DistanceMetric, QueryTensor};
    use hupaludb::storage::tensor_store::TensorFileStore;
    use hupaludb::{Database, TensorDType, Value};
    use tempfile::TempDir;

    fn t(x: &[f32]) -> Tensor {
        Tensor::F32(Arc::from(x.to_vec()))
    }

    fn open(dir: &Path, header: (u32, u32)) -> TensorFileStore {
        let mut meta = TensorTypeMeta::new(1, TensorType::new(TensorDType::F32, 2));
        meta.set_slots(false, header);
        TensorFileStore::open_or_create(dir, &meta, false, false).unwrap()
    }

    fn hits(store: &TensorFileStore, q: &[f32]) -> Vec<u64> {
        let q = QueryTensor::new(t(q));
        store
            .parallel_top_k_scan(DistanceMetric::Cosine, &q, 10, true, |_| true)
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect()
    }

    /// Commits entities 10, 11, 12 into slots 0..3, then frees slot 1 in a second commit.
    /// Returns the committed `(slot_count, free_head)`.
    fn seed(store: &TensorFileStore) -> (u32, u32) {
        store.begin_tx();
        for e in [10u64, 11, 12] {
            store.put_tensor(e, &t(&[1.0, 0.0])).unwrap();
        }
        store.prepare_and_apply_without_journal().unwrap();
        store.finish_commit();

        store.begin_tx();
        store.free_slot(1).unwrap();
        let header = store.prepare_and_apply_without_journal().unwrap();
        store.finish_commit();
        assert_eq!(header, (3, 1));
        header
    }

    #[test]
    fn rollback_after_reusing_free_slot_restores_free_list() {
        let dir = TempDir::new().unwrap();
        let store = open(dir.path(), (0, u32::MAX));
        let header = seed(&store);

        store.begin_tx();
        let (slot, _) = store.put_tensor(99, &t(&[0.6, 0.8])).unwrap();
        assert_eq!(slot, 1, "free slot should be reused");
        // Read-your-writes: the reused slot is visible inside the transaction.
        assert_eq!(hits(&store, &[0.6, 0.8])[0], 99);
        let q = QueryTensor::new(t(&[0.6, 0.8]));
        let d = store
            .distance_to_slot(1, DistanceMetric::Cosine, &q)
            .unwrap();
        assert!(d.is_some_and(|d| d.abs() < 1e-9), "got {d:?}");
        store.rollback_to(header.0, header.1).unwrap();

        assert_eq!(
            hits(&store, &[0.6, 0.8])
                .into_iter()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([10, 12])
        );

        store.begin_tx();
        let (a, _) = store.put_tensor(200, &t(&[0.0, 1.0])).unwrap();
        let (b, _) = store.put_tensor(201, &t(&[0.0, -1.0])).unwrap();
        assert_eq!((a, b), (1, 3), "slot 1 reused, then append");
        store.prepare_and_apply_without_journal().unwrap();
        store.finish_commit();
        assert_eq!(
            hits(&store, &[1.0, 0.0])
                .into_iter()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([10, 12, 200, 201])
        );
    }

    /// A crash before commit leaves `.db` with the old header; the reused slot's committed
    /// free-list record must still be intact on disk.
    #[test]
    fn crash_after_reusing_free_slot_keeps_committed_free_list() {
        let dir = TempDir::new().unwrap();
        let header = {
            let store = open(dir.path(), (0, u32::MAX));
            let header = seed(&store);
            store.begin_tx();
            store.put_tensor(99, &t(&[0.6, 0.8])).unwrap();
            store.put_tensor(98, &t(&[0.0, 1.0])).unwrap(); // appended slot 3
            header
            // dropped without commit or rollback: simulated crash
        };

        let store = open(dir.path(), header);
        assert_eq!(
            hits(&store, &[0.6, 0.8])
                .into_iter()
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([10, 12])
        );
        store.begin_tx();
        let (slot, _) = store.put_tensor(300, &t(&[0.0, 1.0])).unwrap();
        assert_eq!(slot, 1);
        let (slot, _) = store.put_tensor(301, &t(&[0.0, 1.0])).unwrap();
        assert_eq!(slot, 3);
    }

    /// `.db` commit failure after `prepare_commit`: the undo log must restore the free record.
    #[test]
    fn failed_db_commit_after_prepare_restores_reused_slot() {
        let dir = TempDir::new().unwrap();
        let store = open(dir.path(), (0, u32::MAX));
        let header = seed(&store);

        store.begin_tx();
        store.put_tensor(99, &t(&[0.6, 0.8])).unwrap();
        store.prepare_and_apply_without_journal().unwrap();
        store.rollback_to(header.0, header.1).unwrap();

        assert!(!hits(&store, &[0.6, 0.8]).contains(&99));
        store.begin_tx();
        assert_eq!(store.put_tensor(5, &t(&[1.0, 1.0])).unwrap().0, 1);
    }

    /// Reusing a free slot and replacing it again in the same transaction: the slot must end up
    /// free (with a valid link) after commit and be reusable.
    #[test]
    fn reuse_then_replace_in_same_transaction_commits_consistently() {
        let dir = TempDir::new().unwrap();
        let store = open(dir.path(), (0, u32::MAX));
        seed(&store);

        store.begin_tx();
        let (s1, _) = store.put_tensor(99, &t(&[0.6, 0.8])).unwrap();
        let (s2, _) = store.put_tensor(99, &t(&[0.0, 1.0])).unwrap();
        store.free_slot(s1).unwrap();
        assert_eq!((s1, s2), (1, 3));
        assert!(!hits(&store, &[0.6, 0.8]).is_empty());
        let header = store.prepare_and_apply_without_journal().unwrap();
        store.finish_commit();
        assert_eq!(header, (4, 1), "replaced slot 1 is back on the free list");

        let ids: Vec<u64> = hits(&store, &[0.0, 1.0]);
        assert_eq!(ids.iter().filter(|&&e| e == 99).count(), 1);

        let store = open(dir.path(), header);
        store.begin_tx();
        assert_eq!(store.put_tensor(7, &t(&[1.0, 1.0])).unwrap().0, 1);
        assert_eq!(store.put_tensor(8, &t(&[1.0, 1.0])).unwrap().0, 4);
    }

    /// End-to-end through MQL: a rolled-back insert that reused a freed slot must not surface
    /// as a phantom vector-search hit, and later inserts must not clobber live vectors.
    #[test]
    fn mql_rollback_of_insert_into_freed_slot_leaves_no_phantom() {
        let tmp = TempDir::new().unwrap();
        let db_dir = tmp.path().join("g");
        let db = Database::create(&db_dir).unwrap();
        db.execute(
            r#"INSERT
                (N1 :Item {tag: "n1", emb: tensor([1.0, 0.0])}),
                (N2 :Item {tag: "n2", emb: tensor([0.0, 1.0])}),
                (N3 :Item {tag: "n3", emb: tensor([1.0, 1.0])})"#,
        )
        .unwrap();
        db.execute("MATCH (?n) WHERE ?n == N2 DETACH DELETE ?n")
            .unwrap();

        let top = |db: &Database| -> Vec<Value> {
            db.query(
                r#"MATCH (?n :Item)
LET ?d = COSINE_DISTANCE(?n.emb, tensor([0.6, 0.8]))
ORDER BY ?d
RETURN ?n.tag AS ?t, ?d
LIMIT 10"#,
            )
            .unwrap()
            .rows()
            .iter()
            .map(|r| r.get(0).unwrap().clone())
            .collect()
        };

        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"INSERT (N9 :Item {tag: "n9", emb: tensor([0.6, 0.8])})"#)
                .unwrap();
            tx.rollback().unwrap();
        }
        assert_eq!(top(&db), vec![Value::string("n3"), Value::string("n1")]);

        db.execute(
            r#"INSERT
                (N4 :Item {tag: "n4", emb: tensor([0.0, 1.0])}),
                (N5 :Item {tag: "n5", emb: tensor([0.0, -1.0])})"#,
        )
        .unwrap();
        let expected = vec![
            Value::string("n3"),
            Value::string("n4"),
            Value::string("n1"),
            Value::string("n5"),
        ];
        assert_eq!(top(&db), expected);
        drop(db);
        assert_eq!(top(&Database::open(&db_dir).unwrap()), expected);
    }
}

/// T5: a dot product that overflows to NaN (`inf - inf`) is a null score, not a number that
/// ranks above every other in a descending top-k. Same answer from the fast top-k scan (with
/// and without a selective label) and from the plain expression.
#[test]
fn t5_nan_dot_product_does_not_pin_the_top_k() {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path()).unwrap();
    db.execute(
        r#"INSERT (Q :Q {e: tensor([1e308, -1e308], FLOAT64)}),
                  (Over :T {e: tensor([1e308, 1e308], FLOAT64)}),
                  (Big :T {e: tensor([1.0, 0.0], FLOAT64)}),
                  (Small :T {e: tensor([0.5, 0.0], FLOAT64)})"#,
    )
    .unwrap();
    for _ in 0..40 {
        db.execute(r#"INSERT (:Other {e: tensor([0.0, 1.0], FLOAT64)})"#).unwrap();
    }
    let names = |q: &str| -> Vec<String> {
        db.query(q)
            .unwrap()
            .rows()
            .iter()
            .map(|r| format!("{:?}", r.get(0).unwrap()))
            .collect()
    };
    let top = names(
        "LET ?q = Q MATCH (?d :T) LET ?s = DOT_PRODUCT(?q.e, ?d.e) ORDER BY ?s DESC RETURN ?d.e, ?s LIMIT 2",
    );
    assert_eq!(top.len(), 2);
    assert!(top.iter().all(|t| !t.contains("1e308")), "the overflowing vector ranked first: {top:?}");

    let r = db
        .query("MATCH (?a :Q), (?b :T) WHERE ?b.e == ?b.e RETURN DOT_PRODUCT(?a.e, ?b.e) AS ?s ORDER BY ?s DESC")
        .unwrap();
    let scores: Vec<Value> = r.rows().iter().map(|row| row.get(0).unwrap().clone()).collect();
    assert_eq!(scores.len(), 3);
    assert_eq!(scores[2], Value::Null, "NaN is a null score, sorted last: {scores:?}");
    assert!(matches!(scores[0], Value::Double(v) if v == 1e308), "{scores:?}");
}

#[test]
fn test_cosine_similarity_topk_expressions_and_null_handling() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create(tmp.path()).unwrap();
    db.execute(
        r#"INSERT
            (A1 :Article {emb: tensor([4.0, 0.0, 0.0, 0.0]), d: tensor([3.0, 4.0], FLOAT64)}),
            (A2 :Article {emb: tensor([3.0, 0.0, 0.0, 0.0]), d: tensor([4.0, -3.0], FLOAT64)}),
            (A3 :Article {emb: tensor([0.0, 4.0, 0.0, 0.0]), d: tensor([-3.0, -4.0], FLOAT64)}),
            (A4 :Article {emb: tensor([-4.0, 0.0, 0.0, 0.0]), d: tensor([0.0, 0.0], FLOAT64)}),
            (A5 :Article {emb: tensor([0.0, 0.0, 0.0, 0.0])}),
            (A6 :Article),
            (A1)-[:REL {emb: tensor([0.0, 4.0, 0.0, 0.0])}]->(A3),
            (A1)-[:REL {emb: tensor([4.0, 0.0, 0.0, 0.0])}]->(A2)"#,
    )
    .unwrap();

    // 1. Top-K fast path with DESC ordering (highest similarity first, NULLs last)
    let topk_desc = r#"
LET ?q = A1
MATCH (?a :Article)
LET ?sim = COSINE_SIMILARITY(?q.emb, ?a.emb)
ORDER BY ?sim DESC
RETURN ?a, ?sim
LIMIT 6
"#;
    let explain = db.explain(topk_desc, false).unwrap();
    let tree = explain.physical_plan.format_tree(None);
    assert!(
        tree.contains("TensorTopKScan") && tree.contains("COSINE_SIMILARITY"),
        "Expected TensorTopKScan for COSINE_SIMILARITY, got:\n{tree}"
    );
    let res = db.query(topk_desc).unwrap();
    assert_eq!(res.len(), 6);
    let scores: Vec<Value> = res.rows().iter().map(|r| r.get(1).unwrap().clone()).collect();
    assert_eq!(
        scores,
        vec![
            Value::Double(1.0),
            Value::Double(1.0),
            Value::Double(0.0),
            Value::Double(-1.0),
            Value::Null,
            Value::Null,
        ]
    );

    // 2. Top-K fast path with ASC ordering (NULLs first, then -1.0) + OFFSET
    let topk_asc = r#"
MATCH (?a :Article)
LET ?sim = cosine_similarity(?a.emb, tensor([1.0, 0.0, 0.0, 0.0]))
ORDER BY ?sim ASC
RETURN ?a, ?sim
LIMIT 3 OFFSET 1
"#;
    let res_asc = db.query(topk_asc).unwrap();
    let scores_asc: Vec<Value> = res_asc.rows().iter().map(|r| r.get(1).unwrap().clone()).collect();
    assert_eq!(
        scores_asc,
        vec![Value::Null, Value::Double(-1.0), Value::Double(0.0)]
    );

    // 3. Zero-norm query vector yields NULL for every row
    let zero_q = db
        .query(
            r#"MATCH (?a :Article)
               LET ?sim = COSINE_SIMILARITY(tensor([0.0, 0.0, 0.0, 0.0]), ?a.emb)
               ORDER BY ?sim DESC
               RETURN ?a, ?sim
               LIMIT 3"#,
        )
        .unwrap();
    assert_eq!(zero_q.len(), 3);
    assert!(zero_q.rows().iter().all(|r| r.get(1) == Some(&Value::Null)));

    // 4. FLOAT64 + WHERE filter + literal-literal evaluation + other datatype + other dimension
    let dbl = db
        .query(
            r#"MATCH (?a :Article)
               WHERE COSINE_SIMILARITY(?a.d, tensor([3.0, 4.0], FLOAT64)) >= 0.0
               RETURN ?a,
                      COSINE_SIMILARITY(?a.d, tensor([3.0, 4.0], FLOAT64)) AS ?s,
                      COSINE_SIMILARITY(tensor([1.0, 0.0]), tensor([0.0, 1.0])) AS ?lit,
                      COSINE_SIMILARITY(?a.d, tensor([3.0, 4.0])) AS ?other_dtype,
                      COSINE_SIMILARITY(?a.d, tensor([3.0, 4.0, 0.0], FLOAT64)) AS ?other_dim
               ORDER BY ?s DESC"#,
        )
        .unwrap();
    assert_eq!(dbl.len(), 2);
    assert_eq!(dbl.rows()[0].get(1), Some(&Value::Double(1.0)));
    assert_eq!(dbl.rows()[1].get(1), Some(&Value::Double(0.0)));
    assert_eq!(dbl.rows()[0].get(2), Some(&Value::Double(0.0)));
    assert_eq!(dbl.rows()[0].get(3), Some(&Value::Double(1.0)));
    assert_eq!(dbl.rows()[0].get(4), Some(&Value::Null));

    // 5. Edge property evaluation
    let edge_res = db
        .query(
            r#"MATCH (A1)-[?e :REL]->(?to)
               LET ?sim = COSINE_SIMILARITY(?e.emb, tensor([1.0, 0.0, 0.0, 0.0]))
               ORDER BY ?sim DESC
               RETURN ?to, ?sim"#,
        )
        .unwrap();
    assert_eq!(edge_res.len(), 2);
    assert_eq!(edge_res.rows()[0].get(1), Some(&Value::Double(1.0)));
    assert_eq!(edge_res.rows()[1].get(1), Some(&Value::Double(0.0)));

    // 6. Unlabeled Top-K scan (exercises parallel_top_k_scan + collect_valid_entity_ids)
    let unlabeled_desc = db
        .query(
            r#"MATCH (?a)
               LET ?sim = COSINE_SIMILARITY(tensor([1.0, 0.0, 0.0, 0.0]), ?a.emb)
               ORDER BY ?sim DESC
               RETURN ?a, ?sim
               LIMIT 6"#,
        )
        .unwrap();
    let unlabeled_scores: Vec<Value> = unlabeled_desc
        .rows()
        .iter()
        .map(|r| r.get(1).unwrap().clone())
        .collect();
    assert_eq!(
        unlabeled_scores,
        vec![
            Value::Double(1.0),
            Value::Double(1.0),
            Value::Double(0.0),
            Value::Double(-1.0),
            Value::Null,
            Value::Null,
        ]
    );
}

/// `tensor([...], TYPE)` in MQL and `.qm`: datatypes, whitespace, and a printed form that can be
/// pasted back into a query.
#[test]
fn tensor_list_syntax() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("g");
    let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = imp.import_from_str(
        "Q1 :Q a:tensor([1, -2.5]) b:TENSOR( [0.1, 2] , double ) l:[tensor([1.0, 2.0])] t:1\n",
        &path,
    )
    .unwrap();
    assert_eq!(summary.error_messages, Vec::<String>::new());
    let db = Database::open(&path).unwrap();
    db.execute("INSERT (Q2 :Q {a: tensor([1, -2.5]), b: Tensor (\n[0.1,\n 2],\nF64), t: 2})").unwrap();

    for t in [1, 2] {
        let rows = db.query(&format!("MATCH (?q :Q {{t: {t}}}) RETURN ?q.a AS ?a, ?q.b AS ?b")).unwrap();
        let a = rows.rows()[0].get(0).unwrap();
        let b = rows.rows()[0].get(1).unwrap();
        assert_eq!(*a, Value::Tensor(Tensor::F32(Arc::from(vec![1.0f32, -2.5]))));
        assert_eq!(*b, Value::Tensor(Tensor::F64(Arc::from(vec![0.1f64, 2.0]))));
        assert_eq!(a.to_string(), "tensor([1.0, -2.5], FLOAT32)");
        assert_eq!(b.to_string(), "tensor([0.1, 2.0], FLOAT64)");
        let found = db.query(&format!("MATCH (?q :Q) WHERE ?q.b == {b} RETURN ?q")).unwrap();
        assert_eq!(found.rows().len(), 2);
    }

    // `tensor` is not a reserved word.
    db.execute("INSERT (tensor :tensor {tensor: 1})").unwrap();
    assert_eq!(db.query("MATCH (?n :tensor) WHERE ?n == tensor RETURN ?n.tensor").unwrap().rows().len(), 1);
}

/// The string form is refused with a hint everywhere. In an import it must not fall back to
/// storing the text as a plain string.
#[test]
fn tensor_string_syntax_is_refused() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create(tmp.path().join("g")).unwrap();
    for (old, hint) in [
        (r#"tensorFloat("[1.0, 2.0]")"#, "tensor([1.0, 2.0], FLOAT32)"),
        (r#"tensorDouble("[1.0, 2.0]")"#, "tensor([1.0, 2.0], FLOAT64)"),
        (r#"tensor("[1.0, 2.0]")"#, "tensor([1.0, 2.0], FLOAT32)"),
    ] {
        for q in [format!("INSERT (N1 :N {{e: {old}}})"), format!("MATCH (?n) SET ?n.e = {old}")] {
            let err = db.execute(&q).unwrap_err().to_string();
            assert!(err.contains(hint), "{q}: {err}");
        }
        for (i, value) in [old.to_string(), format!("[{old}]")].into_iter().enumerate() {
            let path = tmp.path().join(format!("{}_{i}", old.len()));
            let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
            let summary = imp.import_from_str(&format!("N1 :N e:{value}\n"), &path).unwrap();
            assert!(summary.error_messages.iter().any(|e| e.contains(hint)), "{value}: {:?}", summary.error_messages);
            let imported = Database::open(&path).unwrap();
            let rows = imported.query("MATCH (?n :N) WHERE ?n.e IS NOT NULL RETURN ?n").unwrap();
            assert!(rows.rows().is_empty(), "{value} was stored");
        }
    }
    for bad in ["tensor([1.0, 2.0], FLOAT)", "tensor([1.0, 2.0], INT7)", "tensor([1.0, 2.0]", "tensor([1.0, ?x])"] {
        assert!(db.execute(&format!("INSERT (N1 :N {{e: {bad}}})")).is_err(), "{bad}");
    }
}

// ---------------------------------------------------------------------------------------------
// Several tensor types (datatype and dimension) under one key
// ---------------------------------------------------------------------------------------------

mod several_types {
    use std::io::{Seek, SeekFrom, Write};
    use std::path::Path;

    use hupaludb::catalog::{MAX_TENSOR_TYPES, TensorType, TensorTypes};
    use hupaludb::storage::{tensor_meta_path, tensor_vec_path};
    use hupaludb::{
        CURRENT_FORMAT_VERSION, Database, DatabaseConfig, FormatVersion, ImportConfig, TensorDType,
        Value,
    };
    use tempfile::TempDir;

    /// `(type[dim], node slots, edge slots)` of every tensor type of `key`.
    fn types(db: &Database, key: &str) -> Vec<(String, u32, u32)> {
        let catalog = db.catalog();
        catalog
            .tensor_types(catalog.get_key_id(key))
            .iter()
            .map(|s| (s.ty.to_string(), s.node_slot_count, s.edge_slot_count))
            .collect()
    }

    fn rows(db: &Database, q: &str) -> Vec<String> {
        let res = db.query(q).unwrap();
        res.rows().iter().map(|r| format!("{:?} {:?}", r.get(0), r.get(1))).collect()
    }

    fn value(db: &Database, node: &str) -> String {
        let q = format!("MATCH (?n) WHERE ?n == {node} RETURN ?n.e AS ?e");
        db.query(&q).unwrap().rows()[0].get(0).unwrap().to_string()
    }

    fn check(db: &Database) {
        assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
    }

    const QM: &str = r#"
A :T e:tensor([1.0, 0.0])
B :T e:tensor([1.0, 0.0, 0.0])
C :T e:tensor([1.0, 0.0], FLOAT64)
D :T e:tensor([0.0, 1.0])
E :T
A->B :R e:tensor([3.0, 4.0, 5.0, 6.0])
"#;
    const INSERTS: [&str; 6] = [
        "INSERT (A :T {e: tensor([1.0, 0.0])})",
        "INSERT (B :T {e: tensor([1.0, 0.0, 0.0])})",
        "INSERT (C :T {e: tensor([1.0, 0.0], FLOAT64)})",
        "INSERT (D :T {e: tensor([0.0, 1.0])})",
        "INSERT (E :T)",
        "INSERT (A)-[:R {e: tensor([3.0, 4.0, 5.0, 6.0])}]->(B)",
    ];

    fn import(path: &Path, qm: &str) -> Database {
        let (db, summary) =
            Database::import_from_str(qm, path, ImportConfig::default(), DatabaseConfig::default())
                .unwrap();
        assert_eq!(summary.error_messages, Vec::<String>::new());
        db
    }

    #[test]
    fn reads_and_queries_after_import_and_inserts() {
        let tmp = TempDir::new().unwrap();
        for kind in ["import", "insert"] {
            let dir = tmp.path().join(kind);
            if kind == "import" {
                drop(import(&dir, QM));
            } else {
                let db = Database::create(&dir).unwrap();
                for q in INSERTS {
                    db.execute(q).unwrap();
                }
            }
            let db = Database::open(&dir).unwrap();
            check(&db);
            let expected = [
                ("FLOAT32[2]", 2, 0),
                ("FLOAT32[3]", 1, 0),
                ("FLOAT32[4]", 0, 1),
                ("FLOAT64[2]", 1, 0),
            ];
            assert_eq!(types(&db, "e"), expected.map(|(s, n, e)| (s.to_string(), n, e)), "{kind}");
            assert_eq!(value(&db, "B"), "tensor([1.0, 0.0, 0.0], FLOAT32)");
            assert_eq!(value(&db, "C"), "tensor([1.0, 0.0], FLOAT64)");

            // Exact lookups only match the same type and dimension.
            for (lit, node) in [
                ("tensor([1.0, 0.0])", "A"),
                ("tensor([1.0, 0.0, 0.0])", "B"),
                ("tensor([1.0, 0.0], FLOAT64)", "C"),
            ] {
                let names = format!("MATCH (?n :T) WHERE ?n.e == {lit} RETURN ?n");
                let want = format!("MATCH (?n :T) WHERE ?n == {node} RETURN ?n");
                assert_eq!(rows(&db, &names), rows(&db, &want), "{kind} {lit}");
                assert_eq!(rows(&db, &names).len(), 1);
            }
            assert!(rows(&db, "MATCH (?n :T) WHERE ?n.e == tensor([1.0, 0.0, 0.0], FLOAT64) RETURN ?n").is_empty());
        }
    }

    /// The top-k scan must agree with the plain evaluation: it scores the tensors of both
    /// datatypes with the dimension of the query, and no others.
    #[test]
    fn top_k_scan_gives_null_to_other_dimensions() {
        let tmp = TempDir::new().unwrap();
        let db = import(&tmp.path().join("g"), QM);
        for (query, scored) in [
            ("tensor([1.0, 0.5])", 3),
            ("tensor([1.0, 0.5, 0.0])", 1),
            ("tensor([1.0, 0.5, 0.0], FLOAT64)", 1),
            ("tensor([1.0, 0.5], FLOAT64)", 3),
            ("tensor([1.0, 0.5, 0.0, 0.0, 0.0])", 0),
        ] {
            for label in [":T", ""] {
                for dir in ["ASC", "DESC"] {
                    let q = format!(
                        "MATCH (?n {label}) LET ?d = COSINE_DISTANCE(?n.e, {query}) ORDER BY ?d {dir} RETURN ?d, ?d IS NULL AS ?x"
                    );
                    let all = rows(&db, &q);
                    assert_eq!(all.len(), 5);
                    assert_eq!(all.iter().filter(|r| r.contains("Double")).count(), scored, "{q}");
                    for k in 1..=5 {
                        let top = format!("{q} LIMIT {k}");
                        assert!(format!("{:?}", db.explain(&top, false).unwrap()).contains("TensorTopKScan"));
                        assert_eq!(rows(&db, &top), all[..k], "{top}");
                    }
                }
            }
        }
        // The query tensor is itself a property, of another type than the first one.
        let q = "LET ?b = B MATCH (?n :T) LET ?d = EUCLIDEAN_DISTANCE(?b.e, ?n.e) ORDER BY ?d DESC RETURN ?n, ?d LIMIT 1";
        assert!(rows(&db, q)[0].contains("Double(0.0)"), "{:?}", rows(&db, q));
    }

    /// A scan with several workers returns the same hits and exact scores as scoring every
    /// tensor, including for tensors that are almost equal.
    #[test]
    fn parallel_scan_matches_scoring_every_tensor() {
        use hupaludb::catalog::TensorTypeMeta;
        use hupaludb::catalog::tensor::{DistanceMetric, QueryTensor, Tensor, eval_tensor_distance};
        use hupaludb::storage::tensor_store::{TensorFileStore, top_k_scan};
        use std::sync::Arc;

        const DIM: usize = 768;
        const PER_STORE: u64 = 2500;
        let mut seed = 99u64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
        };
        let base: Vec<f64> = (0..DIM).map(|_| random()).collect();
        let tmp = TempDir::new().unwrap();
        let mut stores = Vec::new();
        let mut tensors = Vec::new();
        for (i, dtype) in [TensorDType::F32, TensorDType::F64].into_iter().enumerate() {
            let meta = TensorTypeMeta::new(1, TensorType::new(dtype, DIM as u32));
            let store = TensorFileStore::open_or_create(tmp.path(), &meta, false, false).unwrap();
            for n in 0..PER_STORE {
                // Unrelated to `base`, nearly equal to it, or zero.
                let noise = [1.0, 1e-6, 1e-7][(n % 3) as usize];
                let v = base.iter().map(|b| b * (1.0 - noise) + random() * noise);
                let v = v.map(|x| if n == 7 { 0.0 } else { x });
                let value = match dtype {
                    TensorDType::F32 => Value::Tensor(Tensor::F32(v.map(|x| x as f32).collect())),
                    TensorDType::F64 => Value::Tensor(Tensor::F64(v.collect())),
                };
                let entity = n * 2 + i as u64;
                store.put_tensor(entity, value.as_tensor().unwrap()).unwrap();
                tensors.push((entity, value));
            }
            stores.push(Arc::new(store));
        }

        let queries = [
            Value::Tensor(Tensor::F32(base.iter().map(|&x| x as f32).collect())),
            Value::Tensor(Tensor::F64(base.into())),
        ];
        let keep = |entity: u64| !entity.is_multiple_of(5);
        for query in &queries {
            let q = QueryTensor::from_value(query).unwrap();
            for metric in [
                DistanceMetric::Cosine,
                DistanceMetric::CosineSimilarity,
                DistanceMetric::Euclidean,
                DistanceMetric::Manhattan,
                DistanceMetric::DotProduct,
            ] {
                let mut all: Vec<(f64, u64)> = tensors
                    .iter()
                    .filter(|(entity, _)| keep(*entity))
                    .filter_map(|(entity, t)| match eval_tensor_distance(metric, query, t) {
                        Value::Double(score) => Some((score, *entity)),
                        _ => None,
                    })
                    .collect();
                for ascending in [true, false] {
                    all.sort_by(|a, b| {
                        let ord = a.0.total_cmp(&b.0).then(a.1.cmp(&b.1));
                        if ascending { ord } else { ord.reverse() }
                    });
                    for k in [1, 10, 2000] {
                        let hits = top_k_scan(&stores, metric, &q, k, ascending, keep).unwrap();
                        assert!(hits == all[..k], "{metric} ascending={ascending} k={k}");
                    }
                }
            }
        }
    }

    #[test]
    fn changing_type_frees_the_slot_in_the_old_store() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("g");
        let db = import(&dir, QM);
        let set = |db: &Database, node: &str, t: &str| {
            db.execute(&format!("MATCH (?n) WHERE ?n == {node} SET ?n.e = {t}")).unwrap();
            check(db);
        };
        set(&db, "A", "tensor([7.0, 8.0, 9.0])");
        assert_eq!(value(&db, "A"), "tensor([7.0, 8.0, 9.0], FLOAT32)");
        assert!(rows(&db, "MATCH (?n :T) WHERE ?n.e == tensor([1.0, 0.0]) RETURN ?n").is_empty());
        let before = types(&db, "e");
        assert_eq!((before[0].1, before[1].1), (2, 2));

        // A's old FLOAT32[2] slot is reused, and so is its FLOAT32[3] one after removing it.
        set(&db, "E", "tensor([5.0, 5.0])");
        db.execute("MATCH (?n) WHERE ?n == A REMOVE ?n.e").unwrap();
        check(&db);
        set(&db, "D", "tensor([6.0, 6.0, 6.0])");
        assert_eq!(types(&db, "e"), before);

        // There and back within one transaction.
        let mut tx = db.begin_write().unwrap();
        tx.execute("MATCH (?n) WHERE ?n == E SET ?n.e = tensor([1.0, 1.0], FLOAT64)").unwrap();
        tx.execute("MATCH (?n) WHERE ?n == E SET ?n.e = tensor([2.0, 2.0])").unwrap();
        tx.commit().unwrap();
        check(&db);
        // Edges have their own stores.
        db.execute("MATCH (?a)-[?r :R]->(?b) SET ?r.e = tensor([1.0, 2.0])").unwrap();
        check(&db);
        drop(db);
        let db = Database::open(&dir).unwrap();
        check(&db);
        assert_eq!(value(&db, "E"), "tensor([2.0, 2.0], FLOAT32)");
        assert_eq!(value(&db, "D"), "tensor([6.0, 6.0, 6.0], FLOAT32)");
    }

    /// Tensors and other values can share a key, whichever comes first.
    #[test]
    fn tensors_mix_with_other_values() {
        let tmp = TempDir::new().unwrap();
        let qm = "A :T e:\"graph text\"\nB :T e:tensor([1.0, 0.0])\nC :T e:42\nD :T e:tensor([0.0, 1.0])\nE :T\nF :T e:tensor([5.0, 5.0])\nF e:\"last wins\"\n";
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        drop(import(&a, qm));
        {
            let db = Database::create(&b).unwrap();
            for q in [
                r#"INSERT (A :T {e: "graph text"})"#,
                "INSERT (B :T {e: tensor([1.0, 0.0])}), (C :T {e: 42}), (D :T {e: tensor([0.0, 1.0])}), (E :T)",
                "INSERT (F :T {e: tensor([5.0, 5.0])})",
                r#"MATCH (?n) WHERE ?n == F SET ?n.e = "last wins""#,
            ] {
                db.execute(q).unwrap();
            }
        }
        for dir in [a, b] {
            let db = Database::open(&dir).unwrap();
            check(&db);
            assert_eq!(value(&db, "B"), "tensor([1.0, 0.0], FLOAT32)");
            assert_eq!(value(&db, "C"), Value::Int(42).to_string());
            for (lit, n) in [("42", 1), (r#""graph text""#, 1), ("tensor([1.0, 0.0])", 1), ("tensor([5.0, 5.0])", 0)] {
                assert_eq!(rows(&db, &format!("MATCH (?n :T) WHERE ?n.e == {lit} RETURN ?n")).len(), n, "{lit}");
            }

            // Only tensors have a distance, in the scan and in the plain evaluation.
            for dir in ["ASC", "DESC"] {
                let q = format!("MATCH (?n :T) LET ?d = COSINE_DISTANCE(?n.e, tensor([1.0, 0.0])) ORDER BY ?d {dir} RETURN ?d, ?d IS NULL AS ?x");
                let all = rows(&db, &q);
                assert_eq!(all.iter().filter(|r| r.contains("Double")).count(), 2);
                for k in 1..=6 {
                    assert_eq!(rows(&db, &format!("{q} LIMIT {k}")), all[..k]);
                }
            }

            // Text indexes skip the tensors, before and after changes of type.
            db.execute(r#"CREATE BM25 INDEX "i" WITH { property: "e" }"#).unwrap();
            let hits = || rows(&db, r#"CALL BM25_SEARCH("i", "graph") YIELD ?object RETURN ?object"#).len();
            assert_eq!(hits(), 1);
            db.execute("MATCH (?n) WHERE ?n == A SET ?n.e = tensor([3.0, 4.0])").unwrap();
            db.execute(r#"MATCH (?n) WHERE ?n == B SET ?n.e = "graph one""#).unwrap();
            db.execute(r#"MATCH (?n) WHERE ?n == D SET ?n.e = "graph two""#).unwrap();
            assert_eq!(hits(), 2);
            check(&db);
            // B or D left a free slot behind.
            let slots = types(&db, "e");
            db.execute("INSERT (G :T {e: tensor([6.0, 8.0])})").unwrap();
            assert_eq!(types(&db, "e"), slots);
            check(&db);
        }
    }

    #[test]
    fn rolled_back_type_leaves_nothing_behind() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("g");
        let db = Database::create(&dir).unwrap();
        db.execute("INSERT (A :T {e: tensor([1.0, 2.0])})").unwrap();
        let key = db.catalog().get_key_id("e").id;
        let f32x3 = TensorType::new(TensorDType::F32, 3);
        let before = types(&db, "e");

        let mut tx = db.begin_write().unwrap();
        tx.execute("MATCH (?n) WHERE ?n == A SET ?n.e = tensor([1.0, 2.0, 3.0])").unwrap();
        assert!(tensor_vec_path(&dir, key, f32x3, false).exists());
        tx.rollback().unwrap();

        check(&db);
        assert_eq!(types(&db, "e"), before);
        assert_eq!(value(&db, "A"), "tensor([1.0, 2.0], FLOAT32)");
        assert!(!tensor_vec_path(&dir, key, f32x3, false).exists());
        assert!(!tensor_meta_path(&dir, key, f32x3, false).exists());

        db.execute("INSERT (B :T {e: tensor([4.0, 5.0], FLOAT64)})").unwrap();
        check(&db);
        assert_eq!(types(&db, "e")[1].0, "FLOAT64[2]");
        assert_eq!(value(&db, "B"), "tensor([4.0, 5.0], FLOAT64)");
    }

    #[test]
    fn hybrid_search_scores_the_dimension_of_the_query() {
        let tmp = TempDir::new().unwrap();
        let db = Database::create(tmp.path().join("g")).unwrap();
        db.execute(r#"INSERT (A :D {b: "graph db", e: tensor([1.0, 0.0])}), (B :D {b: "graph db", e: tensor([1.0, 0.0, 0.0])}), (C :D {b: "graph db", e: tensor([0.0, 1.0, 0.0])})"#).unwrap();
        db.execute(r#"CREATE BM25 INDEX "i" WITH { property: "b" }"#).unwrap();
        let search = |fusion: &str, t: &str| {
            db.query(&format!(
                r#"CALL HYBRID_SEARCH({{ sparse: {{ index: "i", query: "graph" }}, dense: {{ property: "e", query: {t} }}, fusion: "{fusion}" }}) YIELD ?object, ?score RETURN ?object == A AS ?a, ?object == B AS ?b ORDER BY ?score DESC"#
            ))
        };
        for fusion in ["rrf", "linear"] {
            // The text scores are equal, so the only vector of the query's dimension that
            // points the same way comes first, whatever the datatype of the query.
            for (t, column) in [
                ("tensor([1.0, 0.0])", 0),
                ("tensor([1.0, 0.0], FLOAT64)", 0),
                ("tensor([1.0, 0.0, 0.0])", 1),
                ("tensor([1.0, 0.0, 0.0], FLOAT64)", 1),
            ] {
                let res = search(fusion, t).unwrap();
                assert_eq!(res.len(), 3, "{fusion} {t}");
                assert_eq!(res.rows()[0].get(column), Some(&Value::Bool(true)), "{fusion} {t}");
            }
            let err = search(fusion, "tensor([1.0, 0.0, 0.0, 0.0])").unwrap_err().to_string();
            assert!(err.contains("FLOAT32[4]") && err.contains("(FLOAT32[2], FLOAT32[3])"), "{err}");
        }
    }

    /// Repeated properties in an import keep the last value, whatever the types.
    #[test]
    fn import_keeps_the_last_of_repeated_tensors() {
        let tmp = TempDir::new().unwrap();
        let qm = "A :T e:tensor([1.0, 2.0])\nA e:tensor([1.0, 2.0, 3.0])\nA e:tensor([9.0, 8.0])\nB :T e:tensor([1.0, 2.0])\nB e:tensor([4.0, 5.0, 6.0])\n";
        let db = import(&tmp.path().join("g"), qm);
        check(&db);
        assert_eq!(value(&db, "A"), "tensor([9.0, 8.0], FLOAT32)");
        assert_eq!(value(&db, "B"), "tensor([4.0, 5.0, 6.0], FLOAT32)");
    }

    fn set_version(dir: &Path, v: FormatVersion) {
        let mut f = std::fs::OpenOptions::new().write(true).open(dir.join("graph.db")).unwrap();
        f.seek(SeekFrom::Start(8)).unwrap();
        f.write_all(&[v.major, v.minor, v.patch]).unwrap();
    }

    /// A 1.0 file without tensors opens as is, and only becomes 1.1 when it stores one.
    #[test]
    fn older_file_is_upgraded_by_its_first_tensor() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("g");
        let old = FormatVersion::new(1, 0, 0);
        Database::create(&dir).unwrap().execute("INSERT (A :T {v: 1})").unwrap();
        set_version(&dir, old);
        let db = Database::open(&dir).unwrap();
        db.execute("INSERT (B :T {v: 2})").unwrap();
        assert_eq!(db.format_version(), old);

        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (C :T {e: tensor([3.0, 4.0, 5.0])})").unwrap();
        tx.rollback().unwrap();
        assert_eq!(db.format_version(), old);

        db.execute("INSERT (C :T {e: tensor([3.0, 4.0, 5.0])})").unwrap();
        assert_eq!(db.format_version(), FormatVersion::new(1, 1, 0));
        drop(db);
        let db = Database::open(&dir).unwrap();
        assert_eq!(db.format_version(), CURRENT_FORMAT_VERSION);
        check(&db);
        assert_eq!(value(&db, "C"), "tensor([3.0, 4.0, 5.0], FLOAT32)");
    }

    /// Records of format 1.0 have another layout: the file must be refused, not misread.
    #[test]
    fn tensors_in_the_old_format_are_refused() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("g");
        drop(import(&dir, "A :T e:tensor([1.0, 2.0])\n"));
        // Turn the catalog entry of `e` (type 5, key 0, FLOAT32[2], one node slot) into an old one.
        let path = dir.join("graph.db");
        let mut bytes = std::fs::read(&path).unwrap();
        let entry = [5, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0];
        let at: Vec<usize> =
            (0..4096 - entry.len()).filter(|&i| bytes[i..i + entry.len()] == entry).collect();
        assert_eq!(at.len(), 1);
        bytes[at[0]] = 4;
        std::fs::write(&path, &bytes).unwrap();
        set_version(&dir, FormatVersion::new(1, 0, 0));
        let before = std::fs::read(&path).unwrap();
        let err = Database::open(&dir).unwrap_err().to_string();
        assert!(err.contains("import its data again"), "{err}");
        assert!(std::fs::read(&path).unwrap() == before);
    }

    #[test]
    fn types_per_key_are_limited() {
        let mut types = TensorTypes::default();
        let f32x = |dim| TensorType::new(TensorDType::F32, dim);
        let f64x2 = TensorType::new(TensorDType::F64, 2);
        for i in 0..MAX_TENSOR_TYPES as u32 {
            types.find_or_add(7, f32x(2 + i)).unwrap();
        }
        let err = types.find_or_add(7, f64x2).unwrap_err();
        assert!(err.contains("at most 256") && err.contains("FLOAT64[2]"), "{err}");
        // Known types and other keys still work.
        assert!(types.find_or_add(7, f32x(257)).is_ok());
        assert!(types.find_or_add(8, f64x2).is_ok());
        assert_eq!(types.of_key(7).count(), MAX_TENSOR_TYPES);
        assert_eq!(types.of_key(8).count(), 1);
    }

    /// The record holds the type itself, up to the largest dimension.
    #[test]
    fn records_hold_the_tensor_type() {
        for (dtype, tag) in [(TensorDType::F32, 0x20), (TensorDType::F64, 0x21)] {
            for dim in [2, 3, 256, 257, 65_536] {
                let ty = TensorType::new(dtype, dim);
                let rec = Value::encode_tensor(ty, 0xAABB_CCDD, 7);
                assert_eq!(Value::decode_tensor_record(&rec), Some((ty, 7)));
                let d = ((dim - 1) as u16).to_be_bytes();
                assert_eq!(rec.as_bytes()[..], [tag, d[0], d[1], 0xAA, 0xBB, 0, 0, 0, 7]);
            }
        }
        let tmp = TempDir::new().unwrap();
        let db = Database::create(tmp.path().join("g")).unwrap();
        db.execute(&format!("INSERT (A :T {{e: tensor({:?})}})", vec![1.0; 65_536])).unwrap();
        check(&db);
        assert_eq!(types(&db, "e"), [("FLOAT32[65536]".to_string(), 1, 0)]);
    }

    /// Enough types for the catalog entries to span several pages.
    #[test]
    fn many_types_survive_reopening() {
        let tmp = TempDir::new().unwrap();
        let lit = |d: usize| format!("tensor({:?})", vec![1.0; d]);
        let qm: String = (2..258).map(|d| format!("N{d} :T e:{}\n", lit(d))).collect();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        drop(import(&a, &qm));
        {
            let db = Database::create(&b).unwrap();
            let parts: Vec<String> = (2..258).map(|d| format!("(N{d} :T {{e: {}}})", lit(d))).collect();
            db.execute(&format!("INSERT {}", parts.join(", "))).unwrap();
            assert!(db.execute(&format!("INSERT (X :T {{e: {}}})", lit(300))).is_err());
        }
        for dir in [a, b] {
            let db = Database::open(&dir).unwrap();
            check(&db);
            assert_eq!(types(&db, "e").len(), 256);
            let q = format!("MATCH (?n :T) WHERE ?n.e == {} RETURN ?n", lit(257));
            assert_eq!(rows(&db, &q).len(), 1);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Embedding-sized tensors: correct distances, stable files, and scans that use several threads
// ---------------------------------------------------------------------------------------------
mod embedding_sized {
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::Path;

    use hupaludb::catalog::tensor::{DistanceMetric, eval_tensor_distance};
    use hupaludb::catalog::{Tensor, TensorDType, TensorType};
    use hupaludb::storage::{tensor_meta_path, tensor_vec_path};
    use hupaludb::{Database, DatabaseConfig, ImportConfig, Params, QueryResult, Value};
    use tempfile::TempDir;

    const DIM: usize = 768;
    const METRICS: [DistanceMetric; 5] = [
        DistanceMetric::Cosine,
        DistanceMetric::CosineSimilarity,
        DistanceMetric::Euclidean,
        DistanceMetric::Manhattan,
        DistanceMetric::DotProduct,
    ];

    struct Rng(u64);

    impl Rng {
        /// Uniform in `[-1, 1)`.
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
        }

        fn vector(&mut self, dim: usize, scale: f64) -> Vec<f64> {
            (0..dim).map(|_| self.next() * scale).collect()
        }
    }

    fn tensor(dtype: TensorDType, v: &[f64]) -> Value {
        match dtype {
            TensorDType::F32 => Value::Tensor(Tensor::F32(v.iter().map(|&x| x as f32).collect())),
            TensorDType::F64 => Value::Tensor(Tensor::F64(v.into())),
        }
    }

    fn params<const N: usize>(values: [(&str, Value); N]) -> Params {
        let mut params = Params::new();
        for (name, value) in values {
            params.insert(name, value);
        }
        params
    }

    /// The elements of `t`, exactly, as `f64`.
    fn elements(t: &Value) -> Vec<f64> {
        match t {
            Value::Tensor(Tensor::F32(v)) => v.iter().map(|&x| f64::from(x)).collect(),
            Value::Tensor(Tensor::F64(v)) => v.to_vec(),
            other => panic!("not a tensor: {other:?}"),
        }
    }

    /// The textbook definition of each metric, and the size of the terms it adds up, which
    /// bounds the rounding error.
    fn reference(metric: DistanceMetric, a: &Value, b: &Value) -> (f64, f64) {
        let (a, b) = (elements(a), elements(b));
        let (mut dot, mut abs_dot, mut aa, mut bb, mut l1, mut l2) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for (x, y) in a.iter().zip(&b) {
            dot += x * y;
            abs_dot += (x * y).abs();
            aa += x * x;
            bb += y * y;
            l1 += (x - y).abs();
            l2 += (x - y) * (x - y);
        }
        let similarity = dot / (aa.sqrt() * bb.sqrt());
        match metric {
            DistanceMetric::Cosine => (1.0 - similarity, 1.0),
            DistanceMetric::CosineSimilarity => (similarity, 1.0),
            DistanceMetric::Euclidean => (l2.sqrt(), l2.sqrt()),
            DistanceMetric::Manhattan => (l1, l1),
            DistanceMetric::DotProduct => (dot, abs_dot),
        }
    }

    #[test]
    fn distances_match_their_definition() {
        use TensorDType::{F32, F64};
        let mut rng = Rng(11);
        for dim in [2, 7, 8, 9, 15, 16, 17, DIM, 1536] {
            for (x, y) in [(F32, F32), (F32, F64), (F64, F32), (F64, F64)] {
                // Squares of the large values overflow in `f32`, and those of the small ones
                // underflow.
                for scale in [1e-30, 1.0, 1e30] {
                    let a = tensor(x, &rng.vector(dim, scale));
                    let b = tensor(y, &rng.vector(dim, scale));
                    for metric in METRICS {
                        let (expected, size) = reference(metric, &a, &b);
                        let Value::Double(got) = eval_tensor_distance(metric, &a, &b) else {
                            panic!("{metric} {x} {y} dim {dim} scale {scale}: no score");
                        };
                        assert!(
                            (got - expected).abs() <= 1e-12 * size,
                            "{metric} {x} {y} dim {dim} scale {scale}: {got}, expected {expected}"
                        );
                    }
                }
            }
        }
    }

    /// The files and hashes are the ones that databases written before already have. The hashes
    /// come from commit 7ddb6fa: with other ones, `==` would not find the tensors in them.
    #[test]
    fn stored_bytes_and_hashes_do_not_change() {
        let long: Vec<f64> = (0..DIM as u32)
            .map(|i| if i % 10 == 3 { -0.0 } else { (f64::from(i * 37 % 101) - 50.0) / 7.0 })
            .collect();
        let tmp = TempDir::new().unwrap();
        for (n, (dtype, v, hash)) in [
            (TensorDType::F32, long.clone(), 0x0505_4842),
            (TensorDType::F64, long, 0x142e_5eb5),
            (TensorDType::F32, vec![1.0, -2.5, 0.1], 0x84ea_6f85),
            (TensorDType::F64, vec![1.0, -2.5, 0.1], 0xbc33_197a),
        ]
        .into_iter()
        .enumerate()
        {
            let value = tensor(dtype, &v);
            assert_eq!(value.as_tensor().unwrap().as_slice().hash32(), hash, "{dtype} {}", v.len());
            // `-0.0` is stored as `0.0`.
            let bytes: Vec<u8> = match dtype {
                TensorDType::F32 => v.iter().flat_map(|&x| (x as f32 + 0.0).to_le_bytes()).collect(),
                TensorDType::F64 => v.iter().flat_map(|&x| (x + 0.0).to_le_bytes()).collect(),
            };
            let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt();

            for kind in ["insert", "import"] {
                let dir = tmp.path().join(format!("{kind}{n}"));
                let params = params([("e", value.clone())]);
                let db = if kind == "insert" {
                    let db = Database::create(&dir).unwrap();
                    db.execute_with_params("INSERT (A :T {e: $e})", &params).unwrap();
                    db
                } else {
                    let qm = format!("A :T e:{value}\n");
                    let config = DatabaseConfig::default();
                    Database::import_from_str(&qm, &dir, ImportConfig::default(), config).unwrap().0
                };
                let key = db.catalog().get_key_id("e").id;
                let found = db
                    .query_with_params("MATCH (?n :T) WHERE ?n.e == $e RETURN ?n.e AS ?e", &params)
                    .unwrap();
                assert_eq!(found.rows()[0].get(0), Some(&value), "{kind} {dtype}");
                drop(db);

                let ty = TensorType::new(dtype, v.len() as u32);
                let vec_file = std::fs::read(tensor_vec_path(&dir, key, ty, false)).unwrap();
                assert!(vec_file == bytes, "{kind} {dtype}: other bytes in .vec");
                let meta = std::fs::read(tensor_meta_path(&dir, key, ty, false)).unwrap();
                assert_eq!((meta.len(), meta[6]), (16, 1));
                let stored = f64::from_le_bytes(meta[8..16].try_into().unwrap());
                assert!((stored - norm).abs() < 1e-6 * norm, "{kind} {dtype}: norm {stored}, {norm}");
            }
        }
    }

    fn create(dir: &Path) -> Database {
        Database::create(dir).unwrap()
    }

    fn insert_params(i: usize, e: Option<Value>) -> Params {
        let mut params = params([("i", Value::Int(i as i64))]);
        if let Some(e) = e {
            params.insert("e", e);
        }
        params
    }

    /// `LIMIT` switches to the top-k scan, which must return the first rows of the same query
    /// without it, except that nodes with the same score can come in any order. The labels lead to a scan without filter (none), a filtered scan (`:Common`)
    /// and lookups of single nodes (`:Rare`).
    #[test]
    fn top_k_matches_the_query_without_limit() {
        let tmp = TempDir::new().unwrap();
        let db = create(&tmp.path().join("g"));
        let mut rng = Rng(5);
        let duplicate = rng.vector(DIM, 1.0);
        let mut tx = db.begin_write().unwrap();
        for i in 0..3200 {
            let e = match i % 16 {
                0 => None,
                1 => Some(Value::string("not a tensor")),
                2 => Some(tensor(TensorDType::F32, &rng.vector(DIM / 2, 1.0))),
                3 | 4 => Some(tensor(TensorDType::F64, &rng.vector(DIM, 1.0))),
                5 if i % 3 == 0 => Some(tensor(TensorDType::F32, &duplicate)),
                6 if i % 3 == 0 => Some(tensor(TensorDType::F32, &[0.0; DIM])),
                _ => Some(tensor(TensorDType::F32, &rng.vector(DIM, 1.0))),
            };
            let mut labels = String::new();
            if i % 2 == 0 || i % 5 == 0 {
                labels += ":Common";
            }
            if i % 37 == 0 {
                labels += " :Rare";
            }
            let e_prop = if e.is_some() { ", e: $e" } else { "" };
            tx.execute_with_params(
                &format!("INSERT ({labels} {{i: $i{e_prop}}})"),
                &insert_params(i, e),
            )
            .unwrap();
        }
        tx.commit().unwrap();

        let values = |r: QueryResult| -> Vec<Vec<Value>> {
            r.rows().iter().map(|row| row.values().to_vec()).collect()
        };
        for dtype in [TensorDType::F32, TensorDType::F64] {
            let params = params([("q", tensor(dtype, &rng.vector(DIM, 1.0)))]);
            for metric in [DistanceMetric::Cosine, DistanceMetric::Euclidean, DistanceMetric::DotProduct] {
                for (label, nodes) in [("", 3200), (":Common", 1920), (":Rare", 87)] {
                    for order in ["ASC", "DESC"] {
                        let q = format!(
                            "MATCH (?n {label}) LET ?d = {metric}(?n.e, $q) ORDER BY ?d {order} RETURN ?n.i AS ?i, ?d"
                        );
                        let all = values(db.query_with_params(&q, &params).unwrap());
                        assert_eq!(all.len(), nodes, "{q}");
                        let score_of: HashMap<Value, Value> =
                            all.iter().map(|r| (r[0].clone(), r[1].clone())).collect();
                        assert!(all.iter().any(|r| r[1] == Value::Null), "{q}");
                        assert!(all.iter().any(|r| r[1] != Value::Null), "{q}");
                        for (offset, k) in [(0, 1), (0, 10), (5, 1000)] {
                            let top = format!("{q} LIMIT {k} OFFSET {offset}");
                            let plan = db.explain_with_params(&top, &params, false).unwrap();
                            assert!(format!("{plan:?}").contains("TensorTopKScan"), "{top}");
                            let got = values(db.query_with_params(&top, &params).unwrap());
                            let want = &all[offset.min(nodes)..(offset + k).min(nodes)];
                            let scores = |rows: &[Vec<Value>]| -> Vec<Value> {
                                rows.iter().map(|r| r[1].clone()).collect()
                            };
                            assert!(scores(&got) == scores(want), "{top} ({dtype} query)");
                            let mut seen = HashSet::new();
                            for row in &got {
                                assert!(score_of[&row[0]] == row[1] && seen.insert(&row[0]), "{top}: {row:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// A scan with several threads sees the changes of its own open transaction, and none of
    /// them after a rollback.
    #[test]
    fn scans_in_a_transaction_see_its_changes() {
        type Model = BTreeMap<i64, Value>;

        /// The nearest nodes must be the ones of `model`, whose values are compared one by one.
        fn check(model: &Model, queries: &[Value], run: &dyn Fn(&str, &Params) -> QueryResult) {
            let q = "MATCH (?n :T) LET ?d = EUCLIDEAN_DISTANCE(?n.e, $q) ORDER BY ?d DESC RETURN ?n.i AS ?i, ?d LIMIT 25";
            for query in queries {
                let got = run(q, &params([("q", query.clone())]));
                let mut want: Vec<(f64, i64)> = model
                    .iter()
                    .map(|(&i, e)| (reference(DistanceMetric::Euclidean, e, query).0, i))
                    .collect();
                want.sort_by(|a, b| b.0.total_cmp(&a.0));
                assert_eq!(got.len(), 25);
                for (row, (distance, i)) in got.rows().iter().zip(want) {
                    assert_eq!(row.get(0), Some(&Value::Int(i)));
                    let Some(&Value::Double(d)) = row.get(1) else { panic!("{row:?}") };
                    assert!((d - distance).abs() < 1e-9, "{d} {distance}");
                }
            }
        }

        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("g");
        let db = create(&dir);
        let mut rng = Rng(21);
        let mut model = Model::new();
        let mut tx = db.begin_write().unwrap();
        for i in 0..2700 {
            let e = tensor(TensorDType::F32, &rng.vector(DIM, 1.0));
            tx.execute_with_params("INSERT (:T {i: $i, e: $e})", &insert_params(i, Some(e.clone()))).unwrap();
            model.insert(i as i64, e);
        }
        tx.commit().unwrap();
        // Leave free slots behind for the next transaction to reuse.
        db.execute("MATCH (?n :T) WHERE ?n.i < 100 DETACH DELETE ?n").unwrap();
        model.retain(|&i, _| i >= 100);

        // Larger vectors are farther away, so the changes below dominate the results.
        let queries = [tensor(TensorDType::F32, &rng.vector(DIM, 0.1)), tensor(TensorDType::F64, &rng.vector(DIM, 0.1))];
        check(&model, &queries, &|q, p| db.query_with_params(q, p).unwrap());

        let before = model.clone();
        for commit in [false, true] {
            let mut tx = db.begin_write().unwrap();
            model = before.clone();
            // New nodes: the first 100 go to free slots, the others to the end of the file.
            for i in 3000..3200 {
                let e = tensor(TensorDType::F32, &rng.vector(DIM, if i % 20 == 0 { 2.0 } else { 1.0 }));
                tx.execute_with_params("INSERT (:T {i: $i, e: $e})", &insert_params(i, Some(e.clone()))).unwrap();
                model.insert(i as i64, e);
            }
            for i in (150..2700).step_by(250) {
                let e = tensor(TensorDType::F32, &rng.vector(DIM, 3.0));
                tx.execute_with_params("MATCH (?n :T) WHERE ?n.i == $i SET ?n.e = $e", &insert_params(i, Some(e.clone()))).unwrap();
                model.insert(i as i64, e);
            }
            check(&model, &queries, &|q, p| tx.query_with_params(q, p).unwrap());
            // Delete some of the nearest results, new and old.
            for i in [3000, 3040, 3180, 150, 400, 1650] {
                tx.execute_with_params("MATCH (?n :T) WHERE ?n.i == $i DETACH DELETE ?n", &insert_params(i, None)).unwrap();
                model.remove(&(i as i64));
            }
            check(&model, &queries, &|q, p| tx.query_with_params(q, p).unwrap());

            if commit {
                tx.commit().unwrap();
            } else {
                tx.rollback().unwrap();
                model = before.clone();
            }
            check(&model, &queries, &|q, p| db.query_with_params(q, p).unwrap());
            assert_eq!(db.check_integrity().unwrap(), Vec::<String>::new());
        }
        drop(db);
        let db = Database::open(&dir).unwrap();
        check(&model, &queries, &|q, p| db.query_with_params(q, p).unwrap());
    }
}
