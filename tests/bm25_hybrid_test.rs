use std::sync::Arc;
use tempfile::{NamedTempFile, TempDir};

use tucodb::{BPlusTree, BufferManager, Database, Params, Record, Tensor, Value};

// A folder of its own per test.
fn temp_db() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("bm25.db")).unwrap();
    (dir, db)
}

fn col_strings(res: &tucodb::QueryResult, col: usize) -> Vec<String> {
    res.rows()
        .iter()
        .map(|r| match r.get(col).unwrap() {
            Value::String(s) => s.to_string(),
            other => panic!("expected String at col {}, got {:?}", col, other),
        })
        .collect()
}

fn col_doubles(res: &tucodb::QueryResult, col: usize) -> Vec<f64> {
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
    assert!(
        stats.leaf_pages_count > 30,
        "leaf_pages={}",
        stats.leaf_pages_count
    );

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
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("bm25_persist.db");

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

        let show = db.query("SHOW BM25 INDEX").unwrap();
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
        assert_eq!(db.query("SHOW BM25 INDEX").unwrap().len(), 0);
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
        .query(
            r#"CALL BM25_SEARCH("es_idx", "el para también y los") YIELD ?object RETURN ?object"#,
        )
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
            (P1 :Paper :Published {title: "P1", body: "bm25 hybrid graph search engine", emb: tensor([1.0, 0.0, 0.0, 0.0])}),
            (P2 :Paper :Published {title: "P2", body: "bm25 hybrid graph indexing paper", emb: tensor([0.0, 1.0, 0.0, 0.0])}),
            (P3 :Paper :Published {title: "P3", body: "italian pasta cooking recipe", emb: tensor([1.0, 0.0, 0.0, 0.0])}),
            (P4 :Paper :Published {title: "P4", body: "graph storage engine", emb: tensor([0.9, 0.1, 0.0, 0.0])}),
            (P5 :Paper :Draft     {title: "P5", body: "bm25 hybrid graph search engine", emb: tensor([1.0, 0.0, 0.0, 0.0])})"#,
    )
    .unwrap();

    db.execute(r#"CREATE BM25 INDEX "paper_bm25" WITH { property: "body", stopwords: "en" }"#)
        .unwrap();

    let params = Params::new().set(
        "qvec",
        Value::Tensor(Tensor::F32(Arc::from(vec![1.0f32, 0.0, 0.0, 0.0]))),
    );

    // 1. Default RRF with shared label filter :Published -> P5 excluded, P1 ranks #1 (strong in both!)
    let rrf = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH(
                sparse_index="paper_bm25", sparse_query="bm25 hybrid graph",
                dense_property="emb", dense_query=$qvec, dense_metric="cosine",
                fusion="rrf",
                alpha=0.5,
                rrf_k=60,
                limit=4,
                label="Published"
            ) YIELD ?object, ?score, ?sparse_score, ?dense_score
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
            r#"CALL HYBRID_SEARCH(
                sparse_index="paper_bm25", sparse_query="bm25 hybrid graph",
                dense_property="emb", dense_query=$qvec, dense_metric="cosine",
                fusion="linear",
                alpha=0.5,
                limit=4,
                labels=["Paper", "Published"]
            ) YIELD ?object, ?score
            RETURN ?object.title, ?score"#,
            &params,
        )
        .unwrap();
    assert_eq!(col_strings(&linear, 0)[0], "P1");

    // 3. DBSF fusion with dot_product metric
    let dbsf = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH(
                sparse_index="paper_bm25", sparse_query="bm25 hybrid graph",
                dense_property="emb", dense_query=$qvec, dense_metric="dot_product",
                fusion="dbsf",
                alpha=0.5,
                limit=4,
                label="Published"
            ) YIELD ?object, ?score
            RETURN ?object.title, ?score"#,
            &params,
        )
        .unwrap();
    assert_eq!(col_strings(&dbsf, 0)[0], "P1");

    // 4. Query tensor sourced from LET ?seed.emb via Sequence + IndexNestedLoopJoin
    let from_node = db
        .query(
            r#"LET ?seed = P1
               CALL HYBRID_SEARCH(
                   sparse_index="paper_bm25", sparse_query="bm25 hybrid",
                   dense_property="emb", dense_query=?seed.emb, dense_metric="euclidean",
                   limit=2,
                   label="Published"
               ) YIELD ?object, ?score
               RETURN ?object.title"#,
        )
        .unwrap();
    assert_eq!(col_strings(&from_node, 0)[0], "P1");

    // 5. Validation errors: dimension mismatch & invalid fusion
    let bad_params = Params::new().set(
        "qvec",
        Value::Tensor(Tensor::F32(Arc::from(vec![1.0f32, 0.0]))),
    );
    let err = db
        .query_with_params(
            r#"CALL HYBRID_SEARCH("paper_bm25", "graph", "emb", $qvec)
               YIELD ?object RETURN ?object"#,
            &bad_params,
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not match the dimension"), "{err}");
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
    use tucodb::storage::sparse_search::EntityFilter;
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT (D1 :Doc {body: "rust graph engine"}), (D2 :Doc {body: "graph graph theory"}),
                  (D3 :Doc {body: "cooking pasta"}), (D4 :Doc {body: "rust rust rust and a much longer body of text"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body", stopwords: "en" }"#)
        .unwrap();
    let (_, idx) = db.catalog().get_bm25_index("b").unwrap();
    let hits = idx
        .search_top_k("rust graph", 10, None, None, &EntityFilter::All)
        .unwrap();
    assert_eq!(hits.len(), 3);
    let mut ids: Vec<u64> = hits.iter().map(|h| h.entity_id).collect();
    let non_match = (0..4u64).find(|id| !ids.contains(id)).unwrap();
    ids.push(non_match);
    let scores = idx.score_entities("rust graph", &ids, None, None).unwrap();
    for h in &hits {
        assert!(
            (scores[&h.entity_id] - h.score).abs() < 1e-12,
            "{h:?} vs {:?}",
            scores.get(&h.entity_id)
        );
    }
    assert!(!scores.contains_key(&non_match));
}

/// Phase 0 of the BM25_SCORE plan: every scoring path — unbounded MaxScore, bitset-filtered
/// MaxScore, the selective-seek fast path, `score_entities` and `score_entity_prepared` —
/// must produce bit-identical scores for the same (query, entity), including under k1/b
/// overrides. Multi-term overlaps make the summation order observable.
#[test]
fn phase0_canonical_summation_is_bit_identical_across_paths() {
    use std::collections::HashMap;
    use tucodb::storage::sparse_search::EntityFilter;
    let (_dir, db) = temp_db();

    let vocab = ["alpha", "beta", "gamma", "delta", "epsilon", "zeta"];
    let mut stmts = Vec::new();
    for i in 0..300usize {
        let mut words = Vec::new();
        for k in 0..(i % 5 + 1) {
            words.push(vocab[(i + k * 3) % vocab.len()]);
        }
        if i % 7 == 0 {
            words.push("rareterm");
        }
        stmts.push(format!("(N{} :Doc {{body: \"{}\"}})", i, words.join(" ")));
    }
    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx" WITH { property: "body" }"#)
        .unwrap();
    let (_, idx) = db.catalog().get_bm25_index("idx").unwrap();

    let query = "alpha beta gamma rareterm";
    let all_ids: Vec<u64> = (0..300).collect();
    for (k1, b) in [(None, None), (Some(1.5), Some(0.4))] {
        let all = idx
            .search_top_k(query, usize::MAX, k1, b, &EntityFilter::All)
            .unwrap();
        assert!(all.len() > 256, "need enough hits for the bitset path");
        let by_id: HashMap<u64, f64> = all.iter().map(|h| (h.entity_id, h.score)).collect();

        // Bitset-filtered general MaxScore path: same hits, bit-identical scores.
        let mut sorted_ids: Vec<u64> = by_id.keys().copied().collect();
        sorted_ids.sort_unstable();
        let bitset = idx
            .search_top_k(
                query,
                usize::MAX,
                k1,
                b,
                &EntityFilter::from_sorted_ids(sorted_ids.clone()),
            )
            .unwrap();
        assert_eq!(bitset.len(), all.len());
        for h in &bitset {
            assert_eq!(h.score.to_bits(), by_id[&h.entity_id].to_bits());
        }

        // Selective-seek fast path (< 256 sorted candidate IDs).
        let small: Vec<u64> = sorted_ids.iter().copied().take(100).collect();
        let selective = idx
            .search_top_k(
                query,
                usize::MAX,
                k1,
                b,
                &EntityFilter::SortedIds(Arc::new(small.clone())),
            )
            .unwrap();
        assert!(!selective.is_empty());
        for h in &selective {
            assert!(small.contains(&h.entity_id));
            assert_eq!(h.score.to_bits(), by_id[&h.entity_id].to_bits());
        }

        // Point-probe paths: batch and single-entity, bit-identical to retrieval.
        let scores = idx.score_entities(query, &all_ids, k1, b).unwrap();
        let prepared = idx.prepare_query(query, k1, b).unwrap();
        for &id in &all_ids {
            let single = idx.score_entity_prepared(&prepared, id).unwrap();
            match by_id.get(&id) {
                Some(&retrieval_score) => {
                    assert_eq!(single.to_bits(), retrieval_score.to_bits(), "entity {id}");
                    assert_eq!(
                        scores[&id].to_bits(),
                        retrieval_score.to_bits(),
                        "entity {id}"
                    );
                }
                None => {
                    assert_eq!(single, 0.0, "non-matching entity {id}");
                    assert!(!scores.contains_key(&id), "non-matching entity {id}");
                }
            }
        }
    }
}

/// Phase 1 of the BM25_SCORE plan: declarative scoring semantics (NULL vs 0.0 vs error),
/// bit-identical parity with CALL BM25_SEARCH, k1/b overrides, params, composition with
/// WHERE / ORDER BY / LIMIT / arithmetic, and edge indexes.
#[test]
fn phase1_bm25_score_semantics_and_parity() {
    use std::collections::HashMap;
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT
            (D1 :Doc {body: "rust graph engine"}),
            (D2 :Doc {body: "graph graph theory"}),
            (D3 :Doc {body: "cooking pasta"}),
            (D4 :Doc {body: "the and of"}),
            (D5 :Doc {title: "no body here"}),
            (D6 :Doc {body: 42})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body", stopwords: "en" }"#)
        .unwrap();

    let call_scores = |query: &str| -> HashMap<String, f64> {
        let res = db
            .query(&format!(
                r#"CALL BM25_SEARCH("b", "{query}", 10) YIELD ?object, ?score
                   RETURN ?object.body AS ?body, ?score"#
            ))
            .unwrap();
        res.rows()
            .iter()
            .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
                (Value::String(body), Value::Double(s)) => (body.to_string(), *s),
                other => panic!("unexpected CALL row: {:?}", other),
            })
            .collect()
    };

    // Per-row scores: D1/D2 match bit-for-bit; D3 is indexed with no match (0.0);
    // D4 (all stopwords), D5 (missing property) and D6 (non-string) are NULL.
    let scored = db
        .query(
            r#"MATCH (?d :Doc)
               LET ?s = BM25_SCORE(?d, "b", "rust graph")
               RETURN ?d.body AS ?body, ?s"#,
        )
        .unwrap();
    let rows = scored.rows();
    assert_eq!(rows.len(), 6);
    let expected = call_scores("rust graph");
    for (i, body) in [(0, "rust graph engine"), (1, "graph graph theory")] {
        match rows[i].get(1).unwrap() {
            Value::Double(s) => assert_eq!(s.to_bits(), expected[body].to_bits(), "row {i}"),
            other => panic!("expected Double at row {i}, got {:?}", other),
        }
    }
    assert_eq!(rows[2].get(1).unwrap(), &Value::Double(0.0));
    assert_eq!(rows[3].get(1).unwrap(), &Value::Null);
    assert_eq!(rows[4].get(1).unwrap(), &Value::Null);
    assert_eq!(rows[5].get(1).unwrap(), &Value::Null);

    // k1/b overrides agree bit-for-bit with CALL under the same overrides.
    let over = db
        .query(
            r#"MATCH (?d :Doc)
               LET ?s = BM25_SCORE(?d, "b", "rust graph", 1.5, 0.4)
               RETURN ?d.body AS ?body, ?s"#,
        )
        .unwrap();
    let call_over = db
        .query(
            r#"CALL BM25_SEARCH("b", "rust graph", 10, k1=1.5, b=0.4) YIELD ?object, ?score
               RETURN ?object.body AS ?body, ?score"#,
        )
        .unwrap();
    let over_expected: HashMap<String, f64> = call_over
        .rows()
        .iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(body), Value::Double(s)) => (body.to_string(), *s),
            other => panic!("unexpected CALL row: {:?}", other),
        })
        .collect();
    for (i, body) in [(0, "rust graph engine"), (1, "graph graph theory")] {
        match over.rows()[i].get(1).unwrap() {
            Value::Double(s) => assert_eq!(s.to_bits(), over_expected[body].to_bits()),
            other => panic!("expected Double at row {i}, got {:?}", other),
        }
    }

    // $param query text and dynamic index name.
    let params = Params::new()
        .set("q", Value::string("rust graph"))
        .set("idx", Value::string("b"));
    let pres = db
        .query_with_params(
            r#"MATCH (?d :Doc)
               LET ?s = BM25_SCORE(?d, $idx, $q)
               RETURN ?d.body AS ?body, ?s"#,
            &params,
        )
        .unwrap();
    for (i, body) in [(0, "rust graph engine"), (1, "graph graph theory")] {
        match pres.rows()[i].get(1).unwrap() {
            Value::Double(s) => assert_eq!(s.to_bits(), expected[body].to_bits()),
            other => panic!("expected Double at row {i}, got {:?}", other),
        }
    }

    // WHERE + ORDER BY + LIMIT composition (per-row tier) agrees with CALL top-1,
    // both via LET and via a RETURN alias.
    let top = db
        .query(
            r#"MATCH (?d :Doc)
               LET ?s = BM25_SCORE(?d, "b", "rust graph")
               WHERE ?s > 0
               ORDER BY ?s DESC
               RETURN ?d.body, ?s
               LIMIT 1"#,
        )
        .unwrap();
    let call_top = db
        .query(
            r#"CALL BM25_SEARCH("b", "rust graph", 1) YIELD ?object, ?score
               RETURN ?object.body, ?score"#,
        )
        .unwrap();
    assert_eq!(top.rows().len(), 1);
    assert_eq!(top.rows()[0].get(0), call_top.rows()[0].get(0));
    let aliased = db
        .query(
            r#"MATCH (?d :Doc)
               RETURN ?d.body, BM25_SCORE(?d, "b", "rust graph") AS ?s
               ORDER BY ?s DESC
               LIMIT 1"#,
        )
        .unwrap();
    assert_eq!(aliased.rows()[0].get(0), call_top.rows()[0].get(0));

    // Arithmetic composition: doubling is exact in f64.
    let doubled = db
        .query(
            r#"MATCH (?d :Doc)
               LET ?s = 2.0 * BM25_SCORE(?d, "b", "rust graph")
               RETURN ?d.body AS ?body, ?s"#,
        )
        .unwrap();
    match doubled.rows()[0].get(1).unwrap() {
        Value::Double(s) => {
            assert_eq!(s.to_bits(), (2.0 * expected["rust graph engine"]).to_bits())
        }
        other => panic!("expected Double, got {:?}", other),
    }

    // Errors: unknown index (plan time for a literal), non-string query, invalid k1.
    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d, "nope", "x")"#)
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("BM25 index \"nope\" does not exist"),
        "{err}"
    );
    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d, "b", 42)"#)
        .unwrap_err();
    assert!(err.to_string().contains("query must be a string"), "{err}");
    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d, "b", "x", -1)"#)
        .unwrap_err();
    assert!(
        err.to_string().contains("k1 must be a finite number"),
        "{err}"
    );

    // Edge index: scoring the edge works; scoring a node against it is NULL.
    db.execute(r#"INSERT (D1)-[:REL {note: "rust graph edge"}]->(D2)"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "e" WITH { property: "note", target: "edge" }"#)
        .unwrap();
    let edge_score = db
        .query(
            r#"MATCH (?a)-[?r :REL]->(?b)
               LET ?s = BM25_SCORE(?r, "e", "rust")
               RETURN ?s"#,
        )
        .unwrap();
    match edge_score.rows()[0].get(0).unwrap() {
        Value::Double(s) => assert!(*s > 0.0),
        other => panic!("expected positive Double, got {:?}", other),
    }
    let wrong_kind = db
        .query(
            r#"MATCH (?d :Doc)
               LET ?s = BM25_SCORE(?d, "e", "rust")
               RETURN ?s"#,
        )
        .unwrap();
    for row in wrong_kind.rows() {
        assert_eq!(row.get(0).unwrap(), &Value::Null);
    }
}

/// Phase 2 of the BM25_SCORE plan: the `ORDER BY BM25_SCORE ... DESC LIMIT k [OFFSET o]`
/// rewrite into Bm25SearchScan agrees with the naive per-row plan on score prefixes (exact
/// ties at the LIMIT boundary may pick different entities), and with CALL BM25_SEARCH on
/// ids and scores. Covers labels, pre-LET, params, overrides, OFFSET, ASC and RETURN aliases.
#[test]
fn phase2_bm25_top_k_rewrite_matches_naive_and_call() {
    use std::collections::HashMap;
    let (_dir, db) = temp_db();

    let vocab = [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
    ];
    let mut stmts = Vec::new();
    for i in 0..120usize {
        let mut words = vec![vocab[i % vocab.len()]];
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
        let labels = if i % 4 == 0 { ":Doc :Special" } else { ":Doc" };
        stmts.push(format!(
            "(N{} {} {{id: \"N{}\", body: \"{}\"}})",
            i,
            labels,
            i,
            words.join(" ")
        ));
    }
    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx" WITH { property: "body" }"#)
        .unwrap();

    let q = "alpha beta rareterm ultrarare";
    let id_score = |res: &tucodb::QueryResult| -> Vec<(String, f64)> {
        res.rows()
            .iter()
            .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
                (Value::String(id), Value::Double(s)) => (id.to_string(), *s),
                other => panic!("unexpected row: {:?}", other),
            })
            .collect()
    };

    // 1. Rewritten (single DESC key) vs naive (two keys): identical score prefix, and every
    // returned id carries its exact score in the full naive ranking.
    let rewritten = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let naive = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let rw = id_score(&rewritten);
    let nv = id_score(&naive);
    assert_eq!(rw.len(), 5);
    for i in 0..5 {
        assert_eq!(rw[i].1.to_bits(), nv[i].1.to_bits(), "rank {i}");
    }
    let full = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s"#
        ))
        .unwrap();
    let full_map: HashMap<String, f64> = id_score(&full).into_iter().collect();
    for (id, s) in &rw {
        assert_eq!(s.to_bits(), full_map[id].to_bits(), "id {id}");
    }

    // 2. OFFSET: the rewrite fetches offset+limit and skips; scores match the naive window.
    let off = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5 OFFSET 3"#
        ))
        .unwrap();
    let naive8 = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s LIMIT 8"#
        ))
        .unwrap();
    let off_scores = col_doubles(&off, 1);
    let naive8_scores = col_doubles(&naive8, 1);
    assert_eq!(off_scores.len(), 5);
    for i in 0..5 {
        assert_eq!(off_scores[i].to_bits(), naive8_scores[i + 3].to_bits());
    }

    // 3. Labels: identical ids and scores to CALL with the same label filter.
    let lab = db
        .query(&format!(
            r#"MATCH (?d :Doc :Special) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let call_lab = db
        .query(&format!(
            r#"CALL BM25_SEARCH("idx", "{q}", 5, label="Special") YIELD ?object, ?score
               RETURN ?object.id, ?score"#
        ))
        .unwrap();
    assert_eq!(id_score(&lab), id_score(&call_lab));

    // 4. Pre-LET query variable + BM25_SCORE directly as the sort expression (no LET score).
    let pre = db
        .query(&format!(
            r#"LET ?q = "{q}"
               MATCH (?d :Doc)
               ORDER BY BM25_SCORE(?d, "idx", ?q) DESC
               RETURN ?d.id
               LIMIT 5"#
        ))
        .unwrap();
    let call5 = db
        .query(&format!(
            r#"CALL BM25_SEARCH("idx", "{q}", 5) YIELD ?object, ?score
               RETURN ?object.id, ?score"#
        ))
        .unwrap();
    assert_eq!(col_strings(&pre, 0), col_strings(&call5, 0));

    // 5. $param query text.
    let params = Params::new().set("q", Value::string(q));
    let pres = db
        .query_with_params(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", $q)
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#,
            &params,
        )
        .unwrap();
    assert_eq!(id_score(&pres), id_score(&call5));

    // 6. k1/b overrides through the rewrite match CALL under the same overrides.
    let over = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}", 1.5, 0.4)
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let call_over = db
        .query(&format!(
            r#"CALL BM25_SEARCH("idx", "{q}", 5, k1=1.5, b=0.4) YIELD ?object, ?score
               RETURN ?object.id, ?score"#
        ))
        .unwrap();
    assert_eq!(id_score(&over), id_score(&call_over));

    // 7. ASC is not rewritten (MaxScore is DESC-only) and stays correct.
    let asc = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s ASC RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let asc_naive = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}")
               ORDER BY ?s ASC, ?d.id RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let a = col_doubles(&asc, 1);
    let an = col_doubles(&asc_naive, 1);
    for i in 0..5 {
        assert_eq!(a[i].to_bits(), an[i].to_bits());
    }

    // 8. The sort expression projected in RETURN is re-evaluated per returned row and
    // matches the retrieval scores bit-for-bit.
    let proj = db
        .query(&format!(
            r#"MATCH (?d :Doc)
               ORDER BY BM25_SCORE(?d, "idx", "{q}") DESC
               RETURN ?d.id, BM25_SCORE(?d, "idx", "{q}") AS ?s
               LIMIT 5"#
        ))
        .unwrap();
    assert_eq!(id_score(&proj), id_score(&call5));
}

/// Phase 4 of the BM25_SCORE plan: the `WHERE BM25_SCORE(...) > t` fixed-floor rewrite
/// agrees exactly with the naive per-row filter (as sets, bit-identical scores), alone and
/// combined with ORDER BY/LIMIT, in flipped and inclusive forms, with labels and overrides.
#[test]
fn phase4_threshold_rewrite_matches_naive_filter() {
    let (_dir, db) = temp_db();
    let vocab = [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa",
    ];
    let mut stmts = Vec::new();
    for i in 0..120usize {
        let mut words = vec![vocab[i % vocab.len()]];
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
        let labels = if i % 4 == 0 { ":Doc :Special" } else { ":Doc" };
        stmts.push(format!(
            "(N{} {} {{id: \"N{}\", body: \"{}\"}})",
            i,
            labels,
            i,
            words.join(" ")
        ));
    }
    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx" WITH { property: "body" }"#)
        .unwrap();
    let q = "alpha beta rareterm ultrarare";

    let sorted_pairs = |res: &tucodb::QueryResult| -> Vec<(String, u64)> {
        let mut v: Vec<(String, u64)> = res
            .rows()
            .iter()
            .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
                (Value::String(id), Value::Double(s)) => (id.to_string(), s.to_bits()),
                other => panic!("unexpected row: {:?}", other),
            })
            .collect();
        v.sort();
        v
    };

    // WHERE-only, expression directly in predicate and RETURN. `+ 0` on the naive side's
    // threshold defeats the rewrite (non-literal RHS) without changing semantics.
    for (op, t) in [(">", "0"), (">", "0.5"), (">=", "0.7"), (">", "1.5")] {
        let rewritten = db
            .query(&format!(
                r#"MATCH (?d :Doc) WHERE BM25_SCORE(?d, "idx", "{q}") {op} {t}
                   RETURN ?d.id, BM25_SCORE(?d, "idx", "{q}") AS ?s"#
            ))
            .unwrap();
        let naive = db
            .query(&format!(
                r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}") WHERE ?s {op} {t} + 0
                   RETURN ?d.id, ?s"#
            ))
            .unwrap();
        assert!(!rewritten.is_empty(), "op {op} t {t}");
        assert_eq!(
            sorted_pairs(&rewritten),
            sorted_pairs(&naive),
            "op {op} t {t}"
        );
    }

    // Flipped literal form: t < score.
    let flipped = db
        .query(&format!(
            r#"MATCH (?d :Doc) WHERE 0.5 < BM25_SCORE(?d, "idx", "{q}")
               RETURN ?d.id, BM25_SCORE(?d, "idx", "{q}") AS ?s"#
        ))
        .unwrap();
    let naive = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}") WHERE ?s > 0.5 + 0
               RETURN ?d.id, ?s"#
        ))
        .unwrap();
    assert_eq!(sorted_pairs(&flipped), sorted_pairs(&naive));

    // LET + WHERE + ORDER BY DESC + LIMIT: the TopK path peels the WHERE into the floor.
    let combined = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}") WHERE ?s > 0.5
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let naive_top = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}") WHERE ?s > 0.5 + 0
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s LIMIT 5"#
        ))
        .unwrap();
    let cs = col_doubles(&combined, 1);
    let ns = col_doubles(&naive_top, 1);
    assert_eq!(cs.len(), 5);
    for i in 0..5 {
        assert_eq!(cs[i].to_bits(), ns[i].to_bits(), "rank {i}");
    }

    // Labels + k1/b overrides through the threshold rewrite.
    let lab = db
        .query(&format!(
            r#"MATCH (?d :Doc :Special) WHERE BM25_SCORE(?d, "idx", "{q}", 1.5, 0.4) > 0.5
               RETURN ?d.id, BM25_SCORE(?d, "idx", "{q}", 1.5, 0.4) AS ?s"#
        ))
        .unwrap();
    let lab_naive = db
        .query(&format!(
            r#"MATCH (?d :Doc :Special) LET ?s = BM25_SCORE(?d, "idx", "{q}", 1.5, 0.4)
               WHERE ?s > 0.5 + 0 RETURN ?d.id, ?s"#
        ))
        .unwrap();
    assert_eq!(sorted_pairs(&lab), sorted_pairs(&lab_naive));

    // Inclusive zero keeps the per-row path: indexed 0.0 rows must survive the filter.
    let inc0 = db
        .query(&format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx", "{q}") WHERE ?s >= 0
               RETURN ?d.id, ?s"#
        ))
        .unwrap();
    assert_eq!(inc0.len(), 120);
}

/// Phase 4: REINDEX rebuilds term-stats bounds loosened by updates; retrieval results stay
/// bit-identical; rollback restores the pre-statement state; unknown/non-BM25 names error.
#[test]
fn phase4_reindex_restores_tight_bounds() {
    use std::collections::HashMap;
    use tucodb::Record;
    use tucodb::storage::sparse_search::EntityFilter;
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT
            (D1 :Doc {body: "alpha beta"}),
            (D2 :Doc {body: "alpha alpha gamma"}),
            (D3 :Doc {body: "beta"}),
            (D4 :Doc {body: "gamma delta epsilon"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx" WITH { property: "body" }"#)
        .unwrap();
    db.execute(r#"CREATE TEXT INDEX "txt" WITH { property: "body" }"#)
        .unwrap();

    let read_stats = |db: &tucodb::Database| -> HashMap<u32, (u16, u16)> {
        let (_, idx) = db.catalog().get_bm25_index("idx").unwrap();
        idx.term_stats
            .get_range(&Record::new([0u8; 8]), &Record::new([0xFFu8; 8]))
            .unwrap()
            .map(|r| {
                let rec = r.unwrap();
                let b = rec.as_bytes();
                (
                    u32::from_be_bytes(b[0..4].try_into().unwrap()),
                    (
                        u16::from_be_bytes(b[4..6].try_into().unwrap()),
                        u16::from_be_bytes(b[6..8].try_into().unwrap()),
                    ),
                )
            })
            .collect()
    };
    let tight_from_postings = |db: &tucodb::Database| -> HashMap<u32, (u16, u16)> {
        let (_, idx) = db.catalog().get_bm25_index("idx").unwrap();
        idx.compute_term_bounds().unwrap()
    };
    let hits = |db: &tucodb::Database| -> Vec<(u64, u64)> {
        let (_, idx) = db.catalog().get_bm25_index("idx").unwrap();
        idx.search_top_k(
            "alpha beta gamma",
            usize::MAX,
            None,
            None,
            &EntityFilter::All,
        )
        .unwrap()
        .into_iter()
        .map(|h| (h.entity_id, h.score.to_bits()))
        .collect()
    };

    assert_eq!(read_stats(&db), tight_from_postings(&db));

    // Loosen the bounds: grow a tf past the old max, then delete the shortest doc.
    db.execute(
        r#"MATCH (?d :Doc {body: "alpha beta"})
           SET ?d.body = "alpha alpha alpha alpha alpha beta""#,
    )
    .unwrap();
    db.execute(r#"MATCH (?d :Doc {body: "beta"}) DELETE ?d"#)
        .unwrap();
    let loose = read_stats(&db);
    let tight = tight_from_postings(&db);
    assert_ne!(loose, tight, "updates must loosen the bounds");
    let hits_loose = hits(&db);

    let summary = db.execute(r#"REINDEX "idx""#).unwrap();
    assert_eq!(summary.indexes_reindexed, 1);
    assert_eq!(read_stats(&db), tight, "REINDEX must restore exact bounds");
    assert_eq!(hits(&db), hits_loose, "results must not change");

    // Errors: unknown index, non-BM25 index.
    let err = db.execute(r#"REINDEX "missing""#).unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");
    let err = db.execute(r#"REINDEX "txt""#).unwrap_err();
    assert!(err.to_string().contains("BM25 indexes only"), "{err}");

    // Rollback restores the loosened stats and keeps retrieval working.
    db.execute(
        r#"MATCH (?d :Doc {body: "alpha alpha gamma"})
           SET ?d.body = "gamma gamma gamma gamma gamma gamma delta""#,
    )
    .unwrap();
    let loose2 = read_stats(&db);
    assert_ne!(loose2, tight_from_postings(&db));
    let mut tx = db.begin_write().unwrap();
    tx.execute(r#"REINDEX "idx""#).unwrap();
    assert_eq!(read_stats(&db), tight_from_postings(&db));
    tx.rollback().unwrap();
    assert_eq!(read_stats(&db), loose2, "rollback must restore old stats");
    assert!(!hits(&db).is_empty());

    // Commit persists the rebuild.
    let mut tx = db.begin_write().unwrap();
    tx.execute(r#"REINDEX "idx""#).unwrap();
    tx.commit().unwrap();
    assert_eq!(read_stats(&db), tight_from_postings(&db));
}

/// Phase 5 of the BM25_SCORE plan: the blocks backend (backend kind 2) is indistinguishable
/// from the B+Tree backend — bit-identical hits and scores on top-k, threshold and point
/// scoring, before and after randomized inserts/updates/deletes (block splits, in-place
/// rewrites, emptied-block page reclamation), plus REINDEX and rollback.
#[test]
fn phase5_blocks_backend_matches_bpt_under_updates() {
    use tucodb::storage::sparse_search::EntityFilter;
    let (_dir, db) = temp_db();
    // Two indexes on the same property: both live hooks receive every mutation.
    db.execute(r#"CREATE BM25 INDEX "bpt" WITH { property: "body" }"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "blk" WITH { property: "body", backend: "blocks" }"#)
        .unwrap();

    let vocab = [
        "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta",
    ];
    let seed = std::cell::Cell::new(0x1234_5678_9abc_def0u64);
    let rnd = || {
        seed.set(
            seed.get()
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407),
        );
        (seed.get() >> 33) as usize
    };
    let text = || {
        let n = 1 + rnd() % 12;
        (0..n)
            .map(|_| vocab[rnd() % vocab.len()])
            .collect::<Vec<_>>()
            .join(" ")
    };

    // 400 docs over 8 terms -> several blocks per term (>128 postings each).
    let mut stmts = Vec::new();
    for i in 0..400usize {
        stmts.push(format!(
            "(N{} :Doc {{id: \"N{}\", body: \"{}\"}})",
            i,
            i,
            text()
        ));
    }
    db.execute(&format!("INSERT {}", stmts.join(", "))).unwrap();

    let compare = |db: &tucodb::Database, label: &str| {
        let (_, bpt) = db.catalog().get_bm25_index("bpt").unwrap();
        let (_, blk) = db.catalog().get_bm25_index("blk").unwrap();
        let assert_hits = |a: &[tucodb::storage::sparse_search::Bm25SearchHit],
                           b: &[tucodb::storage::sparse_search::Bm25SearchHit],
                           ctx: &str| {
            assert_eq!(a.len(), b.len(), "{label} {ctx}: hit count");
            for (x, y) in a.iter().zip(b) {
                assert_eq!(x.entity_id, y.entity_id, "{label} {ctx}: entity");
                assert_eq!(x.score.to_bits(), y.score.to_bits(), "{label} {ctx}: score");
            }
        };
        for q in ["alpha", "alpha beta gamma", "theta epsilon alpha delta"] {
            for k in [1usize, 10, 1000] {
                let a = bpt
                    .search_top_k(q, k, None, None, &EntityFilter::All)
                    .unwrap();
                let b = blk
                    .search_top_k(q, k, None, None, &EntityFilter::All)
                    .unwrap();
                assert_hits(&a, &b, &format!("topk q={q} k={k}"));
            }
            for (t, inc) in [(0.0, false), (0.5, false), (1.0, true)] {
                let a = bpt
                    .search_above_threshold(q, t, inc, None, None, &EntityFilter::All)
                    .unwrap();
                let b = blk
                    .search_above_threshold(q, t, inc, None, None, &EntityFilter::All)
                    .unwrap();
                assert_hits(&a, &b, &format!("threshold q={q} t={t} inc={inc}"));
            }
            let a = bpt
                .search_top_k(q, 50, Some(1.5), Some(0.4), &EntityFilter::All)
                .unwrap();
            let b = blk
                .search_top_k(q, 50, Some(1.5), Some(0.4), &EntityFilter::All)
                .unwrap();
            assert_hits(&a, &b, &format!("overrides q={q}"));
        }
        // Point scores, including entities that are absent from the index.
        let pa = bpt.prepare_query("alpha beta", None, None).unwrap();
        let pb = blk.prepare_query("alpha beta", None, None).unwrap();
        for eid in [0u64, 1, 7, 100, 399, 450, 9999] {
            assert_eq!(
                bpt.score_entity_prepared(&pa, eid).unwrap().to_bits(),
                blk.score_entity_prepared(&pb, eid).unwrap().to_bits(),
                "{label} point eid={eid}"
            );
        }
        bpt.check_doc_frequencies().unwrap();
        blk.check_doc_frequencies().unwrap();
    };

    compare(&db, "initial");

    // Randomized SET / INSERT / DELETE batches.
    for step in 0..60usize {
        let id = rnd() % 460;
        match rnd() % 3 {
            0 => {
                db.execute(&format!(
                    "MATCH (?d :Doc {{id: \"N{id}\"}}) SET ?d.body = \"{}\"",
                    text()
                ))
                .unwrap();
            }
            1 => {
                db.execute(&format!(
                    "INSERT (N{id} :Doc {{id: \"N{id}\", body: \"{}\"}})",
                    text()
                ))
                .unwrap();
            }
            _ => {
                db.execute(&format!("MATCH (?d :Doc {{id: \"N{id}\"}}) DELETE ?d"))
                    .unwrap();
            }
        }
        compare(&db, &format!("step {step}"));
    }

    // Deterministic block emptying: a unique term lives in one small block; deleting all
    // its documents must free the block page and keep both backends identical.
    db.execute(
        r#"INSERT (S1 :Doc {id: "S1", body: "singlet"}), (S2 :Doc {id: "S2", body: "singlet"})"#,
    )
    .unwrap();
    compare(&db, "singlet inserted");
    db.execute(r#"MATCH (?d :Doc {id: "S1"}) DELETE ?d"#)
        .unwrap();
    db.execute(r#"MATCH (?d :Doc {id: "S2"}) DELETE ?d"#)
        .unwrap();
    compare(&db, "singlet emptied");

    // REINDEX on the blocks backend: bounds tighten, results unchanged.
    let (_, blk) = db.catalog().get_bm25_index("blk").unwrap();
    let before = blk
        .search_top_k("alpha beta", 20, None, None, &EntityFilter::All)
        .unwrap();
    db.execute(r#"REINDEX "blk""#).unwrap();
    let (_, blk) = db.catalog().get_bm25_index("blk").unwrap();
    assert_eq!(blk.compute_term_bounds().unwrap(), {
        let (_, bpt) = db.catalog().get_bm25_index("bpt").unwrap();
        bpt.compute_term_bounds().unwrap()
    });
    let after = blk
        .search_top_k("alpha beta", 20, None, None, &EntityFilter::All)
        .unwrap();
    assert_eq!(before.len(), after.len());
    for (x, y) in before.iter().zip(&after) {
        assert_eq!(x.entity_id, y.entity_id);
        assert_eq!(x.score.to_bits(), y.score.to_bits());
    }
    compare(&db, "after reindex");

    // Rollback of a mixed batch restores both backends identically.
    let mut tx = db.begin_write().unwrap();
    tx.execute(r#"MATCH (?d :Doc {id: "N0"}) SET ?d.body = "rollback probe""#)
        .unwrap();
    tx.execute(r#"MATCH (?d :Doc {id: "N1"}) DELETE ?d"#)
        .unwrap();
    tx.execute(r#"INSERT (RB :Doc {id: "RB", body: "rollback probe"})"#)
        .unwrap();
    tx.rollback().unwrap();
    compare(&db, "after rollback");
}

/// Phase 6 of the BM25_SCORE plan: stemming conflates morphological variants at index and
/// query time (EN Porter, ES simplified), stopwords still filter before stemming, scores
/// stay bit-identical across scoring paths, config v3 survives reopen, and v1/v2 config
/// payloads decode with the new fields defaulted.
#[test]
fn phase6_stemming_retrieves_variants() {
    use tucodb::storage::sparse_search::{Bm25Backend, Bm25Config, EntityFilter, StemmerType};
    let (dir, db) = temp_db();

    db.execute(
        r#"INSERT
            (D1 :Doc {title: "T1", body: "running"}),
            (D2 :Doc {title: "T2", body: "runs"}),
            (D3 :Doc {title: "T3", body: "run"}),
            (D4 :Doc {title: "T4", body: "cooking"}),
            (D5 :Doc {title: "T5", body: "running shoes"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "plain" WITH { property: "body" }"#)
        .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "stem" WITH { property: "body", stopwords: "en", stemmer: "en" }"#,
    )
    .unwrap();

    let titles = |res: &tucodb::QueryResult| -> Vec<String> { col_strings(res, 0) };

    // Stemmed index: query "run" (and the variant "running") retrieve all run-forms.
    for q in ["run", "running", "runs"] {
        let res = db
            .query(&format!(
                r#"CALL BM25_SEARCH("stem", "{q}", 10) YIELD ?object, ?score
                   RETURN ?object.title ORDER BY ?score DESC"#
            ))
            .unwrap();
        assert_eq!(titles(&res), ["T1", "T2", "T3", "T5"], "query {q}");
    }
    // Plain index: only the exact form matches.
    let res = db
        .query(r#"CALL BM25_SEARCH("plain", "run", 10) YIELD ?object RETURN ?object.title"#)
        .unwrap();
    assert_eq!(titles(&res), ["T3"]);

    // Stopwords filter before stemming ("the running" -> run).
    let res = db
        .query(r#"CALL BM25_SEARCH("stem", "the running", 10) YIELD ?object RETURN ?object.title"#)
        .unwrap();
    assert_eq!(titles(&res).len(), 4);

    // BM25_SCORE per-row scoring is bit-identical to retrieval on the stemmed index.
    let (_, idx) = db.catalog().get_bm25_index("stem").unwrap();
    let hits = idx
        .search_top_k("run", usize::MAX, None, None, &EntityFilter::All)
        .unwrap();
    let prepared = idx.prepare_query("run", None, None).unwrap();
    for h in &hits {
        assert_eq!(
            idx.score_entity_prepared(&prepared, h.entity_id)
                .unwrap()
                .to_bits(),
            h.score.to_bits()
        );
    }
    let res = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "stem", "run")
               WHERE ?s > 0 RETURN ?d.title ORDER BY ?s DESC"#,
        )
        .unwrap();
    assert_eq!(titles(&res), ["T1", "T2", "T3", "T5"]);

    // Spanish: casa/casas and gato/gatos conflate; ñ survives.
    db.execute(
        r#"INSERT
            (E1 :Nota {titulo: "N1", cuerpo: "casas"}),
            (E2 :Nota {titulo: "N2", cuerpo: "casa"}),
            (E3 :Nota {titulo: "N3", cuerpo: "gatos"}),
            (E4 :Nota {titulo: "N4", cuerpo: "niños"})"#,
    )
    .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "es" WITH { property: "cuerpo", stopwords: "es", stemmer: "es" }"#,
    )
    .unwrap();
    let res = db
        .query(r#"CALL BM25_SEARCH("es", "casa", 10) YIELD ?object RETURN ?object.titulo"#)
        .unwrap();
    assert_eq!(titles(&res), ["N1", "N2"]);
    let res = db
        .query(r#"CALL BM25_SEARCH("es", "gato", 10) YIELD ?object RETURN ?object.titulo"#)
        .unwrap();
    assert_eq!(titles(&res), ["N3"]);
    let res = db
        .query(r#"CALL BM25_SEARCH("es", "niño", 10) YIELD ?object RETURN ?object.titulo"#)
        .unwrap();
    assert_eq!(titles(&res), ["N4"]);

    // Invalid stemmer option errors.
    let err = db
        .execute(r#"CREATE BM25 INDEX "bad" WITH { property: "body", stemmer: "klingon" }"#)
        .unwrap_err();
    assert!(err.to_string().contains("Invalid stemmer"), "{err}");

    // Config v3 round-trips; v1/v2 payloads decode with new fields defaulted.
    let cfg = Bm25Config::default()
        .with_backend(Bm25Backend::Blocks)
        .with_stemmer(StemmerType::English);
    assert_eq!(Bm25Config::decode(&cfg.encode()).unwrap(), cfg);
    let mut v1 = cfg.encode();
    v1[4] = 1;
    v1.truncate(24);
    let dec1 = Bm25Config::decode(&v1).unwrap();
    assert_eq!(dec1.backend, Bm25Backend::Bpt);
    assert_eq!(dec1.stemmer, StemmerType::None);
    let mut v2 = cfg.encode();
    v2[4] = 2;
    v2.truncate(25);
    let dec2 = Bm25Config::decode(&v2).unwrap();
    assert_eq!(dec2.backend, Bm25Backend::Blocks);
    assert_eq!(dec2.stemmer, StemmerType::None);

    // Reopen: the stemmed index keeps stemming (config persisted as v3).
    let path = dir.path().join("bm25.db");
    drop(idx); // release the buffer manager's file handle before reopening
    drop(db);
    let db = tucodb::Database::open(&path).unwrap();
    let res = db
        .query(r#"CALL BM25_SEARCH("stem", "running", 10) YIELD ?object RETURN ?object.title"#)
        .unwrap();
    assert_eq!(titles(&res).len(), 4);
}

#[test]
fn test_show_indexes_mixed_metadata_live_stats_and_persistence() {
    use std::collections::BTreeMap;
    use tucodb::catalog::{IndexKind, IndexTarget, SecondaryIndexMeta};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("show_indexes.db");

    {
        let db = Database::create(&path).unwrap();

        // 1. Empty database returns 0 rows with the 6 expected headers
        let empty = db.query("SHOW INDEX").unwrap();
        assert_eq!(
            empty.columns(),
            &[
                "?name",
                "?type",
                "?target",
                "?property",
                "?options",
                "?stats"
            ]
        );
        assert_eq!(empty.len(), 0);

        // 2. Populate nodes and edges, create mixed TEXT and BM25 indexes
        db.execute(
            r#"INSERT
                (P1 :Article {title: "Rust Graph Engine", body: "rust graph database engine"}),
                (P2 :Article {title: "Search Systems", body: "the sparse search and ranking"}),
                (P1)-[:Cites {note: "primary citation"}]->(P2)"#,
        )
        .unwrap();

        db.execute(
            r#"CREATE TEXT INDEX "title_text" WITH {
                property: "title",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc"
            }"#,
        )
        .unwrap();
        db.execute(
            r#"CREATE BM25 INDEX "body_bm25" WITH {
                property: "body",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc",
                stopwords: "en",
                k1: 1.5,
                b: 0.6
            }"#,
        )
        .unwrap();
        db.execute(
            r#"CREATE TEXT INDEX "note_edge_text" WITH {
                property: "note",
                target: "edge",
                normalization: "identity",
                tokenization: "wsKeepPunc"
            }"#,
        )
        .unwrap();

        // Register a placeholder secondary index of another kind to verify generic handling
        db.register_secondary_index(SecondaryIndexMeta::new(
            "custom_hnsw",
            IndexKind::VectorHnsw,
            IndexTarget::NodeProperty,
            "embedding",
        ))
        .unwrap();

        let res = db.query("SHOW INDEX").unwrap();
        assert_eq!(res.len(), 4);

        // Row 0: title_text (TEXT on node)
        let r0 = &res.rows()[0];
        assert_eq!(r0.get_by_name("name"), Some(&Value::string("title_text")));
        assert_eq!(r0.get_by_name("type"), Some(&Value::string("TEXT")));
        assert_eq!(r0.get_by_name("target"), Some(&Value::string("node")));
        assert_eq!(r0.get_by_name("property"), Some(&Value::string("title")));
        assert_eq!(
            r0.get_by_name("options"),
            Some(&Value::dict(BTreeMap::from([
                ("normalization".to_string(), Value::string("nfkdCasefold")),
                ("tokenization".to_string(), Value::string("wsSplitPunc")),
            ])))
        );
        assert_eq!(
            r0.get_by_name("stats"),
            Some(&Value::dict(BTreeMap::from([
                ("indexed_elements".to_string(), Value::Int(2)),
                ("indexed_tokens".to_string(), Value::Int(5)),
            ])))
        );

        // Row 1: body_bm25 (BM25 on node)
        let r1 = &res.rows()[1];
        assert_eq!(r1.get_by_name("name"), Some(&Value::string("body_bm25")));
        assert_eq!(r1.get_by_name("type"), Some(&Value::string("BM25")));
        assert_eq!(r1.get_by_name("target"), Some(&Value::string("node")));
        assert_eq!(r1.get_by_name("property"), Some(&Value::string("body")));
        assert_eq!(
            r1.get_by_name("options"),
            Some(&Value::dict(BTreeMap::from([
                ("b".to_string(), Value::Double(0.6)),
                ("backend".to_string(), Value::string("bpt")),
                ("k1".to_string(), Value::Double(1.5)),
                ("normalization".to_string(), Value::string("nfkdCasefold")),
                ("stemmer".to_string(), Value::string("none")),
                ("stopwords".to_string(), Value::string("en")),
                ("tokenization".to_string(), Value::string("wsSplitPunc")),
            ])))
        );
        // P1: 4 tokens ("rust", "graph", "database", "engine"); P2: 3 non-stopword tokens ("sparse", "search", "ranking")
        assert_eq!(
            r1.get_by_name("stats"),
            Some(&Value::dict(BTreeMap::from([
                ("indexed_elements".to_string(), Value::Int(2)),
                ("total_tokens".to_string(), Value::Int(7)),
            ])))
        );

        // Row 2: note_edge_text (TEXT on edge)
        let r2 = &res.rows()[2];
        assert_eq!(
            r2.get_by_name("name"),
            Some(&Value::string("note_edge_text"))
        );
        assert_eq!(r2.get_by_name("type"), Some(&Value::string("TEXT")));
        assert_eq!(r2.get_by_name("target"), Some(&Value::string("edge")));
        assert_eq!(r2.get_by_name("property"), Some(&Value::string("note")));
        assert_eq!(
            r2.get_by_name("options"),
            Some(&Value::dict(BTreeMap::from([
                ("normalization".to_string(), Value::string("identity")),
                ("tokenization".to_string(), Value::string("wsKeepPunc")),
            ])))
        );
        assert_eq!(
            r2.get_by_name("stats"),
            Some(&Value::dict(BTreeMap::from([
                ("indexed_elements".to_string(), Value::Int(1)),
                ("indexed_tokens".to_string(), Value::Int(2)),
            ])))
        );

        // Row 3: custom_hnsw (generic placeholder)
        let r3 = &res.rows()[3];
        assert_eq!(r3.get_by_name("name"), Some(&Value::string("custom_hnsw")));
        assert_eq!(r3.get_by_name("type"), Some(&Value::string("VECTOR_HNSW")));
        assert_eq!(r3.get_by_name("target"), Some(&Value::string("node")));
        assert_eq!(
            r3.get_by_name("property"),
            Some(&Value::string("embedding"))
        );
        assert_eq!(
            r3.get_by_name("options"),
            Some(&Value::dict(BTreeMap::new()))
        );
        assert_eq!(r3.get_by_name("stats"), Some(&Value::dict(BTreeMap::new())));

        // 3. Live stats reflect subsequent mutations
        db.execute(r#"INSERT (P3 :Article {title: "New Paper", body: "graph index"})"#)
            .unwrap();
        let after_insert = db.query("SHOW INDEX").unwrap();
        assert_eq!(
            after_insert.rows()[0].get_by_name("stats"),
            Some(&Value::dict(BTreeMap::from([
                ("indexed_elements".to_string(), Value::Int(3)),
                ("indexed_tokens".to_string(), Value::Int(7)),
            ])))
        );
        assert_eq!(
            after_insert.rows()[1].get_by_name("stats"),
            Some(&Value::dict(BTreeMap::from([
                ("indexed_elements".to_string(), Value::Int(3)),
                ("total_tokens".to_string(), Value::Int(9)),
            ])))
        );

        // 4. EXPLAIN ANALYZE SHOW INDEX
        let explain = db.explain("SHOW INDEX", true).unwrap();
        let explain_str = explain.to_string();
        assert!(explain_str.contains("OpShowIndexes"));
        assert!(explain_str.contains("ShowIndexes"));
        assert_eq!(explain.result_rows, Some(4));
    }

    // 5. Persistence across reopen + DROP removes entry
    {
        let db = Database::open(&path).unwrap();
        let reopened = db.query("SHOW INDEX").unwrap();
        assert_eq!(reopened.len(), 4);
        assert_eq!(
            col_strings(&reopened, 0),
            vec!["title_text", "body_bm25", "note_edge_text", "custom_hnsw"]
        );

        db.execute(r#"DROP TEXT INDEX "title_text""#).unwrap();
        db.execute(r#"DROP BM25 INDEX "body_bm25""#).unwrap();
        let remaining = db.query("SHOW INDEX").unwrap();
        assert_eq!(
            col_strings(&remaining, 0),
            vec!["note_edge_text", "custom_hnsw"]
        );
    }
}

#[test]
fn test_hybrid_search_cosine_similarity_metric() {
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT
            (D1 :Doc {body: "graph database engine", emb: tensor([1.0, 0.0, 0.0])}),
            (D2 :Doc {body: "graph storage btree", emb: tensor([0.0, 1.0, 0.0])}),
            (D3 :Doc {body: "unrelated topic", emb: tensor([0.8, 0.6, 0.0])}),
            (D4 :Doc {body: "zero vector", emb: tensor([0.0, 0.0, 0.0])})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "body_bm25" WITH { property: "body" }"#)
        .unwrap();

    let run = |metric: &str| {
        db.query(&format!(
            r#"CALL HYBRID_SEARCH(
                sparse_index="body_bm25", sparse_query="graph",
                dense_property="emb", dense_query=tensor([1.0, 0.0, 0.0]), dense_metric="{metric}",
                fusion="linear",
                alpha=0.5,
                limit=4
            ) YIELD ?object, ?score, ?dense_score
            RETURN ?object, ?score, ?dense_score"#
        ))
        .unwrap()
    };

    let by_dist = run("cosine");
    let by_sim = run("cosine_similarity");
    assert_eq!(by_dist.len(), by_sim.len());
    assert_eq!(by_sim.len(), 3);

    for (rd, rs) in by_dist.rows().iter().zip(by_sim.rows().iter()) {
        assert_eq!(rd.get(0), rs.get(0));
        let (Value::Double(sd), Value::Double(ss)) = (rd.get(1).unwrap(), rs.get(1).unwrap())
        else {
            panic!("expected Double scores");
        };
        assert!(
            (sd - ss).abs() < 1e-12,
            "fused score mismatch: {sd} vs {ss}"
        );

        let (Value::Double(dd), Value::Double(ds)) = (rd.get(2).unwrap(), rs.get(2).unwrap())
        else {
            panic!("expected Double dense_scores");
        };
        assert!(
            ((1.0 - dd) - ds).abs() < 1e-12,
            "dense_score mismatch: dist={dd}, sim={ds}"
        );
    }
}

/// Regression tests covering BM25 review findings:
/// - Unfiltered `ORDER BY BM25_SCORE(...) DESC LIMIT k [OFFSET o]` backfills `0.0` then
///   `NULL` rows when fewer than `k + offset` entities have positive scores.
/// - `WHERE ?s > 0 ORDER BY ?s DESC LIMIT k` and `WHERE ?s > t ORDER BY ?s DESC LIMIT k`
///   route through bounded floor-aware Top-K without backfilling zeros/nulls.
/// - `LIMIT 0` / `LIMIT 0 OFFSET N` return 0 rows.
/// - `SHOW INDEX` surfaces `backend` and `stemmer` in `?options`.
#[test]
fn review_regression_bm25_top_k_backfill_and_threshold_floor() {
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT
            (D1 :Doc {id: "D1", body: "rust graph engine"}),
            (D2 :Doc {id: "D2", body: "rust systems"}),
            (D3 :Doc {id: "D3", body: "cooking pasta"}),
            (D4 :Doc {id: "D4", body: "gardening flowers"}),
            (D5 :Doc {id: "D5", body: "the and of"}),
            (D6 :Doc {id: "D6"})"#,
    )
    .unwrap();
    db.execute(
        r#"CREATE BM25 INDEX "b" WITH { property: "body", stopwords: "en", backend: "blocks", stemmer: "en" }"#,
    )
    .unwrap();

    // SHOW INDEX reports backend and stemmer in ?options.
    let show = db.query("SHOW INDEX").unwrap();
    let opts = show.rows()[0].get_by_name("options").unwrap();
    let Value::Dict(map) = opts else {
        panic!("expected options Dict, got {opts:?}");
    };
    assert_eq!(map.get("backend"), Some(&Value::string("blocks")));
    assert_eq!(map.get("stemmer"), Some(&Value::string("en")));

    let score_col = |res: &tucodb::QueryResult| -> Vec<Value> {
        res.rows()
            .iter()
            .map(|r| r.get(1).unwrap().clone())
            .collect()
    };

    // 1. Unfiltered ORDER BY DESC LIMIT 6 with only 2 positive matches:
    //    must return 2 positive, 2 zero (D3, D4), and 2 NULL (D5 all-stopwords, D6 missing).
    let rw = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust")
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 6"#,
        )
        .unwrap();
    let naive = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust")
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s LIMIT 6"#,
        )
        .unwrap();
    assert_eq!(rw.len(), 6);
    assert_eq!(score_col(&rw), score_col(&naive));
    assert!(matches!(rw.rows()[0].get(1), Some(Value::Double(s)) if *s > 0.0));
    assert!(matches!(rw.rows()[1].get(1), Some(Value::Double(s)) if *s > 0.0));
    assert_eq!(rw.rows()[2].get(1), Some(&Value::Double(0.0)));
    assert_eq!(rw.rows()[3].get(1), Some(&Value::Double(0.0)));
    assert_eq!(rw.rows()[4].get(1), Some(&Value::Null));
    assert_eq!(rw.rows()[5].get(1), Some(&Value::Null));

    // 2. OFFSET crossing positive -> 0.0 -> NULL boundary.
    let rw_off = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust")
               ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 3 OFFSET 2"#,
        )
        .unwrap();
    let naive_off = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust")
               ORDER BY ?s DESC, ?d.id RETURN ?d.id, ?s LIMIT 3 OFFSET 2"#,
        )
        .unwrap();
    assert_eq!(score_col(&rw_off), score_col(&naive_off));
    assert_eq!(
        score_col(&rw_off),
        vec![Value::Double(0.0), Value::Double(0.0), Value::Null]
    );

    // 3. OOV query (0 positive hits) still returns LIMIT rows via backfill (labeled & unlabeled).
    for pat in ["(?d :Doc)", "(?d)"] {
        let oov = db
            .query(&format!(
                r#"MATCH {pat} LET ?s = BM25_SCORE(?d, "b", "nonexistent")
                   ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#
            ))
            .unwrap();
        assert_eq!(oov.len(), 5, "pattern {pat}");
        assert_eq!(
            score_col(&oov),
            vec![
                Value::Double(0.0),
                Value::Double(0.0),
                Value::Double(0.0),
                Value::Double(0.0),
                Value::Null,
            ]
        );
    }

    // 4. WHERE ?s > 0 ORDER BY ?s DESC LIMIT 5: excludes 0.0 and NULL, uses bounded Top-K.
    let pos_only = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust")
               WHERE ?s > 0 ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 5"#,
        )
        .unwrap();
    assert_eq!(pos_only.len(), 2);
    for row in pos_only.rows() {
        assert!(matches!(row.get(1), Some(Value::Double(s)) if *s > 0.0));
    }

    // 5. LIMIT 0 and LIMIT 0 OFFSET 3 return 0 rows cleanly.
    for q in [
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust") ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 0"#,
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust") ORDER BY ?s DESC RETURN ?d.id, ?s LIMIT 0 OFFSET 3"#,
    ] {
        let res = db.query(q).unwrap();
        assert_eq!(res.len(), 0, "{q}");
    }
}

/// Regression tests for:
/// - `bm25_scan_from_parts` refusing to rewrite when `target_var` is not bound by the BGP.
/// - `Bm25ScoreExpr` validating dynamic index, query type, and k1/b even on NULL/wrong-kind objects.
/// - Rewritten scans reporting `BM25_SCORE()` error prefix on bad query types.
#[test]
fn review_regression_bm25_unbound_var_and_null_object_validation() {
    let (_dir, db) = temp_db();
    db.execute(
        r#"INSERT
            (D1 :Doc {body: "rust graph"}),
            (D2 :Doc {body: "rust engine"}),
            (D1)-[:REL {note: "edge text"}]->(D2)"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body" }"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "e" WITH { property: "note", target: "edge" }"#)
        .unwrap();

    // 1. Fixed-node BGP MATCH (D1) does not bind ?x, even though another UNION branch types
    //    ?x as Node: must NOT rewrite into Bm25SearchScan and must return 0 rows.
    let q = r#"MATCH (D1) WHERE BM25_SCORE(?x, "b", "rust") > 0 RETURN ?x
               UNION ALL
               MATCH (?x :Doc) WHERE ?x.body == "no_such_doc" RETURN ?x"#;
    let plan = db.explain(q, false).unwrap().physical_plan;
    assert!(
        !plan.format_tree(None).contains("Bm25SearchScan"),
        "unbound target_var must not rewrite:\n{}",
        plan.format_tree(None)
    );
    let res = db.query(q).unwrap();
    assert_eq!(res.len(), 0);

    // 2. NULL object still validates dynamic index name, query type, and k1/b.
    let params = Params::new().set("idx", Value::string("does_not_exist"));
    let err = db
        .query_with_params(
            r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d.missing, $idx, "rust")"#,
            &params,
        )
        .unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");

    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d.missing, "b", 42)"#)
        .unwrap_err();
    assert!(err.to_string().contains("query must be a string"), "{err}");

    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d.missing, "b", "rust", -1)"#)
        .unwrap_err();
    assert!(
        err.to_string().contains("k1 must be a finite number"),
        "{err}"
    );

    // Wrong-kind object (node against edge index) also validates query type.
    let err = db
        .query(r#"MATCH (?d :Doc) RETURN BM25_SCORE(?d, "e", 42)"#)
        .unwrap_err();
    assert!(err.to_string().contains("query must be a string"), "{err}");

    // 3. Rewritten scan preserves BM25_SCORE() error prefix for non-string query.
    let err = db
        .query(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", 42)
               ORDER BY ?s DESC RETURN ?d, ?s LIMIT 2"#,
        )
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("BM25_SCORE() query must be a string"),
        "{err}"
    );
}

/// Regression tests for `BlockStore`:
/// - Repeated-key postings (same doc_id, different tf/doc_len) can be removed accurately.
/// - Non-append (descending) inserts split at the midpoint instead of creating 1-doc pages.
/// - `BmwBm25Cursor::seek` skips intermediate blocks and lands accurately across many blocks.
#[test]
fn review_regression_blocks_repeated_keys_midpoint_split_and_seek() {
    use tucodb::storage::sparse_search::blocks::{BLOCK_CAPACITY, BlockStore, PageReclaim};
    use tucodb::storage::sparse_search::{Bm25Scoring, BmwBm25Cursor, PostingCursor};

    let (_dir, db) = temp_db();
    let cat = db.catalog();
    let store = BlockStore::create(cat.buffer_manager.clone(), cat.graph_id).unwrap();
    let reclaim = PageReclaim {
        allocator: &cat.page_allocator,
        catalog_root: &cat.catalog_root,
    };

    // 1. Repeated-key postings on the same (term_id, doc_id).
    assert!(store.insert_posting(1, 5, 1, 10).unwrap());
    assert!(store.insert_posting(1, 5, 2, 20).unwrap());
    assert!(!store.insert_posting(1, 5, 2, 20).unwrap()); // exact dup rejected
    // Remove the second tuple while leaving the first intact.
    assert!(store.remove_posting(1, 5, 2, 20, &reclaim).unwrap());
    assert!(!store.remove_posting(1, 5, 2, 20, &reclaim).unwrap());
    assert_eq!(store.get_posting(1, 5).unwrap(), Some((1, 10)));
    assert!(store.remove_posting(1, 5, 1, 10, &reclaim).unwrap());
    assert_eq!(store.get_posting(1, 5).unwrap(), None);

    // 2. Descending inserts trigger midpoint splits instead of 1-doc page explosion.
    let n = (BLOCK_CAPACITY * 3) as u64; // 384 postings
    for doc_id in (1..=n).rev() {
        assert!(store.insert_posting(7, doc_id, 1, 10).unwrap());
    }
    let block_count = store.term_blocks(7).unwrap().count();
    assert!(
        block_count <= 8,
        "midpoint split should produce <= 8 blocks for {n} descending inserts, got {block_count}"
    );

    // 3. Cursor seek across multiple skipped blocks lands accurately.
    let scoring = Bm25Scoring::new(10.0, 1.2, 0.75);
    let mut cur = BmwBm25Cursor::new(&store, 7, 1.0, scoring, 2.0).unwrap();
    assert_eq!(cur.doc_id(), Some(1));
    cur.seek(260).unwrap();
    assert_eq!(cur.doc_id(), Some(260));
    cur.seek(384).unwrap();
    assert_eq!(cur.doc_id(), Some(384));
    cur.seek(999).unwrap();
    assert_eq!(cur.doc_id(), None);
}

/// End-to-end BMW whole-block skipping tests on real `BlockStore` pages and full `Database`
/// queries: verifies skipped blocks are never decoded AND `"blocks"` matches `"bpt"` bit-for-bit
/// across top-k, thresholds, filters, `k1`/`b` overrides, mutations, and `REINDEX`.
#[test]
fn bmw_whole_block_skipping_decodes_subset_and_matches_bpt_exact() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tucodb::storage::sparse_search::blocks::{BLOCK_CAPACITY, BlockStore};
    use tucodb::storage::sparse_search::cursor::maxscore_above_threshold_with_cancel;
    use tucodb::storage::sparse_search::{
        Bm25Scoring, BmwBm25Cursor, EntityFilter, PostingCursor, PostingPayload, maxscore_top_k,
    };

    // Thin wrapper reporting `BmwBm25Cursor::blocks_decoded()` on drop so we can assert
    // the exact number of 4 KB posting pages decoded by real BMW retrieval.
    struct TrackedCursor {
        inner: BmwBm25Cursor,
        total_decoded: Arc<AtomicUsize>,
    }
    impl Drop for TrackedCursor {
        fn drop(&mut self) {
            self.total_decoded
                .fetch_add(self.inner.blocks_decoded(), Ordering::Relaxed);
        }
    }
    impl PostingCursor for TrackedCursor {
        fn term_id(&self) -> u32 {
            self.inner.term_id()
        }
        fn doc_id(&self) -> Option<u64> {
            self.inner.doc_id()
        }
        fn payload(&self) -> PostingPayload {
            self.inner.payload()
        }
        fn next(&mut self) -> tucodb::Result<()> {
            self.inner.next()
        }
        fn seek(&mut self, target_doc_id: u64) -> tucodb::Result<()> {
            self.inner.seek(target_doc_id)
        }
        fn upper_bound(&self) -> f64 {
            self.inner.upper_bound()
        }
        fn score_current(&self) -> f64 {
            self.inner.score_current()
        }
        fn block_max_bound(&self) -> f64 {
            self.inner.block_max_bound()
        }
        fn block_end_doc_id(&self) -> Option<u64> {
            self.inner.block_end_doc_id()
        }
        fn shallow_seek(&mut self, target_doc_id: u64) -> tucodb::Result<()> {
            self.inner.shallow_seek(target_doc_id)
        }
        fn ensure_current_decoded(&mut self) -> tucodb::Result<()> {
            self.inner.ensure_current_decoded()
        }
    }

    // --- Part A: Real BlockStore decode-count verification ---
    {
        let (_dir, db) = temp_db();
        let cat = db.catalog();
        let num_blocks = 20usize;
        let total_docs = (num_blocks * BLOCK_CAPACITY) as u64; // 2560 docs
        let mut postings = Vec::new();
        for tid in 0..3u32 {
            for doc in 0..total_docs {
                let (tf, dl) = if doc < BLOCK_CAPACITY as u64 {
                    (8u16, 10u16) // block 0: high-scoring
                } else if doc == total_docs - 50 {
                    (12u16, 8u16) // last block: highest-scoring winner
                } else {
                    (1u16, 200u16) // blocks 1..18 + rest of 19: low-scoring
                };
                postings.push((tid, doc, tf, dl));
            }
        }
        let store =
            BlockStore::bulk_build(cat.buffer_manager.clone(), cat.graph_id, &postings).unwrap();
        let scoring = Bm25Scoring::new(180.0, 1.2, 0.75);
        let ub = scoring.tf_norm(12, 8);

        // Cold fallback check: score_current/payload work even without ensure_current_decoded().
        let fresh = BmwBm25Cursor::new(&store, 0, 1.0, scoring, ub).unwrap();
        assert_eq!(fresh.blocks_decoded(), 0);
        assert_eq!(fresh.doc_id(), Some(0));
        assert_eq!(fresh.payload(), PostingPayload::Bm25 { tf: 8, doc_len: 10 });
        assert_eq!(
            fresh.score_current().to_bits(),
            scoring.tf_norm(8, 10).to_bits()
        );

        // Multi-term Top-10 over 60 blocks (20 per term): must skip all 18 middle blocks × 3.
        let total_decoded = Arc::new(AtomicUsize::new(0));
        let cursors: Vec<TrackedCursor> = (0..3u32)
            .map(|tid| TrackedCursor {
                inner: BmwBm25Cursor::new(&store, tid, 1.0 + tid as f64 * 0.1, scoring, ub * 1.2)
                    .unwrap(),
                total_decoded: total_decoded.clone(),
            })
            .collect();
        let top = maxscore_top_k(cursors, 10, &EntityFilter::All).unwrap();
        assert_eq!(top.len(), 10);
        assert_eq!(top[0].1, total_docs - 50, "must find late high-scoring doc");
        let dec = total_decoded.load(Ordering::Relaxed);
        assert!(
            dec <= 9,
            "expected BMW to decode <= 9 of 60 blocks, decoded {dec}"
        );

        // Fixed threshold scan over 60 blocks: must also skip middle blocks.
        let total_decoded = Arc::new(AtomicUsize::new(0));
        let cursors: Vec<TrackedCursor> = (0..3u32)
            .map(|tid| TrackedCursor {
                inner: BmwBm25Cursor::new(&store, tid, 1.0 + tid as f64 * 0.1, scoring, ub * 1.2)
                    .unwrap(),
                total_decoded: total_decoded.clone(),
            })
            .collect();
        let thr = top[0].0 - 0.001;
        let hits =
            maxscore_above_threshold_with_cancel(cursors, thr, false, &EntityFilter::All, None)
                .unwrap();
        assert_eq!(hits, vec![top[0]]);
        let dec = total_decoded.load(Ordering::Relaxed);
        assert!(
            dec <= 6,
            "expected threshold BMW to decode <= 6 of 60 blocks, decoded {dec}"
        );
    }

    // --- Part B: Full Database A/B bit-identical parity ("blocks" vs "bpt") ---
    let dir = TempDir::new().unwrap();
    let mut qm = String::new();
    let n_docs = 1_600usize;
    let filler =
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi";
    for i in 0..n_docs {
        let extra_label = if i % 5 == 0 {
            " :Hot"
        } else if i < 20 {
            " :Tiny"
        } else {
            ""
        };
        let body = if i < 15 || i == 1550 || i == 1599 {
            format!("rust graph search rust graph search rust doc{i}")
        } else if i % 7 == 0 {
            format!("rust graph {filler} {filler} {filler} doc{i}")
        } else if i % 3 == 0 {
            format!("search {filler} {filler} {filler} {filler} doc{i}")
        } else {
            format!("rust {filler} {filler} {filler} {filler} doc{i}")
        };
        qm.push_str(&format!("D{i} :Doc{extra_label} id:{i} body:\"{body}\"\n"));
    }
    let mut reader = std::io::Cursor::new(qm.as_bytes());
    let (db, _) = Database::import_from_reader(
        &mut reader,
        dir.path().join("bmw_ab.db"),
        tucodb::ImportConfig::default(),
        tucodb::DatabaseConfig::default(),
    )
    .unwrap();

    db.execute(r#"CREATE BM25 INDEX "idx_bpt" WITH { property: "body", backend: "bpt" }"#)
        .unwrap();
    db.execute(r#"CREATE BM25 INDEX "idx_blocks" WITH { property: "body", backend: "blocks" }"#)
        .unwrap();

    let extract_pairs = |q: &str| -> Vec<(String, u64)> {
        db.query(q)
            .unwrap()
            .rows()
            .iter()
            .map(|r| {
                let id = r.get(0).unwrap().to_string();
                let score_bits = match r.get(1).unwrap() {
                    Value::Double(f) => f.to_bits(),
                    other => panic!("expected Double score, got {other:?}"),
                };
                (id, score_bits)
            })
            .collect()
    };

    let assert_ab_parity = |label: &str, q_bpt: &str, q_blocks: &str| {
        let bpt = extract_pairs(q_bpt);
        let blk = extract_pairs(q_blocks);
        assert_eq!(bpt, blk, "bpt vs blocks mismatch for {label}");
    };

    // Single-term & multi-term top-k (CALL and rewritten BM25_SCORE), plus k1/b overrides.
    assert_ab_parity(
        "single_term_top10",
        r#"CALL BM25_SEARCH("idx_bpt", "rust", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_ab_parity(
        "multi_term_top10",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_ab_parity(
        "multi_term_top50_override",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 50, k1=2.0, b=0.3) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 50, k1=2.0, b=0.3) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_ab_parity(
        "k1_zero_b_zero",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph", 10, k1=0.0, b=0.0) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph", 10, k1=0.0, b=0.0) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_ab_parity(
        "bitset_label_filter",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 15, labels=["Hot"]) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 15, labels=["Hot"]) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_ab_parity(
        "selective_label_filter",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 10, labels=["Tiny"]) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 10, labels=["Tiny"]) YIELD ?object, ?score RETURN ?object, ?score"#,
    );

    // Threshold (> and >=) and floor + top-k rewrites.
    let top20 = extract_pairs(
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 20) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
    assert_eq!(top20.len(), 20);
    let mid_score = f64::from_bits(top20[10].1);
    assert_ab_parity(
        "threshold_strict",
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_bpt", "rust graph search") WHERE ?s > {mid_score:.17} RETURN ?d, ?s"#
        ),
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_blocks", "rust graph search") WHERE ?s > {mid_score:.17} RETURN ?d, ?s"#
        ),
    );
    assert_ab_parity(
        "threshold_inclusive",
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_bpt", "rust graph search") WHERE ?s >= {mid_score:.17} RETURN ?d, ?s"#
        ),
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_blocks", "rust graph search") WHERE ?s >= {mid_score:.17} RETURN ?d, ?s"#
        ),
    );
    assert_ab_parity(
        "floor_and_topk",
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_bpt", "rust graph search") WHERE ?s >= {mid_score:.17} ORDER BY ?s DESC RETURN ?d, ?s LIMIT 8"#
        ),
        &format!(
            r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "idx_blocks", "rust graph search") WHERE ?s >= {mid_score:.17} ORDER BY ?s DESC RETURN ?d, ?s LIMIT 8"#
        ),
    );

    // Live updates (modify high-scoring docs, delete some, add a new winner) + REINDEX.
    db.execute(r#"MATCH (?d :Doc) WHERE ?d.id < 5 SET ?d.body = "unrelated words only""#)
        .unwrap();
    db.execute(r#"MATCH (?d :Doc) WHERE ?d.id == 1550 DELETE ?d"#)
        .unwrap();
    db.execute(r#"INSERT (D9999 :Doc :Hot { id: 9999, body: "rust graph search rust graph search rust graph search" })"#)
        .unwrap();
    assert_ab_parity(
        "post_mutation_top10",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
    );

    db.execute(r#"REINDEX "idx_bpt""#).unwrap();
    db.execute(r#"REINDEX "idx_blocks""#).unwrap();
    assert_ab_parity(
        "post_reindex_top10",
        r#"CALL BM25_SEARCH("idx_bpt", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
        r#"CALL BM25_SEARCH("idx_blocks", "rust graph search", 10) YIELD ?object, ?score RETURN ?object, ?score"#,
    );
}
