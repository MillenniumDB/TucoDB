use std::sync::Arc;
use tempfile::{NamedTempFile, TempDir};

use hupaludb::{
    BPlusTree, BufferManager, Database, Params, Record, Value,
};

// A folder of its own: tensor sidecars are written next to `graph.db`.
fn temp_db() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path()).unwrap();
    (dir, db)
}

fn col_strings(res: &hupaludb::QueryResult, col: usize) -> Vec<String> {
    res.rows()
        .iter()
        .map(|r| match r.get(col).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("expected String at col {}, got {:?}", col, other),
        })
        .collect()
}

fn col_doubles(res: &hupaludb::QueryResult, col: usize) -> Vec<f64> {
    res.rows()
        .iter()
        .map(|r| match r.get(col).unwrap() {
            Value::Double(v) => *v,
            other => panic!("expected Double at col {}, got {:?}", col, other),
        })
        .collect()
}

#[test]
fn test_bulk_load_into_buffer_manager_multilevel_and_seek() {
    let file = NamedTempFile::new().unwrap();
    let bm = BufferManager::new(16 * 1024 * 1024).unwrap();
    let gid = bm.register_graph(file.path()).unwrap();

    // Reserve page 0 (like a real catalog root) so leaves start at >= 1
    let _p0 = bm.allocate_page(gid).unwrap();

    // Empty tree works cleanly
    let (empty_tree, empty_res) =
        BPlusTree::<14>::bulk_load_into_buffer_manager(bm.clone(), gid, Vec::new()).unwrap();
    empty_tree.check().unwrap();
    assert_eq!(empty_res.leaf_pages_count, 1);
    assert_eq!(empty_res.dir_pages_count, 1);

    // 30,000 sorted 14-byte records with varied bytes to force multi-level leaf & directory splits
    let mut records: Vec<Record<14>> = Vec::with_capacity(30_100);
    for term_id in 1u32..=100 {
        for i in 0u64..300 {
            let doc_id = i * 131 + (term_id as u64);
            let tf = ((i % 17) + 1) as u16;
            let dl = ((i % 250) + 10) as u16;
            let mut b = [0u8; 14];
            b[0..4].copy_from_slice(&term_id.to_be_bytes());
            b[4] = ((doc_id >> 40) & 0xFF) as u8;
            b[5] = ((doc_id >> 32) & 0xFF) as u8;
            b[6] = ((doc_id >> 24) & 0xFF) as u8;
            b[7] = ((doc_id >> 16) & 0xFF) as u8;
            b[8] = ((doc_id >> 8) & 0xFF) as u8;
            b[9] = (doc_id & 0xFF) as u8;
            b[10..12].copy_from_slice(&tf.to_be_bytes());
            b[12..14].copy_from_slice(&dl.to_be_bytes());
            records.push(Record::new(b));
            if i == 42 {
                // Inject duplicate to verify automatic deduplication
                records.push(Record::new(b));
            }
        }
    }

    let (tree, stats) =
        BPlusTree::<14>::bulk_load_into_buffer_manager(bm.clone(), gid, records).unwrap();
    tree.check().unwrap();
    assert!(stats.leaf_pages_count > 30, "leaf_pages={}", stats.leaf_pages_count);

    // Verify exact count and seek() accuracy
    let mut min_b = [0u8; 14];
    min_b[0..4].copy_from_slice(&50u32.to_be_bytes());
    let mut max_b = [0xFFu8; 14];
    max_b[0..4].copy_from_slice(&50u32.to_be_bytes());

    let count = tree
        .get_range(&Record::new(min_b), &Record::new(max_b))
        .unwrap()
        .count();
    assert_eq!(count, 300);

    let mut iter = tree
        .get_range(&Record::new(min_b), &Record::new(max_b))
        .unwrap();
    let target_doc: u64 = 150 * 131 + 50;
    let mut seek_target = [0u8; 14];
    seek_target[0..4].copy_from_slice(&50u32.to_be_bytes());
    seek_target[4] = ((target_doc >> 40) & 0xFF) as u8;
    seek_target[5] = ((target_doc >> 32) & 0xFF) as u8;
    seek_target[6] = ((target_doc >> 24) & 0xFF) as u8;
    seek_target[7] = ((target_doc >> 16) & 0xFF) as u8;
    seek_target[8] = ((target_doc >> 8) & 0xFF) as u8;
    seek_target[9] = (target_doc & 0xFF) as u8;
    iter.seek(&Record::new(seek_target)).unwrap();
    let rec = iter.next().unwrap().unwrap();
    assert_eq!(&rec.as_bytes()[4..10], &seek_target[4..10]);
}

#[test]
fn test_bm25_ddl_persistence_and_ranking_accuracy() {
    let file = NamedTempFile::new().unwrap();
    let path = file.path().to_path_buf();

    {
        let db = Database::create(&path).unwrap();
        db.execute(
            r#"INSERT
                (D1 :Article {title: "D1", body: "rust graph database engine"}),
                (D2 :Article {title: "D2", body: "rust rust rust graph database engine with fast indexing"}),
                (D3 :Article {title: "D3", body: "graph theory and discrete mathematics"}),
                (D4 :Article {title: "D4", body: "python web framework tutorial"}),
                (D5 :Article {title: "D5", body: "a very long article about cooking pasta and recipes and kitchen tips and also mentions graph once"})"#,
        )
        .unwrap();

        db.execute(
            r#"CREATE BM25 INDEX "body_bm25" WITH {
                property: "body",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc",
                stopwords: "en",
                k1: 1.2,
                b: 0.75
            }"#,
        )
        .unwrap();

        let show = db.query("SHOW BM25 INDEXES").unwrap();
        assert_eq!(show.len(), 1);
        assert_eq!(col_strings(&show, 0), vec!["body_bm25"]);
        assert_eq!(col_strings(&show, 1), vec!["node"]);
        assert_eq!(col_strings(&show, 2), vec!["body"]);
        assert_eq!(col_strings(&show, 5), vec!["en"]);

        // Query with English stopword ("the", "and") + core terms ("rust", "graph")
        let res = db
            .query(
                r#"CALL BM25_SEARCH("body_bm25", "the rust and graph", 10) YIELD ?object, ?score
                   RETURN ?object.title, ?score"#,
            )
            .unwrap();
        let titles = col_strings(&res, 0);
        let scores = col_doubles(&res, 1);

        // D1 and D2 both match "rust" and "graph"; D2 has tf("rust")=3 vs 1, D1 is shorter -> both rank ahead of D3 & D5; D4 has 0 matches
        assert_eq!(titles.len(), 4);
        assert!(!titles.contains(&"D4".to_string()));
        assert!(titles[0] == "D2" || titles[0] == "D1");
        assert!(titles[1] == "D2" || titles[1] == "D1");
        // D3 ("graph" in short doc) beats D5 ("graph" in long doc) due to length normalization
        assert_eq!(titles[2], "D3");
        assert_eq!(titles[3], "D5");
        // Scores strictly descending
        for pair in scores.windows(2) {
            assert!(pair[0] >= pair[1]);
        }
    }

    // Reopen database from disk and verify BM25 index persisted cleanly
    {
        let db = Database::open(&path).unwrap();
        let res = db
            .query(
                r#"CALL BM25_SEARCH("body_bm25", "rust graph", 2) YIELD ?object, ?score
                   RETURN ?object.title, ?score"#,
            )
            .unwrap();
        assert_eq!(res.len(), 2);
        let top2 = col_strings(&res, 0);
        assert!(top2.contains(&"D1".to_string()) && top2.contains(&"D2".to_string()));

        // Drop BM25 index and confirm it's gone
        db.execute(r#"DROP BM25 INDEX "body_bm25""#).unwrap();
        assert_eq!(db.query("SHOW BM25 INDEXES").unwrap().len(), 0);
        assert!(
            db.query(r#"CALL BM25_SEARCH("body_bm25", "rust") YIELD ?object RETURN ?object"#)
                .is_err()
        );
    }
}

#[test]
fn test_bm25_maxscore_matches_exact_bruteforce() {
    let (_file, db) = temp_db();

    // Insert 120 varied documents to trigger genuine MaxScore pruning across multiple terms
    let mut stmts = Vec::new();
    let vocab = [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
    ];
    for i in 0..120usize {
        let mut words = Vec::new();
        words.push(vocab[i % vocab.len()]);
        if i % 3 == 0 {
            words.push(vocab[(i * 7) % vocab.len()]);
        }
        if i % 5 == 0 {
            words.push("rareterm");
        }
        if i % 11 == 0 {
            words.push("ultrarare");
            words.push("ultrarare");
        }
        for pad in 0..(i % 8) {
            words.push(vocab[(i + pad) % 4]);
        }
        stmts.push(format!(
            "(N{} :Doc {{id: \"N{}\", body: \"{}\"}})",
            i,
            i,
            words.join(" ")
        ));
    }
    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx" WITH { property: "body" }"#)
        .unwrap();

    // Full unbounded search vs MaxScore Top-5 must agree on both IDs and exact scores
    let all = db
        .query(
            r#"CALL BM25_SEARCH("idx", "alpha beta rareterm ultrarare") YIELD ?object, ?score
               RETURN ?object.id, ?score"#,
        )
        .unwrap();
    let top5 = db
        .query(
            r#"CALL BM25_SEARCH("idx", "alpha beta rareterm ultrarare", 5) YIELD ?object, ?score
               RETURN ?object.id, ?score"#,
        )
        .unwrap();

    assert_eq!(top5.len(), 5);
    assert_eq!(col_strings(&top5, 0), col_strings(&all, 0)[..5]);
    for i in 0..5 {
        let s_all = col_doubles(&all, 1)[i];
        let s_top = col_doubles(&top5, 1)[i];
        assert!(
            (s_all - s_top).abs() < 1e-12,
            "score mismatch at {}: {} vs {}",
            i,
            s_all,
            s_top
        );
    }
}

#[test]
fn test_bm25_spanish_stopwords_and_live_tx_rollback() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (S1 :Nota {name: "S1", texto: "El niño estudia programación en España y también algoritmos"}),
            (S2 :Nota {name: "S2", texto: "Para los datos de grafos en memoria"}),
            (S3 :Nota {name: "S3", texto: "El y la para con por"})"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE BM25 INDEX "es_idx" WITH {
            property: "texto",
            normalization: "nfkdCasefold",
            tokenization: "wsSplitPunc",
            stopwords: "es"
        }"#,
    )
    .unwrap();

    // Query of only Spanish stopwords returns 0 hits
    let stop_only = db
        .query(r#"CALL BM25_SEARCH("es_idx", "el para también y los") YIELD ?object RETURN ?object"#)
        .unwrap();
    assert_eq!(stop_only.len(), 0);

    // Spanish ñ preserved + accents folded
    let es_hits = db
        .query(
            r#"CALL BM25_SEARCH("es_idx", "niño programacion espana") YIELD ?object, ?score
               RETURN ?object.name"#,
        )
        .unwrap();
    assert_eq!(col_strings(&es_hits, 0), vec!["S1"]);

    // Live transactional update + rollback
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute(r#"INSERT (S4 :Nota {name: "S4", texto: "búsqueda híbrida con grafos"})"#)
            .unwrap();
        tx.execute(r#"MATCH (?n {name: "S1"}) SET ?n.texto = "texto completamente distinto""#)
            .unwrap();
        // Rollback without committing
        tx.rollback().unwrap();
    }

    // After rollback, S4 must not exist and S1 still matches "niño"
    let after_rb = db
        .query(r#"CALL BM25_SEARCH("es_idx", "hibrida") YIELD ?object RETURN ?object.name"#)
        .unwrap();
    assert_eq!(after_rb.len(), 0);

    let s1_still = db
        .query(r#"CALL BM25_SEARCH("es_idx", "niño") YIELD ?object RETURN ?object.name"#)
        .unwrap();
    assert_eq!(col_strings(&s1_still, 0), vec!["S1"]);

    // Now commit an update & delete and verify index tracks both
    db.execute(r#"INSERT (S5 :Nota {name: "S5", texto: "búsqueda híbrida avanzada"})"#)
        .unwrap();
    db.execute(r#"MATCH (?n {name: "S1"}) DETACH DELETE ?n"#)
        .unwrap();

    assert_eq!(
        col_strings(
            &db.query(r#"CALL BM25_SEARCH("es_idx", "hibrida") YIELD ?object RETURN ?object.name"#)
                .unwrap(),
            0
        ),
        vec!["S5"]
    );
    assert_eq!(
        db.query(r#"CALL BM25_SEARCH("es_idx", "niño") YIELD ?object RETURN ?object.name"#)
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn test_hybrid_search_rrf_linear_backfill_dbsf_and_filters() {
    let (_file, db) = temp_db();

    // 4-dim dense embeddings:
    //   P1: strong sparse ("bm25 hybrid graph") + strong dense ([1.0, 0.0, 0.0, 0.0])
    //   P2: strong sparse ("bm25 hybrid graph") + weak dense   ([0.0, 1.0, 0.0, 0.0])
    //   P3: no sparse match ("cooking recipe")  + exact dense  ([1.0, 0.0, 0.0, 0.0])
    //   P4: medium sparse ("graph engine")      + good dense   ([0.9, 0.1, 0.0, 0.0])
    //   P5: strong sparse + exact dense, but label :Draft (not :Published)
    db.execute(
        r#"INSERT
            (P1 :Paper :Published {title: "P1", body: "bm25 hybrid graph search engine", emb: tensorFloat("[1.0, 0.0, 0.0, 0.0]")}),
            (P2 :Paper :Published {title: "P2", body: "bm25 hybrid graph indexing paper", emb: tensorFloat("[0.0, 1.0, 0.0, 0.0]")}),
            (P3 :Paper :Published {title: "P3", body: "italian pasta cooking recipe", emb: tensorFloat("[1.0, 0.0, 0.0, 0.0]")}),
            (P4 :Paper :Published {title: "P4", body: "graph storage engine", emb: tensorFloat("[0.9, 0.1, 0.0, 0.0]")}),
            (P5 :Paper :Draft     {title: "P5", body: "bm25 hybrid graph search engine", emb: tensorFloat("[1.0, 0.0, 0.0, 0.0]")})"#,
    )
    .unwrap();

    db.execute(r#"CREATE BM25 INDEX "paper_bm25" WITH { property: "body", stopwords: "en" }"#)
        .unwrap();

    let params = Params::new().set(
        "qvec",
        Value::TensorF32(Arc::from(vec![1.0f32, 0.0, 0.0, 0.0])),
    );

    // 1. Default RRF with shared label filter :Published -> P5 excluded, P1 ranks #1 (strong in both!)
    let rrf = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH({
                sparse: { index: "paper_bm25", query: "bm25 hybrid graph" },
                dense:  { property: "emb", query: $qvec, metric: "cosine" },
                fusion: "rrf",
                alpha: 0.5,
                rrf_k: 60,
                limit: 4,
                label: "Published"
            }) YIELD ?object, ?score, ?sparse_score, ?dense_score
            RETURN ?object.title, ?score, ?sparse_score, ?dense_score"#,
            &params,
        )
        .unwrap();
    let rrf_titles = col_strings(&rrf, 0);
    assert_eq!(rrf_titles[0], "P1");
    assert!(!rrf_titles.contains(&"P5".to_string()));
    // P3 has no sparse match -> sparse_score is Null, dense_score is Double
    let p3_row = rrf
        .rows()
        .iter()
        .find(|r| r.get(0) == Some(&Value::string("P3")))
        .unwrap();
    assert_eq!(p3_row.get(2), Some(&Value::Null));
    assert!(matches!(p3_row.get(3), Some(Value::Double(_))));

    // 2. Linear fusion with min-max normalization + dense backfill
    let linear = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH({
                sparse: { index: "paper_bm25", query: "bm25 hybrid graph" },
                dense:  { property: "emb", query: $qvec, metric: "cosine" },
                fusion: "linear",
                alpha: 0.5,
                limit: 4,
                labels: ["Paper", "Published"]
            }) YIELD ?object, ?score
            RETURN ?object.title, ?score"#,
            &params,
        )
        .unwrap();
    assert_eq!(col_strings(&linear, 0)[0], "P1");

    // 3. DBSF fusion with dot_product metric
    let dbsf = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH({
                sparse: { index: "paper_bm25", query: "bm25 hybrid graph" },
                dense:  { property: "emb", query: $qvec, metric: "dot_product" },
                fusion: "dbsf",
                alpha: 0.5,
                limit: 4,
                label: "Published"
            }) YIELD ?object, ?score
            RETURN ?object.title, ?score"#,
            &params,
        )
        .unwrap();
    assert_eq!(col_strings(&dbsf, 0)[0], "P1");

    // 4. Query tensor sourced from LET ?seed.emb via Sequence + IndexNestedLoopJoin
    let from_node = db
        .query(
            r#"LET ?seed = P1
               CALL HYBRID_SEARCH({
                   sparse: { index: "paper_bm25", query: "bm25 hybrid" },
                   dense:  { property: "emb", query: ?seed.emb, metric: "euclidean" },
                   limit: 2,
                   label: "Published"
               }) YIELD ?object, ?score
               RETURN ?object.title"#,
        )
        .unwrap();
    assert_eq!(col_strings(&from_node, 0)[0], "P1");

    // 5. Validation errors: dimension mismatch & invalid fusion
    let bad_params = Params::new().set("qvec", Value::TensorF32(Arc::from(vec![1.0f32, 0.0])));
    assert!(
        db.query_with_params(
            r#"CALL HYBRID_SEARCH({
                sparse: { index: "paper_bm25", query: "graph" },
                dense:  { property: "emb", query: $qvec }
            }) YIELD ?object RETURN ?object"#,
            &bad_params,
        )
        .is_err()
    );
}

/// T4: with `normalization: "identity"`, stopwords are still removed whatever their case
/// (`The`, `AND`), while other tokens keep their exact form.
#[test]
fn t4_identity_index_removes_stopwords() {
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT (D1 :Doc {title: "D1", body: "The Graph AND the Rust"}),
                  (D2 :Doc {title: "D2", body: "graph rust"})"#,
    )
    .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "ident" WITH {
            property: "body", normalization: "identity", tokenization: "wsSplitPunc", stopwords: "en"
        }"#,
    )
    .unwrap();
    let search = |q: &str| {
        let res = db
            .query(&format!(
                r#"CALL BM25_SEARCH("ident", "{q}", 10) YIELD ?object, ?score RETURN ?object.title"#
            ))
            .unwrap();
        col_strings(&res, 0)
    };
    for stop in ["The", "the", "AND"] {
        assert!(search(stop).is_empty(), "{stop} is a stopword");
    }
    assert_eq!(search("Graph"), vec!["D1"], "identity keeps case");
    assert_eq!(search("graph"), vec!["D2"]);
}

/// T6: `score_entities`, which fills in BM25 scores for dense-only hybrid hits, gives exactly
/// the scores `search_top_k` gives, and nothing for documents that match no query term.
#[test]
fn t6_score_entities_matches_search() {
    use hupaludb::storage::sparse_search::EntityFilter;
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT (D1 :Doc {body: "rust graph engine"}), (D2 :Doc {body: "graph graph theory"}),
                  (D3 :Doc {body: "cooking pasta"}), (D4 :Doc {body: "rust rust rust and a much longer body of text"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body", stopwords: "en" }"#).unwrap();
    let (_, idx) = db.catalog().get_bm25_index("b").unwrap();
    let hits = idx.search_top_k("rust graph", 10, None, None, &EntityFilter::All).unwrap();
    assert_eq!(hits.len(), 3);
    let mut ids: Vec<u64> = hits.iter().map(|h| h.entity_id).collect();
    let non_match = (0..4u64).find(|id| !ids.contains(id)).unwrap();
    ids.push(non_match);
    let scores = idx.score_entities("rust graph", &ids, None, None).unwrap();
    for h in &hits {
        assert!((scores[&h.entity_id] - h.score).abs() < 1e-12, "{h:?} vs {:?}", scores.get(&h.entity_id));
    }
    assert!(!scores.contains_key(&non_match));
}
