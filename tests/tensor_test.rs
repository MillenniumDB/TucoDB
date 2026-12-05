use std::sync::Arc;

use tempfile::TempDir;

use rust_db::catalog::{BulkImporter, ImportConfig, MAX_TENSOR_DIM, TensorDType, parse_tensor_f32};
use rust_db::storage::{MAIN_DB_FILENAME, tensor_meta_path, tensor_vec_path};
use rust_db::{Database, DatabaseConfig, DatabaseError, Params, Value};

#[test]
fn test_graph_folder_layout_and_bulk_import_tensors() {
    let tmp = TempDir::new().unwrap();
    let graph_dir = tmp.path().join("articles_graph");

    let qm = r#"
art101811 :AcademicArticle title:"Seed Paper" embedding:tensorFloat("[1.0, 0.0, 0.0, 0.0]") coords:tensorDouble("[1.0, 2.0, 3.0]")
art101812 :AcademicArticle title:"Very Close" embedding:tensorFloat("[0.98, 0.2, 0.0, 0.0]") coords:tensorDouble("[1.0, 2.5, 3.0]")
art101813 :AcademicArticle title:"Orthogonal" embedding:tensorFloat("[0.0, 1.0, 0.0, 0.0]") coords:tensorDouble("[4.0, 2.0, 3.0]")
art101814 :AcademicArticle title:"Opposite" embedding:tensorFloat("[-1.0, 0.0, 0.0, 0.0]") coords:tensorDouble("[-1.0, -2.0, -3.0]")
art101815 :AcademicArticle title:"Zero Vec" embedding:tensorFloat("[0.0, 0.0, 0.0, 0.0]")
author1 :Author name:"Ada"
art101811->art101812 :CITES embedding:tensorFloat("[1.0, 0.0, 0.0, 0.0]")
art101811->art101813 :CITES embedding:tensorFloat("[0.0, 1.0, 0.0, 0.0]")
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
    assert!(tensor_vec_path(&graph_dir, emb_kid.id, false).is_file());
    assert!(tensor_meta_path(&graph_dir, emb_kid.id, false).is_file());
    assert!(tensor_vec_path(&graph_dir, emb_kid.id, true).is_file());
    assert!(tensor_meta_path(&graph_dir, emb_kid.id, true).is_file());
    assert!(tensor_vec_path(&graph_dir, coords_kid.id, false).is_file());
    // Edge files for `coords` should NOT be created because edges don't use `coords`
    assert!(!tensor_vec_path(&graph_dir, coords_kid.id, true).exists());

    let meta = db.catalog().get_tensor_key_meta(emb_kid).unwrap();
    assert_eq!(meta.dtype, TensorDType::F32);
    assert_eq!(meta.dim, 4);
    assert_eq!(meta.node_slot_count, 5);
    assert_eq!(meta.edge_slot_count, 2);

    // Run the exact user similarity query
    let mql = r#"
LET ?fixedArticle = art101811
MATCH (?similarArticle :AcademicArticle)
LET ?distance = COSINE_DISTANCE(?fixedArticle.embedding, ?similarArticle.embedding)
ORDER BY ?distance
RETURN ?similarArticle, ?distance
LIMIT 3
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
    assert_eq!(res.len(), 3);
    let names: Vec<String> = res
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::Node(nid) => db.node_name(*nid).unwrap().unwrap().to_string(),
            other => panic!("Expected node, got {:?}", other),
        })
        .collect();
    assert_eq!(names, vec!["art101811", "art101812", "art101813"]);

    // Distances: 0.0, ~0.02, 1.0
    let d0 = match res.rows()[0].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    let d1 = match res.rows()[1].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    let d2 = match res.rows()[2].get(1).unwrap() {
        Value::Double(v) => *v,
        other => panic!("Expected double, got {:?}", other),
    };
    assert!(d0.abs() < 1e-12);
    assert!(d1 > 0.0 && d1 < 0.05);
    assert!((d2 - 1.0).abs() < 1e-12);

    // Test all 4 metrics on tensorDouble
    let res_metrics = db
        .query(
            r#"
MATCH (?a :AcademicArticle)
WHERE ?a == art101812
RETURN
  EUCLIDEAN_DISTANCE(?a.coords, tensorDouble("[1.0, 2.0, 3.0]")) AS ?euc,
  MANHATTAN_DISTANCE(?a.coords, tensorDouble("[1.0, 2.0, 3.0]")) AS ?man,
  DOT_PRODUCT(?a.coords, tensorDouble("[1.0, 2.0, 3.0]")) AS ?dot
"#,
        )
        .unwrap();
    assert_eq!(res_metrics.len(), 1);
    assert_eq!(res_metrics.rows()[0].get(0), Some(&Value::Double(0.5)));
    assert_eq!(res_metrics.rows()[0].get(1), Some(&Value::Double(0.5)));
    assert_eq!(res_metrics.rows()[0].get(2), Some(&Value::Double(15.0)));

    // Exact equality lookup (inline pattern and WHERE clause, including -0.0 canonicalization)
    let exact_inline = db
        .query(r#"MATCH (?a :AcademicArticle {embedding: tensorFloat("[-1.0, -0.0, 0.0, 0.0]")}) RETURN ?a.title AS ?t"#)
        .unwrap();
    assert_eq!(exact_inline.len(), 1);
    assert_eq!(exact_inline.rows()[0].get(0), Some(&Value::from("Opposite")));

    let exact_where = db
        .query(r#"MATCH (?a :AcademicArticle) WHERE ?a.embedding == tensorFloat("[0.0, 1.0, 0.0, 0.0]") RETURN ?a.title AS ?t"#)
        .unwrap();
    assert_eq!(exact_where.len(), 1);
    assert_eq!(exact_where.rows()[0].get(0), Some(&Value::from("Orthogonal")));

    // Edge tensor distance & exact edge lookup
    let edge_res = db
        .query(
            r#"
MATCH (art101811)-[?e :CITES]->(?to)
LET ?d = COSINE_DISTANCE(?e.embedding, tensorFloat("[1.0, 0.0, 0.0, 0.0]"))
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
  COSINE_DISTANCE(?a.embedding, tensorFloat("[1.0, 0.0, 0.0, 0.0]")) AS ?cos,
  EUCLIDEAN_DISTANCE(?a.embedding, tensorFloat("[1.0, 0.0, 0.0, 0.0]")) AS ?euc
"#,
        )
        .unwrap();
    assert_eq!(zero_res.len(), 1);
    assert_eq!(zero_res.rows()[0].get(0), Some(&Value::Null));
    assert_eq!(zero_res.rows()[0].get(1), Some(&Value::Double(1.0)));
}

#[test]
fn test_strict_tensor_schema_enforcement_import_and_crud() {
    let tmp = TempDir::new().unwrap();

    // 1. Bulk import rejects mixing f32 & f64 under same key
    let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
    let err = imp
        .import_from_str(
            "N1 :A emb:tensorFloat(\"[1.0, 2.0]\")\nN2 :A emb:tensorDouble(\"[1.0, 2.0]\")\n",
            tmp.path().join("bad_mix_dtype"),
        )
        .unwrap_err();
    assert!(matches!(err, DatabaseError::SchemaError(_)));

    // 2. Bulk import rejects mismatched dimension across node and edge
    let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
    let err = imp
        .import_from_str(
            "N1 :A emb:tensorFloat(\"[1.0, 2.0, 3.0]\")\nN2 :A\nN1->N2 :R emb:tensorFloat(\"[1.0, 2.0]\")\n",
            tmp.path().join("bad_dim"),
        )
        .unwrap_err();
    assert!(matches!(err, DatabaseError::SchemaError(_)));

    // 3. Bulk import rejects mixing tensor and non-tensor under same key
    let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
    let err = imp
        .import_from_str(
            "N1 :A emb:\"hello\"\nN2 :A emb:tensorFloat(\"[1.0, 2.0]\")\n",
            tmp.path().join("bad_str_then_tensor"),
        )
        .unwrap_err();
    assert!(matches!(err, DatabaseError::SchemaError(_)));

    let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
    let err = imp
        .import_from_str(
            "N1 :A emb:tensorFloat(\"[1.0, 2.0]\")\nN2 :A emb:42\n",
            tmp.path().join("bad_tensor_then_int"),
        )
        .unwrap_err();
    assert!(matches!(err, DatabaseError::SchemaError(_)));

    // 4. Bulk import rejects NaN, Inf, dim < 2
    for bad in [
        "N1 :A emb:tensorFloat(\"[1.0, NaN]\")\n",
        "N1 :A emb:tensorFloat(\"[1.0, inf]\")\n",
        "N1 :A emb:tensorDouble(\"[1.0]\")\n",
    ] {
        let mut imp = BulkImporter::new(ImportConfig::default()).unwrap();
        let err = imp
            .import_from_str(bad, tmp.path().join("bad_val"))
            .unwrap_err();
        assert!(matches!(err, DatabaseError::SchemaError(_)));
    }

    // 5. Runtime CRUD enforces the exact same rules
    let db_dir = tmp.path().join("crud_schema");
    let db = Database::create(&db_dir).unwrap();
    db.execute(r#"INSERT (N1 :Doc {emb: tensorFloat("[1.0, 2.0, 3.0]"), tag: "ml"})"#)
        .unwrap();

    // Wrong dtype
    assert!(db
        .execute(r#"INSERT (N2 :Doc {emb: tensorDouble("[1.0, 2.0, 3.0]")})"#)
        .is_err());
    // Wrong dim
    assert!(db
        .execute(r#"INSERT (N2 :Doc {emb: tensorFloat("[1.0, 2.0]")})"#)
        .is_err());
    // Non-tensor on tensor key
    assert!(db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.emb = "oops""#)
        .is_err());
    // Tensor on existing non-tensor key
    assert!(db
        .execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.tag = tensorFloat("[1.0, 2.0]")"#)
        .is_err());
    // Non-finite via programmatic Params
    let mut params = Params::new();
    params.insert("bad", Value::TensorF32(Arc::from(vec![1.0, f32::NAN, 3.0])));
    assert!(db
        .execute_with_params("MATCH (?n) WHERE ?n == N1 SET ?n.emb = $bad", &params)
        .is_err());

    // Original committed value must remain completely intact after all rejected updates!
    let res = db.query("MATCH (?n) WHERE ?n == N1 RETURN ?n.emb AS ?e").unwrap();
    assert_eq!(
        res.rows()[0].get(0),
        Some(&Value::TensorF32(parse_tensor_f32("[1.0, 2.0, 3.0]").unwrap()))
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
                (N1 :Item {emb: tensorFloat("[1.0, 0.0, 0.0]")}),
                (N2 :Item {emb: tensorFloat("[0.0, 1.0, 0.0]")})"#,
        )
        .unwrap();

        // Update + insert inside a transaction, then ROLLBACK
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"MATCH (?n) WHERE ?n == N1 SET ?n.emb = tensorFloat("[0.0, 0.0, 1.0]")"#)
                .unwrap();
            tx.execute(r#"INSERT (N3 :Item {emb: tensorFloat("[1.0, 1.0, 1.0]")})"#)
                .unwrap();
            // Read-your-own-writes inside tx
            let inside = tx
                .query(
                    r#"
MATCH (?n :Item)
LET ?d = COSINE_DISTANCE(?n.emb, tensorFloat("[0.0, 0.0, 1.0]"))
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
            Some(&Value::TensorF32(parse_tensor_f32("[1.0, 0.0, 0.0]").unwrap()))
        );

        // Delete N2, commit, then insert N4 -> must reuse freed slot without growing slot_count!
        db.execute(r#"MATCH (?n) WHERE ?n == N2 DELETE ?n"#).unwrap();
        let kid = db.catalog().get_key_id("emb");
        let slots_after_delete = db.catalog().get_tensor_key_meta(kid).unwrap().node_slot_count;
        assert_eq!(slots_after_delete, 2);

        db.execute(r#"INSERT (N4 :Item {emb: tensorFloat("[0.0, 0.0, 1.0]")})"#)
            .unwrap();
        let slots_after_reuse = db.catalog().get_tensor_key_meta(kid).unwrap().node_slot_count;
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
LET ?d = COSINE_DISTANCE(?n.emb, tensorFloat("[0.0, 0.0, 1.0]"))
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
    params.insert("va", Value::TensorF32(Arc::from(v3072_a)));
    params.insert("vb", Value::TensorF32(Arc::from(v3072_b)));
    params.insert("vmax", Value::TensorF64(Arc::from(v65536)));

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
            "V{} :Vec emb:tensorFloat(\"[{:.6}, {:.6}, 0.0, 0.0]\")\n",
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
