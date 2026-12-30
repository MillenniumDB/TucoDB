use std::sync::Arc;
use tempfile::{NamedTempFile, TempDir};

use tucodb::{
    BufferManager, Database, IndexTarget, NormalizeType, PagedTrie, Params, SearchType,
    TextIndexConfig, TokenizeType, Value,
};

fn temp_db() -> (TempDir, Database) {
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("text.db")).unwrap();
    (dir, db)
}

#[test]
fn test_paged_trie_stress_splits_long_strings_and_utf8() {
    let file = NamedTempFile::new().unwrap();
    let bm = BufferManager::new(16 * 1024 * 1024).unwrap();
    let gid = bm.register_graph(file.path()).unwrap();

    let trie = PagedTrie::create(bm.clone(), gid).unwrap();

    // Insert 400 words covering shared prefixes, node relocations, UTF-8 multi-byte splits,
    // and strings longer than 255 bytes.
    let mut words = vec![
        "san".to_string(),
        "santiago".to_string(),
        "santa".to_string(),
        "santander".to_string(),
        "santo".to_string(),
        "ñuñoa".to_string(),
        "ñuble".to_string(),
        "peñalolen".to_string(),
        "españa".to_string(),
        "español".to_string(),
        "café".to_string(),
        "cafe".to_string(),
        "a".repeat(310),
        format!("{}b", "a".repeat(310)),
    ];
    for i in 0..380 {
        words.push(format!("token_{:04}_suffix", i));
    }

    let mut ids = Vec::new();
    for w in &words {
        let id = trie.insert_string(w).unwrap();
        ids.push((w.clone(), id));
    }

    // Re-inserting an existing string returns the same trie_id and increments doc_count
    let san_id = trie.find_exact("san").unwrap().unwrap().0;
    assert_eq!(trie.insert_string("san").unwrap(), san_id);
    assert_eq!(trie.find_exact("san").unwrap(), Some((san_id, 2)));

    // Exact match
    for (w, expected_id) in &ids {
        let matches = trie.search(w, SearchType::Match, 0).unwrap();
        assert_eq!(matches.len(), 1, "expected exact match for {}", w);
        assert_eq!(matches[0].trie_id, *expected_id);
        assert_eq!(matches[0].errors, 0);
    }

    // Prefix match on "san"
    let pref = trie.search("san", SearchType::Prefix, 0).unwrap();
    assert_eq!(pref.len(), 5);
    // Shortest word ("san", 3 chars) comes first
    assert_eq!(pref[0].trie_id, san_id);
    assert_eq!(pref[0].matched_chars, 3);

    // Fuzzy exact: "santigo" (1 deletion from "santiago")
    let fuzzy_exact = trie.search("santigo", SearchType::Match, 1).unwrap();
    let santiago_id = trie.find_exact("santiago").unwrap().unwrap().0;
    assert_eq!(fuzzy_exact.len(), 1);
    assert_eq!(fuzzy_exact[0].trie_id, santiago_id);
    assert_eq!(fuzzy_exact[0].errors, 1);

    // Fuzzy exact on UTF-8: "nuble" vs "ñuble" is 1 char substitution (not 2 byte edits!)
    let nuble_fuzzy = trie.search("nuble", SearchType::Match, 1).unwrap();
    let ñuble_id = trie.find_exact("ñuble").unwrap().unwrap().0;
    assert!(
        nuble_fuzzy
            .iter()
            .any(|m| m.trie_id == ñuble_id && m.errors == 1),
        "expected ñuble within 1 char edit of nuble, got {:?}",
        nuble_fuzzy
    );

    // Fuzzy prefix: "españ" with 0 errors vs "espan" with 1 error
    let espan_pref = trie.search("espan", SearchType::Prefix, 1).unwrap();
    let espana_id = trie.find_exact("españa").unwrap().unwrap().0;
    let espanol_id = trie.find_exact("español").unwrap().unwrap().0;
    assert!(
        espan_pref
            .iter()
            .any(|m| m.trie_id == espana_id && m.errors == 1)
    );
    assert!(
        espan_pref
            .iter()
            .any(|m| m.trie_id == espanol_id && m.errors == 1)
    );

    // Decrement doc_count to 0 hides terminal from search
    let santo_id = trie.find_exact("santo").unwrap().unwrap().0;
    assert_eq!(trie.decrement_doc_count("santo").unwrap(), Some(santo_id));
    assert!(
        trie.search("santo", SearchType::Match, 0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(trie.search("san", SearchType::Prefix, 0).unwrap().len(), 4);
}

#[test]
fn test_relevance_scoring_and_multitoken_priority() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (N1 :Doc {text: "hello"}),
            (N2 :Doc {text: "hello world"}),
            (N3 :Doc {text: "this is a long text that says hello"}),
            (N4 :Doc {text: "world peace"}),
            (N5 :Doc {text: "hello beautiful world"})"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE TEXT INDEX "doc_idx" WITH {
            "property" = "text",
            "normalization" = "nfkdCasefold",
            "tokenization" = "wsSplitPunc"
        }"#,
    )
    .unwrap();

    // Single-token search "hello": exact phrase score == 0, then higher token proportion first
    let res = db
        .query(
            r#"CALL TEXT_SEARCH("doc_idx", "hello", "match") YIELD ?object, ?match, ?score
               RETURN ?match, ?score"#,
        )
        .unwrap();
    let texts: Vec<&str> = res
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.as_ref(),
            _ => panic!("expected string"),
        })
        .collect();
    let scores: Vec<i64> = res
        .rows()
        .iter()
        .map(|r| match r.get(1).unwrap() {
            Value::Int(v) => *v,
            _ => panic!("expected int"),
        })
        .collect();

    assert_eq!(
        texts,
        vec![
            "hello",
            "hello world",
            "hello beautiful world",
            "this is a long text that says hello"
        ]
    );
    assert_eq!(scores[0], 0);
    assert!(scores[0] < scores[1]);
    assert!(scores[1] < scores[2]);
    assert!(scores[2] < scores[3]);

    // Multi-token search "hello world" (default tokens="all"):
    // - Only docs matching BOTH tokens ("hello world", "hello beautiful world") are returned
    // - Tighter match ("hello world") ranks ahead of ("hello beautiful world")
    let multi_all = db
        .query(
            r#"CALL TEXT_SEARCH("doc_idx", "hello world", "match") YIELD ?object, ?match
               RETURN ?match"#,
        )
        .unwrap();
    let multi_all_texts: Vec<&str> = multi_all
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.as_ref(),
            _ => panic!("expected string"),
        })
        .collect();
    assert_eq!(
        multi_all_texts,
        vec!["hello world", "hello beautiful world"]
    );

    // Multi-token search "hello world" with tokens="any":
    // - Match 1 token is enough (union includes N1, N3, N4 as well as N2, N5)
    // - Docs matching BOTH tokens ("hello world", "hello beautiful world") come first
    // - Among 1-token matches, matching the FIRST token ("hello") beats matching only the second ("world peace")!
    let multi = db
        .query(
            r#"CALL TEXT_SEARCH("doc_idx", "hello world", "match", tokens="any") YIELD ?object, ?match
               RETURN ?match"#,
        )
        .unwrap();
    let multi_texts: Vec<&str> = multi
        .rows()
        .iter()
        .map(|r| match r.get(0).unwrap() {
            Value::String(s) => s.as_ref(),
            _ => panic!("expected string"),
        })
        .collect();

    assert_eq!(multi_texts.len(), 5);
    // Both-token matches first, tighter match ("hello world") ahead of ("hello beautiful world")
    assert_eq!(multi_texts[0], "hello world");
    assert_eq!(multi_texts[1], "hello beautiful world");
    // First-token-only matches ("hello", "this is a long text that says hello") ahead of second-token-only ("world peace")
    assert_eq!(multi_texts[2], "hello");
    assert_eq!(multi_texts[3], "this is a long text that says hello");
    assert_eq!(multi_texts[4], "world peace");
}

#[test]
fn test_mql_user_example_query_and_spanish_normalization() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (P1 :Place {name: "Santiago"}),
            (P2 :Place {name: "San José"}),
            (P3 :Place {name: "San Antonio"}),
            (P4 :Place {name: "Ñuñoa"}),
            (P5 :Place {name: "Peñalolén"}),
            (P6 :Place {name: "Ávila"}),
            (X1 :Person {name: "Sandra"})"#,
    )
    .unwrap();

    // Exact CREATE TEXT INDEX query from user specification
    let summary = db
        .execute(
            r#"CREATE TEXT INDEX "name_idx" WITH {"property" = "name", "normalization" = "nfkdCasefold", "tokenization" = "wsSplitPunc"}"#,
        )
        .unwrap();
    assert_eq!(summary.indexes_created, 1);

    // Exact CALL TEXT_SEARCH + MATCH + COUNT query from user specification
    let res = db
        .query(
            r#"CALL TEXT_SEARCH("name_idx", "san", "prefix") YIELD ?object MATCH (?object :Place) RETURN COUNT(*) AS ?filas, COUNT(DISTINCT ?object) AS ?nodos"#,
        )
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.columns(), &["?filas", "?nodos"]);
    // Matches P1 ("Santiago"), P2 ("San José"), P3 ("San Antonio"), excluding X1 (:Person "Sandra")
    assert_eq!(res.rows()[0].get(0), Some(&Value::Int(3)));
    assert_eq!(res.rows()[0].get(1), Some(&Value::Int(3)));

    // Verify Ñ -> ñ (preserved, NOT collapsed to 'n') and ÁÉÍÓÚ -> aeiou
    let res_ñ = db
        .query(
            r#"CALL TEXT_SEARCH("name_idx", "ÑUÑOA", "match") YIELD ?object, ?match RETURN ?match"#,
        )
        .unwrap();
    assert_eq!(res_ñ.len(), 1);
    assert_eq!(
        res_ñ.rows()[0].get(0),
        Some(&Value::String(Arc::from("Ñuñoa")))
    );

    // Searching "nunoa" with 0 errors must NOT match "Ñuñoa" because ñ != n
    let res_no_ñ = db
        .query(r#"CALL TEXT_SEARCH("name_idx", "nunoa", "match") YIELD ?object RETURN ?object"#)
        .unwrap();
    assert_eq!(res_no_ñ.len(), 0);

    // Searching "nunoa" with 2 errors DOES match "Ñuñoa"
    let res_fuzzy_ñ = db
        .query(
            r#"CALL TEXT_SEARCH("name_idx", "nunoa", "match", 2) YIELD ?object, ?match, ?errors RETURN ?match, ?errors"#,
        )
        .unwrap();
    assert_eq!(res_fuzzy_ñ.len(), 1);
    assert_eq!(
        res_fuzzy_ñ.rows()[0].get(0),
        Some(&Value::String(Arc::from("Ñuñoa")))
    );
    assert_eq!(res_fuzzy_ñ.rows()[0].get(1), Some(&Value::Int(2)));

    // Accented vowels ÁÉÍÓÚ fold to aeiou: "avila" matches "Ávila", "jose" matches "San José", "peñalolen" matches "Peñalolén"
    for (q, expected) in [
        ("avila", "Ávila"),
        ("jose", "San José"),
        ("peñalolen", "Peñalolén"),
    ] {
        let r = db
            .query(&format!(
                r#"CALL TEXT_SEARCH("name_idx", "{}", "match") YIELD ?object, ?match RETURN ?match"#,
                q
            ))
            .unwrap();
        assert_eq!(r.len(), 1, "query '{}'", q);
        assert_eq!(
            r.rows()[0].get(0),
            Some(&Value::String(Arc::from(expected)))
        );
    }

    // SHOW TEXT INDEX lists the index
    let shown = db.query("SHOW TEXT INDEX").unwrap();
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown.rows()[0].get_by_name("name"),
        Some(&Value::String(Arc::from("name_idx")))
    );
    assert_eq!(
        shown.rows()[0].get_by_name("target"),
        Some(&Value::String(Arc::from("node")))
    );
    assert_eq!(
        shown.rows()[0].get_by_name("property"),
        Some(&Value::String(Arc::from("name")))
    );
    assert_eq!(
        shown.rows()[0].get_by_name("normalization"),
        Some(&Value::String(Arc::from("nfkdCasefold")))
    );
    assert_eq!(
        shown.rows()[0].get_by_name("tokenization"),
        Some(&Value::String(Arc::from("wsSplitPunc")))
    );

    // EXPLAIN and EXPLAIN ANALYZE work on CALL TEXT_SEARCH
    let explain_report = db
        .explain(
            r#"CALL TEXT_SEARCH("name_idx", "san", "prefix") YIELD ?object MATCH (?object :Place) RETURN ?object"#,
            true,
        )
        .unwrap();
    assert!(explain_report.to_string().contains("TextSearchScan"));
}

#[test]
fn test_edge_property_text_index_and_live_mutations() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (N1 :Person {name: "Ana"}),
            (N2 :Person {name: "Luis"}),
            (N3 :Person {name: "Sofía"}),
            (N1)-[:Knows {note: "Mejor amiga de la universidad"}]->(N2),
            (N2)-[:Knows {note: "Compañero de trabajo"}]->(N3)"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE TEXT INDEX "edge_note_idx" WITH {
            "property" = "note",
            "target" = "edge",
            "normalization" = "nfkdCasefold",
            "tokenization" = "wsSplitPunc"
        }"#,
    )
    .unwrap();

    let res = db
        .query(
            r#"CALL TEXT_SEARCH("edge_note_idx", "amig", "prefix") YIELD ?object, ?match
               MATCH (?a)-[?object :Knows]->(?b)
               RETURN ?a.name, ?b.name, ?match"#,
        )
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::String(Arc::from("Ana"))));
    assert_eq!(
        res.rows()[0].get(1),
        Some(&Value::String(Arc::from("Luis")))
    );

    // Live edge property update: change note and verify old token disappears and new token appears
    db.execute(r#"MATCH (N1)-[?e :Knows]->(N2) SET ?e.note = "Colega de proyecto""#)
        .unwrap();

    let old_res = db
        .query(
            r#"CALL TEXT_SEARCH("edge_note_idx", "amig", "prefix") YIELD ?object RETURN ?object"#,
        )
        .unwrap();
    assert_eq!(old_res.len(), 0);

    let new_res = db
        .query(
            r#"CALL TEXT_SEARCH("edge_note_idx", "colega", "match") YIELD ?object, ?match RETURN ?match"#,
        )
        .unwrap();
    assert_eq!(new_res.len(), 1);
    assert_eq!(
        new_res.rows()[0].get(0),
        Some(&Value::String(Arc::from("Colega de proyecto")))
    );

    // Delete edge removes it from index
    db.execute(r#"MATCH (N1)-[?e :Knows]->(N2) DELETE ?e"#)
        .unwrap();
    let after_del = db
        .query(
            r#"CALL TEXT_SEARCH("edge_note_idx", "colega", "match") YIELD ?object RETURN ?object"#,
        )
        .unwrap();
    assert_eq!(after_del.len(), 0);
}

#[test]
fn test_live_node_sync_persistence_rollback_and_drop_reclamation() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("live_sync.db");

    // 1. Create DB, create index, insert/update/delete nodes
    {
        let db = Database::create(&path).unwrap();
        db.execute(r#"INSERT (N1 :City {name: "Valparaíso"}), (N2 :City {name: "Viña del Mar"})"#)
            .unwrap();
        db.create_text_index(
            "city_idx",
            IndexTarget::NodeProperty,
            "name",
            TextIndexConfig::new(
                NormalizeType::NfkdCasefold,
                TokenizeType::WhitespaceSplitPunctuation,
            ),
        )
        .unwrap();

        // Incremental INSERT after index exists
        db.execute(r#"INSERT (N3 :City {name: "Valdivia"})"#)
            .unwrap();

        let hits = db
            .text_search("city_idx", "val", SearchType::Prefix, 0)
            .unwrap();
        assert_eq!(hits.len(), 2);

        // Uncommitted transaction rollback must NOT pollute the text index
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"INSERT (N4 :City {name: "Vallenar"})"#)
                .unwrap();
            let mid_hits = tx
                .query(
                    r#"CALL TEXT_SEARCH("city_idx", "val", "prefix") YIELD ?object RETURN ?object"#,
                )
                .unwrap();
            assert_eq!(mid_hits.len(), 3);
            tx.rollback().unwrap();
        }
        let after_rb = db
            .text_search("city_idx", "val", SearchType::Prefix, 0)
            .unwrap();
        assert_eq!(after_rb.len(), 2);

        // Update node property and delete another node
        db.execute(r#"MATCH (?n :City {name: "Valparaíso"}) SET ?n.name = "Concepción""#)
            .unwrap();
        db.execute(r#"MATCH (?n :City {name: "Valdivia"}) DELETE ?n"#)
            .unwrap();

        let after_mut = db
            .text_search("city_idx", "val", SearchType::Prefix, 0)
            .unwrap();
        assert_eq!(after_mut.len(), 0);

        let conce = db
            .text_search("city_idx", "concepcion", SearchType::Match, 0)
            .unwrap();
        assert_eq!(conce.len(), 1);
    }

    // 2. Reopen from disk and verify persistence + auto-attached live hooks + DROP page reclamation
    {
        let db = Database::open(&path).unwrap();

        let conce = db
            .query(r#"CALL TEXT_SEARCH("city_idx", "concepcion", "match") YIELD ?object, ?match RETURN ?match"#)
            .unwrap();
        assert_eq!(conce.len(), 1);
        assert_eq!(
            conce.rows()[0].get(0),
            Some(&Value::String(Arc::from("Concepción")))
        );

        // Live hook was auto-attached on open: inserting after reopen updates index!
        db.execute(r#"INSERT (N5 :City {name: "Antofagasta"})"#)
            .unwrap();
        let anto = db
            .text_search("city_idx", "antof", SearchType::Prefix, 0)
            .unwrap();
        assert_eq!(anto.len(), 1);

        // Parameterized CALL TEXT_SEARCH
        let mut params = Params::new();
        params.insert("idx", "city_idx");
        params.insert("q", "antofagsta"); // 1 deletion typo
        params.insert("mode", "match");
        params.insert("errs", 1i64);
        let param_res = db
            .query_with_params(
                r#"CALL TEXT_SEARCH($idx, $q, $mode, $errs) YIELD ?object, ?match, ?errors RETURN ?match, ?errors"#,
                &params,
            )
            .unwrap();
        assert_eq!(param_res.len(), 1);
        assert_eq!(
            param_res.rows()[0].get(0),
            Some(&Value::String(Arc::from("Antofagasta")))
        );
        assert_eq!(param_res.rows()[0].get(1), Some(&Value::Int(1)));

        // Rollback of DROP TEXT INDEX restores the index cleanly
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(r#"DROP TEXT INDEX "city_idx""#).unwrap();
            tx.rollback().unwrap();
        }
        assert!(db.secondary_index("city_idx").is_some());
        assert_eq!(
            db.text_search("city_idx", "antof", SearchType::Prefix, 0)
                .unwrap()
                .len(),
            1
        );

        // Committed DROP TEXT INDEX frees trie + B+Tree pages to OFFSET_GC_PAGE
        let free_before = db
            .catalog()
            .page_allocator
            .free_page_count(&db.catalog().catalog_root)
            .unwrap();
        let drop_summary = db.execute(r#"DROP TEXT INDEX "city_idx""#).unwrap();
        assert_eq!(drop_summary.indexes_dropped, 1);
        assert!(db.secondary_index("city_idx").is_none());

        let free_after = db
            .catalog()
            .page_allocator
            .free_page_count(&db.catalog().catalog_root)
            .unwrap();
        // At least 4 pages freed (trie header + trie data + bpt root + bpt leaf)
        assert!(
            free_after >= free_before + 4,
            "expected at least 4 reclaimed pages, before={}, after={}",
            free_before,
            free_after
        );
    }
}

#[test]
fn test_tokenizer_variants_and_wildcard_search() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (M1 :Movie {title: "Spider-Man 3 (2007)", tag: "super-hero"}),
            (M2 :Movie {title: "Iron Man (2008)", tag: "avengers"})"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE TEXT INDEX "idx_rm" WITH {
            "property" = "title",
            "normalization" = "nfkdCasefold",
            "tokenization" = "wsRmPunc"
        }"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE TEXT INDEX "idx_keep" WITH {
            "property" = "tag",
            "normalization" = "identity",
            "tokenization" = "wsKeepPunc"
        }"#,
    )
    .unwrap();

    // wsRmPunc turns "Spider-Man" into "spiderman"
    let rm_res = db
        .query(r#"CALL TEXT_SEARCH("idx_rm", "spiderman", "match") YIELD ?object, ?match RETURN ?match"#)
        .unwrap();
    assert_eq!(rm_res.len(), 1);
    assert_eq!(
        rm_res.rows()[0].get(0),
        Some(&Value::String(Arc::from("Spider-Man 3 (2007)")))
    );

    // wsKeepPunc keeps hyphen inside "super-hero"
    let keep_res = db
        .query(r#"CALL TEXT_SEARCH("idx_keep", "super-hero", "match") YIELD ?object, ?match RETURN ?match"#)
        .unwrap();
    assert_eq!(keep_res.len(), 1);

    // Wildcard "*" searches across all text indexes
    let wild_res = db
        .query(r#"CALL TEXT_SEARCH("*", "aven", "prefix") YIELD ?object, ?match RETURN ?match"#)
        .unwrap();
    assert_eq!(wild_res.len(), 1);
    assert_eq!(
        wild_res.rows()[0].get(0),
        Some(&Value::String(Arc::from("avengers")))
    );

    // YIELD alias + prefix_errors mode
    let alias_res = db
        .query(
            r#"CALL TEXT_SEARCH("idx_rm", "spidrman", "prefix_errors", 1) YIELD ?object AS ?m, ?match AS ?t RETURN ?t"#,
        )
        .unwrap();
    assert_eq!(alias_res.len(), 1);
    assert_eq!(
        alias_res.rows()[0].get(0),
        Some(&Value::String(Arc::from("Spider-Man 3 (2007)")))
    );
}

#[test]
fn test_text_search_tokens_all_vs_any() {
    let (_file, db) = temp_db();

    db.execute(
        r#"INSERT
            (D1 :Doc {code: "602-2025"}),
            (D2 :Doc {code: "607-2025"}),
            (D3 :Doc {code: "401-2025"}),
            (D4 :Doc {code: "602-2024"}),
            (D5 :Doc {code: "Resolucion 602-2025 final"})"#,
    )
    .unwrap();

    db.execute(
        r#"CREATE TEXT INDEX "code_idx" WITH {
            "property" = "code",
            "normalization" = "nfkdCasefold",
            "tokenization" = "wsSplitPunc"
        }"#,
    )
    .unwrap();

    let collect_strings = |q: &str| -> Vec<String> {
        db.query(q)
            .unwrap()
            .rows()
            .iter()
            .map(|r| match r.get(0).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("expected string, got {other:?}"),
            })
            .collect()
    };

    // Default (tokens="all"): "602-2025" splits to ["602", "2025"] and matches only docs with BOTH
    assert_eq!(
        collect_strings(
            r#"CALL TEXT_SEARCH("code_idx", "602-2025") YIELD ?object, ?match RETURN ?match"#
        ),
        vec!["602-2025", "Resolucion 602-2025 final"]
    );

    // Explicit tokens="all" (case-insensitive)
    assert_eq!(
        collect_strings(
            r#"CALL TEXT_SEARCH("code_idx", "602-2025", tokens="ALL") YIELD ?object, ?match RETURN ?match"#
        ),
        vec!["602-2025", "Resolucion 602-2025 final"]
    );

    // Explicit tokens="any": returns union of "602" and "2025" matches, 2-token matches first
    let any_hits = collect_strings(
        r#"CALL TEXT_SEARCH("code_idx", "602-2025", tokens="any") YIELD ?object, ?match RETURN ?match"#,
    );
    assert_eq!(any_hits.len(), 5);
    assert_eq!(any_hits[0], "602-2025");
    assert_eq!(any_hits[1], "Resolucion 602-2025 final");
    // First-token ("602") match ranks ahead of second-token-only ("2025") matches
    assert_eq!(any_hits[2], "602-2024");

    // Positional 5th argument also works
    assert_eq!(
        collect_strings(
            r#"CALL TEXT_SEARCH("code_idx", "602-2025", "match", 0, "any") YIELD ?object, ?match RETURN ?match"#
        )
        .len(),
        5
    );

    // Fast-fail when any token is absent in tokens="all" mode
    assert!(
        collect_strings(
            r#"CALL TEXT_SEARCH("code_idx", "999-2025", "match") YIELD ?object, ?match RETURN ?match"#
        )
        .is_empty()
    );

    // Duplicate query tokens deduplicate cleanly
    assert_eq!(
        collect_strings(
            r#"CALL TEXT_SEARCH("code_idx", "602 602-2025", "match") YIELD ?object, ?match RETURN ?match"#
        ),
        vec!["602-2025", "Resolucion 602-2025 final"]
    );

    // Fuzzy multi-token intersection: "602" + "202" with 1 error on exact token matches "602-2025" & "602-2024"
    let fuzzy_all = collect_strings(
        r#"CALL TEXT_SEARCH("code_idx", "602 2025", "match_errors", 1) YIELD ?object, ?match RETURN ?match"#,
    );
    assert_eq!(fuzzy_all[0], "602-2025");
    assert!(fuzzy_all.contains(&"602-2024".to_string()));
    assert!(fuzzy_all.contains(&"607-2025".to_string()));
    assert!(!fuzzy_all.contains(&"401-2025".to_string()));

    // Invalid tokens value returns a clean query execution error
    let err = db
        .query(r#"CALL TEXT_SEARCH("code_idx", "602-2025", tokens="bogus") YIELD ?object RETURN ?object"#)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Invalid TEXT_SEARCH tokens \"bogus\""),
        "unexpected error: {err}"
    );
}
