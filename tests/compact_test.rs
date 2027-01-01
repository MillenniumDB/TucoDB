use std::collections::BTreeMap;
use std::process::Command;

use tempfile::TempDir;
use tucodb::storage::bplus_tree::BPlusTree;
use tucodb::storage::sparse_search::PostingsStore;
use tucodb::{
    CompactConfig, Database, DatabaseConfig, IndexKind, IndexTarget, Params, SecondaryIndexMeta,
    Tensor, Value, Vfs,
};

fn assert_leaves_adjacent<const N: usize>(tree: &BPlusTree<N>, name: &str) {
    let report = tree.verify().unwrap_or_else(|e| panic!("{name}: {e}"));
    for pair in report.leaves.windows(2) {
        assert_eq!(
            pair[1],
            pair[0] + 1,
            "tree {name} leaves are not strictly adjacent/ordered: {:?}",
            report.leaves
        );
    }
}

fn has_non_adjacent_leaves<const N: usize>(tree: &BPlusTree<N>) -> bool {
    let report = tree.verify().unwrap();
    report.leaves.windows(2).any(|w| w[1] != w[0] + 1)
}

fn assert_all_trees_optimal(db: &Database) {
    let cat = db.catalog();
    assert_leaves_adjacent(&cat.node_name, "node_name");
    assert_leaves_adjacent(&cat.name_node, "name_node");
    assert_leaves_adjacent(&cat.node_label, "node_label");
    assert_leaves_adjacent(&cat.label_node, "label_node");
    assert_leaves_adjacent(&cat.node_key_value, "node_key_value");
    assert_leaves_adjacent(&cat.key_value_node, "key_value_node");
    assert_leaves_adjacent(&cat.edge_key_value, "edge_key_value");
    assert_leaves_adjacent(&cat.key_value_edge, "key_value_edge");
    assert_leaves_adjacent(&cat.edge_from_to_label, "edge_from_to_label");
    assert_leaves_adjacent(&cat.from_to_label_edge, "from_to_label_edge");
    assert_leaves_adjacent(&cat.to_label_from_edge, "to_label_from_edge");
    assert_leaves_adjacent(&cat.label_from_to_edge, "label_from_to_edge");
    assert_leaves_adjacent(&cat.label_to_from_edge, "label_to_from_edge");
    assert_leaves_adjacent(&cat.ext2id, "ext2id");

    // Secondary index B+Trees must also have strictly adjacent leaves.
    for (meta, tidx) in cat.list_text_indexes() {
        assert_leaves_adjacent(&tidx.bpt, &format!("text_index({})", meta.name));
    }
    for (meta, bidx) in cat.list_bm25_indexes() {
        assert_leaves_adjacent(&bidx.term_stats, &format!("bm25_stats({})", meta.name));
        match &bidx.postings {
            PostingsStore::Bpt(t) => {
                assert_leaves_adjacent(t, &format!("bm25_bpt({})", meta.name));
            }
            PostingsStore::Blocks(s) => {
                assert_leaves_adjacent(&s.directory, &format!("bm25_blocks_dir({})", meta.name));
            }
        }
    }

    // Zero free-list pages and zero free tensor extents.
    let free_pages = cat
        .page_allocator
        .free_page_count(&cat.catalog_root)
        .unwrap();
    assert_eq!(free_pages, 0, "compacted DB must have 0 free-list pages");
    assert!(
        cat.stats.read().unwrap().free_extents.is_empty(),
        "compacted DB must have 0 free tensor extents"
    );

    // Full structural integrity check.
    let problems = db.check_integrity().unwrap();
    assert!(
        problems.is_empty(),
        "integrity problems after compaction: {problems:?}"
    );
}

/// Builds a deliberately fragmented database containing every value type, tensors,
/// text/BM25 (bpt + blocks + stemmer) indexes, and a placeholder secondary index.
fn build_fragmented_db(path: &std::path::Path) {
    let db = Database::create(path).unwrap();

    // Insert 600 nodes in pseudo-random key order so B+Tree leaves split out of order.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };

    let words = [
        "graph", "database", "running", "engine", "vector", "sparse", "search", "compact", "casas",
        "gatos",
    ];

    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..600usize {
            let r = (next_u64() >> 33) as usize;
            let name = match i % 4 {
                0 => format!("N{:04}_{:04}", r % 997, i),
                1 => format!("_n{}", 10_000 + i),
                2 => format!("0x{:020x}", i as u128 + 0x1000_0000_0000_0000_0000),
                _ => format!("123e4567-e89b-12d3-a456-{:012x}", i),
            };
            let w0 = words[r % words.len()];
            let w1 = words[(r / 7) % words.len()];
            let w2 = words[(r / 13) % words.len()];
            // Long external string (> 8 bytes)
            let body = format!(
                "{w0} {w1} {w2} document payload number {i} with extra text for external storage"
            );
            let a = ((i % 17) as f32 + 1.0) / 17.0;
            let b = (((i * 3) % 19) as f32 + 1.0) / 19.0;
            let c = (((i * 5) % 23) as f32 + 1.0) / 23.0;
            let d = (((i * 7) % 29) as f64 + 1.0) / 29.0;
            let mut meta = BTreeMap::new();
            meta.insert("kind".to_string(), Value::string("paper"));
            meta.insert("rank".to_string(), Value::Int(i as i64));
            let scores = Value::list(vec![Value::Int(i as i64), Value::Int(r as i64)]);
            let params = Params::new()
                .set("meta", Value::dict(meta))
                .set("scores", scores)
                .set("emb64", Value::Tensor(Tensor::F64(vec![d, 1.0].into())));
            tx.execute_with_params(
                &format!(
                    r#"INSERT ({name} :Doc :Batch{} {{
                        seq: {i},
                        tag: "short",
                        body: "{body}",
                        meta: $meta,
                        scores: $scores,
                        price: decimal("{i}.25"),
                        created: datetime("2025-01-01T00:00:00Z"),
                        emb: tensor([{a}, {b}, {c}]),
                        emb64: $emb64
                    }})"#,
                    i % 5
                ),
                &params,
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    // Create secondary indexes BEFORE heavy churn so they also fragment and loosen bounds.
    db.execute(r#"CREATE TEXT INDEX "body_txt" WITH { property: "body" }"#)
        .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "body_bm25" WITH { property: "body", stopwords: "en", stemmer: "en", k1: 1.5, b: 0.6 }"#,
    )
    .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "body_blk" WITH { property: "body", backend: "blocks", stemmer: "es" }"#,
    )
    .unwrap();
    db.register_secondary_index(SecondaryIndexMeta::new(
        "future_hnsw",
        IndexKind::VectorHnsw,
        IndexTarget::NodeProperty,
        "emb",
    ))
    .unwrap();

    // Add 800 edges with external properties and edge tensors.
    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..800usize {
            let from = format!("_n{}", 10_000 + ((i * 7) % 150) * 4 + 1);
            let to = format!("_n{}", 10_000 + ((i * 13 + 3) % 150) * 4 + 1);
            let note = format!("citation note {i} referencing graph engine search systems");
            tx.execute(&format!(
                r#"INSERT ({from})-[:CITES {{
                    weight: {i},
                    note: "{note}",
                    evec: tensor([0.5, 0.5, {}])
                }}]->({to})"#,
                ((i % 10) as f32 + 1.0) / 10.0
            ))
            .unwrap();
        }
        tx.commit().unwrap();
    }
    db.execute(r#"CREATE BM25 INDEX "cite_bm25" WITH { property: "note", target: "edge" }"#)
        .unwrap();

    // Heavy churn: overwrite external strings & tensors, delete ~50% of nodes and edges,
    // and re-insert interleaved keys to leave non-adjacent leaves, dead blobs, and free pages.
    db.execute(
        r#"MATCH (?n :Doc) WHERE ?n.seq % 3 == 0
           SET ?n.body = "rewritten graph running database vector payload with brand new long text",
               ?n.emb = tensor([0.9, 0.1, 0.2])"#,
    )
    .unwrap();
    db.execute(r#"MATCH (?n :Doc) WHERE ?n.seq % 2 == 0 DETACH DELETE ?n"#)
        .unwrap();
    db.execute(r#"MATCH (?a)-[?e :CITES]->(?b) WHERE ?e.weight % 3 == 0 DELETE ?e"#)
        .unwrap();

    // Interleaved re-inserts to further fragment leaves.
    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..120usize {
            let key = (i * 37) % 1000;
            tx.execute(&format!(
                r#"INSERT (Extra_{key:04}_{i} :Doc :Extra {{
                    seq: {},
                    body: "extra running graph document {i} for leaf split churn",
                    emb: tensor([0.2, 0.8, 0.1])
                }})"#,
                1000 + i
            ))
            .unwrap();
        }
        tx.commit().unwrap();
    }
}

#[test]
fn compact_defragments_btrees_strings_tensors_and_secondary_indexes() {
    let dir = TempDir::new().unwrap();
    let src_path = dir.path().join("fragmented.db");
    let dst_path = dir.path().join("compacted.db");

    build_fragmented_db(&src_path);

    // Snapshot pre-compaction state and prove fragmentation exists before compaction.
    let db = Database::open(&src_path).unwrap();
    let cat = db.catalog();
    let any_fragmented = has_non_adjacent_leaves(&cat.node_key_value)
        || has_non_adjacent_leaves(&cat.key_value_node)
        || has_non_adjacent_leaves(&cat.name_node)
        || has_non_adjacent_leaves(&cat.from_to_label_edge);
    assert!(
        any_fragmented,
        "test setup should have produced non-adjacent B+Tree leaves before compaction"
    );
    let free_before = cat
        .page_allocator
        .free_page_count(&cat.catalog_root)
        .unwrap();
    assert!(
        free_before > 0,
        "expected free-list pages before compaction"
    );

    let snap_nodes = db
        .query(
            r#"MATCH (?n :Doc)
               RETURN ?n, ?n.seq, ?n.body, ?n.meta, ?n.scores, ?n.price, ?n.created, ?n.emb, ?n.emb64
               ORDER BY ?n.seq"#,
        )
        .unwrap();
    let snap_edges = db
        .query(
            r#"MATCH (?a)-[?e :CITES]->(?b)
               RETURN ?a, ?e, ?b, ?e.weight, ?e.note, ?e.evec
               ORDER BY ?e.weight"#,
        )
        .unwrap();
    let snap_text = db
        .query(r#"CALL TEXT_SEARCH("body_txt", "graph", "exact") YIELD ?object RETURN ?object ORDER BY ?object"#)
        .unwrap();
    let snap_bm25_en = db
        .query(
            r#"MATCH (?n :Doc)
               LET ?s = BM25_SCORE(?n, "body_bm25", "run graph vector")
               WHERE ?s > 0
               ORDER BY ?s DESC
               RETURN ?n, ?s
               LIMIT 20"#,
        )
        .unwrap();
    let snap_bm25_blk = db
        .query(
            r#"CALL BM25_SEARCH("body_blk", "casa gato graph", 20) YIELD ?object, ?score
               RETURN ?object, ?score"#,
        )
        .unwrap();
    let snap_cite_bm25 = db
        .query(
            r#"CALL BM25_SEARCH("cite_bm25", "citation graph", 15) YIELD ?object, ?score
               RETURN ?object, ?score"#,
        )
        .unwrap();
    let snap_hybrid = db
        .query(
            r#"CALL HYBRID_SEARCH(
                   sparse_index="body_bm25", sparse_query="run graph",
                   dense_property="emb", dense_query=tensor([0.9, 0.1, 0.2]),
                   fusion="linear", limit=10
               ) YIELD ?object, ?score RETURN ?object, ?score"#,
        )
        .unwrap();
    let snap_show = db.query("SHOW INDEX").unwrap();
    // Pick one concrete EdgeId to verify fixed `_e<id>` lookups survive compaction verbatim.
    let sample_edge_id = match snap_edges.rows()[0].get(1).unwrap() {
        Value::Edge(eid) => eid.id,
        other => panic!("expected Edge, got {other:?}"),
    };

    // 1. Live compaction to a new file (`compact_to_with_config`).
    let summary = db
        .compact_to_with_config(&dst_path, &CompactConfig::default().with_verify(true))
        .unwrap();
    assert!(
        summary.pages_after < summary.pages_before,
        "expected fewer pages after compaction: {} -> {}",
        summary.pages_before,
        summary.pages_after
    );
    assert!(summary.bytes_after < summary.bytes_before);
    assert_eq!(summary.free_pages_reclaimed, free_before);
    assert_eq!(summary.secondary_indexes_rebuilt, 4);
    drop(db);

    // Verify compacted copy.
    let verify_compacted = |p: &std::path::Path| {
        let cdb = Database::open(p).unwrap();
        assert_all_trees_optimal(&cdb);

        // BM25 term_stats must be 100% tight after compaction.
        for (_, bidx) in cdb.catalog().list_bm25_indexes() {
            let tight = bidx.compute_term_bounds().unwrap();
            let stored: BTreeMap<u32, (u16, u16)> = bidx
                .term_stats
                .all_records()
                .unwrap()
                .into_iter()
                .map(|r| {
                    let b = r.as_bytes();
                    (
                        u32::from_be_bytes(b[0..4].try_into().unwrap()),
                        (
                            u16::from_be_bytes(b[4..6].try_into().unwrap()),
                            u16::from_be_bytes(b[6..8].try_into().unwrap()),
                        ),
                    )
                })
                .collect();
            let tight_bt: BTreeMap<_, _> = tight.into_iter().collect();
            assert_eq!(stored, tight_bt);
        }

        // Exact data & search parity.
        let c_nodes = cdb
            .query(
                r#"MATCH (?n :Doc)
                   RETURN ?n, ?n.seq, ?n.body, ?n.meta, ?n.scores, ?n.price, ?n.created, ?n.emb, ?n.emb64
                   ORDER BY ?n.seq"#,
            )
            .unwrap();
        assert_eq!(c_nodes.rows(), snap_nodes.rows());

        let c_edges = cdb
            .query(
                r#"MATCH (?a)-[?e :CITES]->(?b)
                   RETURN ?a, ?e, ?b, ?e.weight, ?e.note, ?e.evec
                   ORDER BY ?e.weight"#,
            )
            .unwrap();
        assert_eq!(c_edges.rows(), snap_edges.rows());

        // Fixed edge reference `_e<id>` still resolves to the exact same edge.
        let fixed_edge = cdb.query(&format!("DESCRIBE _e{sample_edge_id}")).unwrap();
        assert!(!fixed_edge.is_empty());

        let c_text = cdb
            .query(r#"CALL TEXT_SEARCH("body_txt", "graph", "exact") YIELD ?object RETURN ?object ORDER BY ?object"#)
            .unwrap();
        assert_eq!(c_text.rows(), snap_text.rows());

        // Bit-identical BM25 scores on both bpt and blocks backends + edge BM25.
        let assert_score_parity =
            |a: &tucodb::QueryResult, b: &tucodb::QueryResult, label: &str| {
                assert_eq!(a.len(), b.len(), "{label}: len");
                for (i, (ra, rb)) in a.rows().iter().zip(b.rows()).enumerate() {
                    assert_eq!(ra.get(0), rb.get(0), "{label} row {i} id");
                    match (ra.get(1).unwrap(), rb.get(1).unwrap()) {
                        (Value::Double(sa), Value::Double(sb)) => {
                            assert_eq!(sa.to_bits(), sb.to_bits(), "{label} row {i} score");
                        }
                        other => panic!("unexpected score values: {other:?}"),
                    }
                }
            };

        let c_bm25_en = cdb
            .query(
                r#"MATCH (?n :Doc)
                   LET ?s = BM25_SCORE(?n, "body_bm25", "run graph vector")
                   WHERE ?s > 0
                   ORDER BY ?s DESC
                   RETURN ?n, ?s
                   LIMIT 20"#,
            )
            .unwrap();
        assert_score_parity(&c_bm25_en, &snap_bm25_en, "bm25_en");

        let c_bm25_blk = cdb
            .query(
                r#"CALL BM25_SEARCH("body_blk", "casa gato graph", 20) YIELD ?object, ?score
                   RETURN ?object, ?score"#,
            )
            .unwrap();
        assert_score_parity(&c_bm25_blk, &snap_bm25_blk, "bm25_blk");

        let c_cite_bm25 = cdb
            .query(
                r#"CALL BM25_SEARCH("cite_bm25", "citation graph", 15) YIELD ?object, ?score
                   RETURN ?object, ?score"#,
            )
            .unwrap();
        assert_score_parity(&c_cite_bm25, &snap_cite_bm25, "cite_bm25");

        let c_hybrid = cdb
            .query(
                r#"CALL HYBRID_SEARCH(
                       sparse_index="body_bm25", sparse_query="run graph",
                       dense_property="emb", dense_query=tensor([0.9, 0.1, 0.2]),
                       fusion="linear", limit=10
                   ) YIELD ?object, ?score RETURN ?object, ?score"#,
            )
            .unwrap();
        assert_score_parity(&c_hybrid, &snap_hybrid, "hybrid");

        let c_show = cdb.query("SHOW INDEX").unwrap();
        assert_eq!(c_show.rows(), snap_show.rows());

        // Subsequent writes (INSERT, SET, DELETE, rollback) must work cleanly without ID collisions.
        cdb.execute(
            r#"INSERT (PostCompact1 :Doc {seq: 9999, body: "brand new post compact running graph", emb: tensor([0.1, 0.2, 0.7])}),
                      (PostCompact2 :Doc {seq: 10000, body: "second post compact node"}),
                      (PostCompact1)-[:CITES {weight: 9999, note: "new citation"}]->(PostCompact2)"#,
        )
        .unwrap();
        let mut tx = cdb.begin_write().unwrap();
        tx.execute(r#"INSERT (RolledBack :Doc {seq: 10001, body: "should vanish"})"#)
            .unwrap();
        tx.rollback().unwrap();
        assert!(cdb.check_integrity().unwrap().is_empty());
    };

    verify_compacted(&dst_path);

    // 2. In-place compaction (`Database::compact_file_with_config`) on the original fragmented file.
    let in_place = Database::compact_file_with_config(
        &src_path,
        &CompactConfig::default().with_verify(true),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(in_place.pages_after, summary.pages_after);
    assert_eq!(in_place.bytes_after, summary.bytes_after);
    assert_eq!(
        std::fs::metadata(&src_path).unwrap().len(),
        in_place.bytes_after
    );
    verify_compacted(&src_path);
}

#[test]
fn compact_empty_database_and_guards() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("empty.db");
    let out_path = dir.path().join("empty_out.db");

    {
        let db = Database::create(&db_path).unwrap();
        // compact_to refusing to overwrite the currently open file.
        let err = db.compact_to(&db_path).unwrap_err();
        assert!(
            err.to_string().contains("compact_file"),
            "unexpected error: {err}"
        );

        let sum = db
            .compact_to_with_config(&out_path, &CompactConfig::default().with_verify(true))
            .unwrap();
        assert_eq!(sum.node_count, 0);
        assert_eq!(sum.edge_count, 0);
    }

    let cdb = Database::open(&out_path).unwrap();
    assert_all_trees_optimal(&cdb);
    cdb.execute(r#"INSERT (A :Tag {name: "after empty compact"})"#)
        .unwrap();
    assert!(cdb.check_integrity().unwrap().is_empty());
    drop(cdb);

    // In-place compaction of empty DB also works cleanly.
    let sum = Database::compact_file(&db_path).unwrap();
    assert_eq!(sum.node_count, 0);
    let reopened = Database::open(&db_path).unwrap();
    assert_all_trees_optimal(&reopened);
}

#[test]
fn compact_works_on_memory_vfs() {
    let vfs = Vfs::memory();
    let cfg = DatabaseConfig::default().with_vfs(vfs.clone());
    let src = std::path::Path::new("/mem/graph.db");
    let dst = std::path::Path::new("/mem/compacted.db");

    {
        let db = Database::create_with_config(src, cfg.clone()).unwrap();
        for i in 0..100usize {
            db.execute(&format!(
                r#"INSERT (M{i} :Item {{id: {i}, text: "memory vfs item {i} long string payload"}})"#
            ))
            .unwrap();
        }
        db.execute(r#"CREATE BM25 INDEX "m_bm25" WITH { property: "text", backend: "blocks" }"#)
            .unwrap();
        db.execute(r#"MATCH (?x :Item) WHERE ?x.id % 2 == 0 DELETE ?x"#)
            .unwrap();

        let sum = db
            .compact_to_with_config(dst, &CompactConfig::default().with_verify(true))
            .unwrap();
        assert!(sum.pages_after < sum.pages_before);
        assert_eq!(sum.node_count, 50);
    }

    let compacted = Database::open_with_config(dst, cfg.clone()).unwrap();
    assert_all_trees_optimal(&compacted);
    drop(compacted);

    let in_place = Database::compact_file_with_config(
        src,
        &CompactConfig::default().with_verify(true),
        cfg.clone(),
    )
    .unwrap();
    assert_eq!(in_place.node_count, 50);
    let reopened = Database::open_with_config(src, cfg).unwrap();
    assert_all_trees_optimal(&reopened);
}

#[test]
fn compact_with_disk_spillover_temp_dir() {
    let dir = TempDir::new().unwrap();
    let src_path = dir.path().join("spill_src.db");
    let dst_path = dir.path().join("spill_dst.db");
    let spill_dir = dir.path().join("spill_tmp");
    std::fs::create_dir_all(&spill_dir).unwrap();

    build_fragmented_db(&src_path);
    let db = Database::open(&src_path).unwrap();
    let cfg = CompactConfig::default()
        .with_temp_dir(&spill_dir)
        .with_mem_limit_tuples(64)
        .with_verify(true);
    let sum = db.compact_to_with_config(&dst_path, &cfg).unwrap();
    assert!(sum.pages_after < sum.pages_before);
    drop(db);

    let cdb = Database::open(&dst_path).unwrap();
    assert_all_trees_optimal(&cdb);
}

#[test]
fn cli_compact_in_place_and_output_flag() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("cli.db");
    let out_path = dir.path().join("cli_out.db");
    build_fragmented_db(&db_path);

    let orig_len = std::fs::metadata(&db_path).unwrap().len();
    let bin = env!("CARGO_BIN_EXE_tucodb");

    // 1. Out-of-place via `-o` keeps original untouched.
    let out = Command::new(bin)
        .args([
            "compact",
            db_path.to_str().unwrap(),
            "-o",
            out_path.to_str().unwrap(),
            "--verify",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cli compact -o failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Integrity: OK"), "{stdout}");
    assert_eq!(std::fs::metadata(&db_path).unwrap().len(), orig_len);
    let out_len = std::fs::metadata(&out_path).unwrap().len();
    assert!(out_len < orig_len);

    // 2. In-place shrinks `db_path` directly.
    let out2 = Command::new(bin)
        .args(["compact", db_path.to_str().unwrap(), "--verify"])
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "cli compact in-place failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert_eq!(std::fs::metadata(&db_path).unwrap().len(), out_len);
    let reopened = Database::open(&db_path).unwrap();
    assert_all_trees_optimal(&reopened);
}
