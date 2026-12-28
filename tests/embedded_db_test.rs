use std::sync::Arc;
use std::sync::atomic::Ordering;

use tempfile::{NamedTempFile, TempDir};

use tucodb::{
    DEFAULT_EMBEDDED_BUFFER_POOL_BYTES, Database, DatabaseConfig, DatabaseError, Decimal,
    ImportConfig, IndexKind, IndexTarget, NodeName, OwnedWriteTransaction, Params, ResolvedValue,
    RowStream, SchemaSummary, SecondaryIndexMeta, Tensor, TensorDType, Value, ValueResolver,
};

fn assert_send_sync<T: Send + Sync>() {}
fn assert_send<T: Send>() {}

#[test]
fn test_embedded_types_are_ffi_thread_safe() {
    assert_send_sync::<Database>();
    assert_send_sync::<SchemaSummary>();
    assert_send_sync::<ResolvedValue>();
    assert_send::<RowStream>();
    assert_send::<OwnedWriteTransaction>();
}

#[test]
fn test_sortable_numeric_value_encoding_and_btree_order() {
    // 1. i64 ordering across MIN, negatives, zero, positives, MAX
    let ints = [i64::MIN, -1_000_000, -42, -1, 0, 1, 42, 1_000_000, i64::MAX];
    let int_records: Vec<_> = ints
        .iter()
        .map(|&v| {
            let rec = Value::Int(v)
                .to_record(|_| unreachable!("i64 is inline"))
                .unwrap();
            let decoded = Value::from_record(&rec, |_| unreachable!()).unwrap();
            assert_eq!(decoded, Value::Int(v));
            rec
        })
        .collect();
    for pair in int_records.windows(2) {
        assert!(
            pair[0] < pair[1],
            "Expected {:?} < {:?}",
            pair[0].as_bytes(),
            pair[1].as_bytes()
        );
    }

    // 2. f64 ordering across -inf, negatives, -0.0/0.0 canonicalization, positives, +inf
    let neg_zero = Value::Double(-0.0).to_record(|_| unreachable!()).unwrap();
    let pos_zero = Value::Double(0.0).to_record(|_| unreachable!()).unwrap();
    assert_eq!(
        neg_zero, pos_zero,
        "-0.0 and +0.0 must map to the exact same B+Tree key"
    );

    let floats = [
        f64::NEG_INFINITY,
        -1e100,
        -10.5,
        -1.0,
        -1e-12,
        0.0,
        1e-12,
        1.0,
        10.5,
        1e100,
        f64::INFINITY,
    ];
    let float_records: Vec<_> = floats
        .iter()
        .map(|&v| {
            let rec = Value::Double(v)
                .to_record(|_| unreachable!("f64 is inline"))
                .unwrap();
            let decoded = Value::from_record(&rec, |_| unreachable!()).unwrap();
            assert_eq!(decoded, Value::Double(v));
            rec
        })
        .collect();
    for pair in float_records.windows(2) {
        assert!(
            pair[0] < pair[1],
            "Expected {:?} < {:?}",
            pair[0].as_bytes(),
            pair[1].as_bytes()
        );
    }

    // 3. Decimal ordering
    let decimals = [i64::MIN, -500, -1, 0, 1, 500, i64::MAX];
    let dec_records: Vec<_> = decimals
        .iter()
        .map(|&v| {
            let rec = Value::Decimal(Decimal(v))
                .to_record(|_| unreachable!())
                .unwrap();
            let decoded = Value::from_record(&rec, |_| unreachable!()).unwrap();
            assert_eq!(decoded, Value::Decimal(Decimal(v)));
            rec
        })
        .collect();
    for pair in dec_records.windows(2) {
        assert!(pair[0] < pair[1]);
    }

    // 4. End-to-end bulk import + B+Tree KeyValueNode scan yields sorted negative-to-positive order
    let qm = r#"
        N1 :Item temp:-100 score:-2.5
        N2 :Item temp:0 score:0.0
        N3 :Item temp:50 score:1.5
        N4 :Item temp:-1 score:-0.25
        N5 :Item temp:100 score:99.5
    "#;
    let dir = TempDir::new().unwrap();
    let (db, _) = Database::import_from_str(
        qm,
        dir.path().join("num.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let catalog = db.catalog();
    let temp_key = catalog.get_key_id("temp");
    let mut min_kvn = [0u8; 19];
    min_kvn[0..4].copy_from_slice(&temp_key.to_4_bytes());
    let mut max_kvn = [0xFFu8; 19];
    max_kvn[0..4].copy_from_slice(&temp_key.to_4_bytes());

    let temps: Vec<i64> = catalog
        .key_value_node
        .get_range(&tucodb::Record::new(min_kvn), &tucodb::Record::new(max_kvn))
        .unwrap()
        .map(|r| {
            let rec = r.unwrap();
            let val_rec = tucodb::Record::<9>::from_slice(&rec[4..13]);
            match Value::from_record(&val_rec, |off| catalog.get_ext_bytes(off)).unwrap() {
                Value::Int(i) => i,
                other => panic!("Expected Int, got {:?}", other),
            }
        })
        .collect();
    assert_eq!(temps, vec![-100, -1, 0, 50, 100]);

    let score_key = catalog.get_key_id("score");
    let mut min_score = [0u8; 19];
    min_score[0..4].copy_from_slice(&score_key.to_4_bytes());
    let mut max_score = [0xFFu8; 19];
    max_score[0..4].copy_from_slice(&score_key.to_4_bytes());

    let scores: Vec<f64> = catalog
        .key_value_node
        .get_range(
            &tucodb::Record::new(min_score),
            &tucodb::Record::new(max_score),
        )
        .unwrap()
        .map(|r| {
            let rec = r.unwrap();
            let val_rec = tucodb::Record::<9>::from_slice(&rec[4..13]);
            match Value::from_record(&val_rec, |off| catalog.get_ext_bytes(off)).unwrap() {
                Value::Double(d) => d,
                other => panic!("Expected Double, got {:?}", other),
            }
        })
        .collect();
    assert_eq!(scores, vec![-2.5, -0.25, 0.0, 1.5, 99.5]);
}

#[test]
fn test_secondary_index_registry_persistence_and_continuation_pages() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("sec_idx.db");

    {
        let db =
            Database::create_with_config(&path, DatabaseConfig::default().with_buffer_pool_mb(4))
                .unwrap();

        let idx1 = db
            .register_secondary_index(
                SecondaryIndexMeta::new(
                    "docs_bm25",
                    IndexKind::Bm25,
                    IndexTarget::NodeProperty,
                    "body",
                )
                .with_root_page(42)
                .with_aux_page(43)
                .with_config(b"k1=1.2;b=0.75".to_vec()),
            )
            .unwrap();
        assert_eq!(idx1.id, 1);

        let idx2 = db
            .register_secondary_index(
                SecondaryIndexMeta::new(
                    "docs_trie",
                    IndexKind::TextTrie,
                    IndexTarget::NodeProperty,
                    "title",
                )
                .with_root_page(100),
            )
            .unwrap();
        assert_eq!(idx2.id, 2);

        // Duplicate name must fail cleanly
        let dup = db.register_secondary_index(SecondaryIndexMeta::new(
            "docs_bm25",
            IndexKind::Bm25,
            IndexTarget::NodeProperty,
            "body",
        ));
        assert!(matches!(dup, Err(DatabaseError::DuplicateIndex(ref n)) if n == "docs_bm25"));

        // Register enough entries with config blobs to force continuation pages (> 4 KB)
        for i in 0..40 {
            db.register_secondary_index(
                SecondaryIndexMeta::new(
                    format!("vec_idx_{:02}", i),
                    IndexKind::VectorHnsw,
                    IndexTarget::NodeProperty,
                    "embedding",
                )
                .with_root_page(200 + i)
                .with_config(vec![0xAB; 128]),
            )
            .unwrap();
        }

        // Update an existing index
        let mut updated = idx1.clone();
        updated.root_page = 999;
        assert!(db.catalog().update_secondary_index(updated).unwrap());

        // Unregister one index
        let removed = db.unregister_secondary_index("docs_trie").unwrap();
        assert!(removed.is_some());

        db.flush().unwrap();
    }

    // Reopen and verify full round-trip across Page 0 + continuation pages
    {
        let db =
            Database::open_with_config(&path, DatabaseConfig::default().with_buffer_pool_mb(4))
                .unwrap();

        let stats = db.stats().unwrap();
        assert_eq!(stats.secondary_index_count, 41);

        let bm25 = db.secondary_index("docs_bm25").expect("docs_bm25 missing");
        assert_eq!(bm25.id, 1);
        assert_eq!(bm25.kind, IndexKind::Bm25);
        assert_eq!(bm25.target, IndexTarget::NodeProperty);
        assert_eq!(bm25.key_or_label, "body");
        assert_eq!(bm25.root_page, 999);
        assert_eq!(bm25.aux_page, 43);
        assert_eq!(bm25.config, b"k1=1.2;b=0.75");

        assert!(db.secondary_index("docs_trie").is_none());

        let vec39 = db
            .secondary_index("vec_idx_39")
            .expect("vec_idx_39 missing");
        assert_eq!(vec39.root_page, 239);
        assert_eq!(vec39.config, vec![0xAB; 128]);

        // Next auto-assigned ID should continue past highest existing ID
        let next = db
            .register_secondary_index(SecondaryIndexMeta::new(
                "after_reopen",
                IndexKind::PropertyBTree,
                IndexTarget::EdgeProperty,
                "weight",
            ))
            .unwrap();
        assert!(next.id > 42);
    }
}

#[test]
fn test_embedded_database_queries_params_streaming_and_explain() {
    assert_eq!(
        DatabaseConfig::default().buffer_pool_bytes,
        DEFAULT_EMBEDDED_BUFFER_POOL_BYTES
    );

    let qm = r#"
        N1 :Person name:"Alice Wonderland" age:30
        N2 :Person name:"Bob" age:20
        N3 :Person name:"Charlie" age:45
        N4 :Person name:"Diana" age:35
        N1->N2 :Knows since:2020
        N3->N4 :Knows since:2018
    "#;
    let dir = TempDir::new().unwrap();
    let (db, summary) = Database::import_from_str(
        qm,
        dir.path().join("embedded.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    assert_eq!(summary.node_count, 4);
    assert_eq!(summary.edge_count, 2);

    // 1. Parameterized WHERE, arithmetic, ORDER BY, LIMIT, OFFSET
    let params = Params::new()
        .set("min_age", 30i64)
        .set("$bonus", 5i64)
        .set("lim", 2i64)
        .set("off", 1i64);

    let res = db
        .query_with_params(
            "MATCH (?p :Person) WHERE ?p.age >= $min_age ORDER BY ?p.age ASC RETURN ?p.name AS ?name, ?p.age + $bonus AS ?boosted LIMIT $lim OFFSET $off",
            &params,
        )
        .unwrap();

    assert_eq!(res.columns(), &["?name", "?boosted"]);
    assert_eq!(res.len(), 2);
    assert_eq!(
        res.rows()[0].get_by_name("name"),
        Some(&Value::from("Diana"))
    );
    assert_eq!(res.rows()[0].get_by_name("?boosted"), Some(&Value::Int(40)));
    assert_eq!(res.rows()[1].get(0), Some(&Value::from("Charlie")));
    assert_eq!(res.rows()[1].get(1), Some(&Value::Int(50)));

    // 2. Parameterized inline property filter (uses KeyValueNode index lookup!)
    let inline_params = Params::new().set("target", "Alice Wonderland");
    let res_inline = db
        .query_with_params(
            "MATCH (?p :Person {name: $target}) RETURN ?p.age AS ?age",
            &inline_params,
        )
        .unwrap();
    assert_eq!(res_inline.len(), 1);
    assert_eq!(
        res_inline.rows()[0].get_by_name("age"),
        Some(&Value::Int(30))
    );

    // 3. Missing parameter fails fast with typed MissingParameter error
    let err = db.query("MATCH (?p :Person) WHERE ?p.age >= $missing RETURN ?p");
    assert!(matches!(err, Err(DatabaseError::MissingParameter(ref n)) if n == "missing"));

    // 4. Invalid `$` parameter syntax produces ParseError
    let bad = db.query("MATCH (?p :Person) WHERE ?p.age >= $123 RETURN ?p");
    assert!(matches!(bad, Err(DatabaseError::ParseError(_))));

    // 5. Lazy streaming + EXPLAIN ANALYZE with params
    let mut stream = db
        .query_stream(
            "MATCH (?p :Person) WHERE ?p.age >= $min_age ORDER BY ?p.age DESC RETURN ?p.name AS ?name",
            &Params::new().set("min_age", 30i64),
        )
        .unwrap();
    assert_eq!(stream.columns(), &["?name"]);
    let first = stream.next().unwrap().unwrap();
    assert_eq!(first.get(0), Some(&Value::from("Charlie")));

    let report = db
        .explain_with_params(
            "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.age >= $min_age RETURN ?p",
            &Params::new().set("min_age", 30i64),
            false,
        )
        .unwrap();
    assert!(report.analyze);
    assert_eq!(report.result_rows, Some(3));
}

#[test]
fn test_file_locking_read_only_mode_and_atomic_cancellation() {
    let qm = r#"
        N1 :Person name:"Alice Wonderland" age:30
        N2 :Person name:"Bob" age:20
    "#;
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("locks.db");

    // Import and hold exclusive RW lock
    {
        let (db_rw, _) = Database::import_from_str(
            qm,
            &path,
            ImportConfig::default(),
            DatabaseConfig::default().with_buffer_pool_mb(2),
        )
        .unwrap();

        // Second RW opener on the same file must be rejected by OS file lock
        let second =
            Database::open_with_config(&path, DatabaseConfig::default().with_buffer_pool_mb(2));
        assert!(matches!(second, Err(DatabaseError::DatabaseLocked(_))));

        // Cancellation via shared AtomicBool interrupts streaming before/during scan
        let mut stream = db_rw
            .query_stream("MATCH (?p :Person) RETURN ?p", &Params::new())
            .unwrap();
        let token = stream.cancel_token();
        token.store(true, Ordering::Relaxed);
        let cancelled = stream.next_row();
        assert!(matches!(cancelled, Err(DatabaseError::Interrupted)));
    }

    // After RW handle drops, multiple read-only handles can open concurrently
    let ro1 = Database::open_with_config(
        &path,
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_read_only(true),
    )
    .unwrap();
    let ro2 = Database::open_with_config(
        &path,
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_read_only(true),
    )
    .unwrap();

    // Querying a non-existent >8B external string inline property in read-only mode
    // must NOT try to write to disk and must return 0 rows cleanly.
    let res1 = ro1
        .query("MATCH (?p :Person {name: \"NonExistentVeryLongStringValue\"}) RETURN ?p")
        .unwrap();
    assert!(res1.is_empty());

    let res2 = ro2
        .query("MATCH (?p :Person {name: \"Alice Wonderland\"}) RETURN ?p.age AS ?age")
        .unwrap();
    assert_eq!(res2.len(), 1);
    assert_eq!(res2.rows()[0].get_by_name("age"), Some(&Value::Int(30)));
}

#[test]
fn test_database_import_from_file_streams_and_queries() {
    let qm = concat!(
        "N1 :Person name:\"Alice Wonderland\" age:30\n",
        "N2 :Person name:\"Bob\" age:25\n",
        "N1 -> N2 :KNOWS since:2022\n",
    );
    let qm_file = NamedTempFile::new().unwrap();
    std::fs::write(qm_file.path(), qm).unwrap();
    let db_dir = tempfile::tempdir().unwrap();

    let (db, summary) = Database::import_from_file(
        qm_file.path(),
        db_dir.path().join("streamed.db"),
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(2),
    )
    .unwrap();

    assert_eq!(summary.node_count, 2);
    assert_eq!(summary.edge_count, 1);
    assert_eq!(summary.timings.bytes_read, qm.len() as u64);

    let res = db
        .query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::from("Alice Wonderland")));
    assert_eq!(res.rows()[0].get(1), Some(&Value::from("Bob")));
}

#[test]
fn test_arc_database_concurrent_access_and_lock_release_on_last_drop() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("concurrent.db");
    let db = Arc::new(Database::create(&db_path).unwrap());
    db.execute(r#"INSERT (N1 :Person {name: "Ada", score: 0})"#)
        .unwrap();

    // Another handle cannot open the locked DB read-write while Arc<Database> is alive.
    assert!(matches!(
        Database::open(&db_path),
        Err(DatabaseError::DatabaseLocked(_))
    ));

    let mut handles = Vec::new();
    for i in 0..4 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let mut tx = db_clone.begin_write_owned().unwrap();
            let q = format!(r#"INSERT (W{i} :Worker {{idx: {i}}})"#);
            tx.execute(&q).unwrap();
            tx.commit().unwrap();
        }));
    }
    for _ in 0..4 {
        let db_clone = Arc::clone(&db);
        handles.push(std::thread::spawn(move || {
            let res = db_clone.query("MATCH (?p :Person) RETURN ?p.name").unwrap();
            assert_eq!(res.len(), 1);
            assert_eq!(res.rows()[0].get(0), Some(&Value::from("Ada")));
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let workers = db.query("MATCH (?w :Worker) RETURN ?w").unwrap();
    assert_eq!(workers.len(), 4);

    // Dropping a cloned Arc does NOT release the lock while another Arc remains alive.
    let extra = Arc::clone(&db);
    drop(db);
    assert!(matches!(
        Database::open(&db_path),
        Err(DatabaseError::DatabaseLocked(_))
    ));

    // Dropping the final Arc releases the OS lock cleanly so reopening succeeds immediately.
    drop(extra);
    let reopened = Database::open(&db_path).unwrap();
    assert_eq!(
        reopened
            .query("MATCH (?w :Worker) RETURN ?w")
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn test_database_schema_summary_covers_labels_keys_tensors_and_indexes() {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("schema.db")).unwrap();

    let mut params = Params::new();
    params.insert(
        "emb",
        Value::Tensor(Tensor::from_numbers(&[1.0, 0.0, 0.0, 0.0], TensorDType::F32).unwrap()),
    );
    db.execute_with_params(
        r#"INSERT (N1 :Person {name: "Ada", bio: "graph database", emb: $emb}),
                  (N2 :Person {name: "Alan", bio: "turing machine"}),
                  (N1)-[:KNOWS {since: 1940}]->(N2)"#,
        &params,
    )
    .unwrap();
    db.execute(r#"CREATE TEXT INDEX "person_name_txt" WITH { property: "name" }"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "person_bio_bm25" WITH { property: "bio" }"#)
        .unwrap();

    let schema = db.schema_summary().unwrap();
    assert_eq!(schema.format_version, db.format_version());
    assert_eq!(schema.stats, db.stats().unwrap());
    assert_eq!(schema.stats.node_count, 2);
    assert_eq!(schema.stats.edge_count, 1);

    let label_names: Vec<&str> = schema.labels.iter().map(|l| l.name.as_str()).collect();
    assert!(label_names.contains(&"Person"));
    assert!(label_names.contains(&"KNOWS"));
    let person = schema.labels.iter().find(|l| l.name == "Person").unwrap();
    assert_eq!(person.node_count, 2);
    assert_eq!(person.edge_count, 0);
    let knows = schema.labels.iter().find(|l| l.name == "KNOWS").unwrap();
    assert_eq!(knows.node_count, 0);
    assert_eq!(knows.edge_count, 1);

    let key_names: Vec<&str> = schema
        .property_keys
        .iter()
        .map(|k| k.name.as_str())
        .collect();
    for expected in ["name", "bio", "emb", "since"] {
        assert!(key_names.contains(&expected), "missing key {expected}");
    }

    assert_eq!(schema.tensors.len(), 1);
    assert_eq!(schema.tensors[0].key_name, "emb");
    assert_eq!(schema.tensors[0].dtype, TensorDType::F32);
    assert_eq!(schema.tensors[0].dim, 4);
    assert_eq!(schema.tensors[0].node_count, 1);
    assert_eq!(schema.tensors[0].edge_count, 0);

    assert_eq!(schema.secondary_indexes.len(), 2);
    assert_eq!(schema.secondary_indexes[0].name, "person_name_txt");
    assert_eq!(schema.secondary_indexes[0].kind, IndexKind::TextTrie);
    assert_eq!(schema.secondary_indexes[1].name, "person_bio_bm25");
    assert_eq!(schema.secondary_indexes[1].kind, IndexKind::Bm25);
}

#[test]
fn test_value_resolver_resolves_nodes_edges_paths_and_tensors() {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("resolver.db")).unwrap();

    let mut params = Params::new();
    let emb = Tensor::from_numbers(&[0.25, 0.75], TensorDType::F32).unwrap();
    params.insert("emb", Value::Tensor(emb.clone()));
    db.execute_with_params(
        r#"INSERT (N1 :Person {name: "Ada", emb: $emb}),
                  (0xCAFE :HexNode),
                  (f47ac10b-58cc-4372-a567-0e02b2c3d479 :UuidNode),
                  (N1)-[:LINK]->(0xCAFE),
                  (0xCAFE)-[:LINK]->(f47ac10b-58cc-4372-a567-0e02b2c3d479)"#,
        &params,
    )
    .unwrap();

    let res = db
        .query("MATCH (?src :Person)=[ANY SHORTEST ?p :LINK+]=>(?dst :UuidNode) RETURN ?src, ?dst, ?p, ?src.emb")
        .unwrap();
    assert_eq!(res.len(), 1);

    let mut resolver = ValueResolver::new(db.catalog());
    let resolved = resolver.resolve_slice(res.rows()[0].values()).unwrap();

    match &resolved[0] {
        ResolvedValue::Node(n) => assert_eq!(n.name, NodeName::String("N1".into())),
        other => panic!("expected Node, got {other:?}"),
    }
    match &resolved[1] {
        ResolvedValue::Node(n) => assert_eq!(
            n.name,
            NodeName::uuid_from_str("f47ac10b-58cc-4372-a567-0e02b2c3d479").unwrap()
        ),
        other => panic!("expected UUID Node, got {other:?}"),
    }
    match &resolved[2] {
        ResolvedValue::Path(path) => {
            assert_eq!(path.nodes.len(), 3);
            assert_eq!(path.nodes[0].name, NodeName::String("N1".into()));
            assert_eq!(path.nodes[1].name, NodeName::Hex(vec![0xCA, 0xFE]));
            assert_eq!(
                path.nodes[2].name,
                NodeName::uuid_from_str("f47ac10b-58cc-4372-a567-0e02b2c3d479").unwrap()
            );
            assert_eq!(path.steps.len(), 2);
            assert_eq!(path.steps[0].label.as_ref(), "LINK");
            assert!(!path.steps[0].inverse);
            assert_eq!(path.steps[1].label.as_ref(), "LINK");
            assert!(!path.steps[1].inverse);
        }
        other => panic!("expected Path, got {other:?}"),
    }
    assert_eq!(resolved[3], ResolvedValue::Tensor(emb));
}
