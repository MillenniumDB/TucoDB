use tempfile::NamedTempFile;

use tucodb::catalog::{Catalog, DateTime, Decimal, EdgeId, GraphCatalog, NodeId, Value};
use tucodb::storage::bplus_tree::Record;
use tucodb::storage::buffer_manager::BufferManager;

#[test]
fn test_create_and_reopen_graph_catalog() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();

    let buffer_manager = BufferManager::with_page_count(100).unwrap();

    let node_alice = NodeId::new(1, 0);
    let node_bob = NodeId::new(2, 0);
    let edge_1 = EdgeId::new(100, 0);

    let person_label;
    let knows_label;
    let age_key;
    let city_key;

    // 1. Create a brand new graph catalog and insert data
    {
        let graph_id = buffer_manager.register_graph(&path).unwrap();
        assert_eq!(graph_id, 0);

        let catalog = GraphCatalog::create(buffer_manager.clone(), graph_id).unwrap();

        person_label = catalog.get_or_create_label_id("Person").unwrap();
        knows_label = catalog.get_or_create_label_id("KNOWS").unwrap();
        age_key = catalog.get_or_create_key_id("age").unwrap();
        city_key = catalog.get_or_create_key_id("city").unwrap();

        assert_eq!(person_label.id, 0);
        assert_eq!(knows_label.id, 1);
        assert_eq!(age_key.id, 0);
        assert_eq!(city_key.id, 1);

        // Insert node names (one inline <= 8B, one external > 8B)
        catalog
            .insert_node_name(node_alice, &Value::from("Alice"))
            .unwrap();
        catalog
            .insert_node_name(node_bob, &Value::from("Bob_The_Builder_Extraordinaire"))
            .unwrap();

        // Insert node labels
        catalog.insert_node_label(node_alice, person_label).unwrap();
        catalog.insert_node_label(node_bob, person_label).unwrap();

        // Insert properties
        catalog
            .insert_node_property(node_alice, age_key, &Value::from(30i64))
            .unwrap();
        catalog
            .insert_node_property(
                node_alice,
                city_key,
                &Value::from("San Francisco, California"),
            )
            .unwrap();

        // Insert edge
        catalog
            .insert_edge(edge_1, node_alice, node_bob, knows_label)
            .unwrap();

        // Flush all pages to disk
        buffer_manager.flush_all().unwrap();
    }

    // 2. Open existing graph catalog in a new BufferManager and verify data
    {
        let buffer_manager2 = BufferManager::with_page_count(100).unwrap();
        let graph_id2 = buffer_manager2.register_graph(&path).unwrap();
        assert_eq!(graph_id2, 0);

        let catalog2 = GraphCatalog::open(buffer_manager2.clone(), graph_id2).unwrap();

        // Verify label and key lookups
        let l_person = catalog2.get_label_id("Person");
        let l_knows = catalog2.get_label_id("KNOWS");
        let k_age = catalog2.get_key_id("age");
        let k_city = catalog2.get_key_id("city");

        assert_eq!(l_person.id, person_label.id);
        assert_eq!(l_knows.id, knows_label.id);
        assert_eq!(k_age.id, age_key.id);
        assert_eq!(k_city.id, city_key.id);

        // Verify node lookups by name
        let found_alice = catalog2.get_node("Alice").unwrap();
        assert_eq!(found_alice, Some(node_alice));

        let found_bob = catalog2.get_node("Bob_The_Builder_Extraordinaire").unwrap();
        assert_eq!(found_bob, Some(node_bob));

        // Verify node name retrieval by NodeId
        let name_alice = catalog2.get_node_name(node_alice).unwrap();
        assert_eq!(name_alice, Some(Value::from("Alice")));

        let name_bob = catalog2.get_node_name(node_bob).unwrap();
        assert_eq!(
            name_bob,
            Some(Value::from("Bob_The_Builder_Extraordinaire"))
        );

        // Verify edge lookup in from_to_label_edge
        let from_bytes = node_alice.to_6_bytes();
        let to_bytes = node_bob.to_6_bytes();
        let label_bytes = knows_label.to_4_bytes();

        let mut min_ftle = [0u8; 22];
        min_ftle[0..6].copy_from_slice(&from_bytes);
        min_ftle[6..12].copy_from_slice(&to_bytes);
        min_ftle[12..16].copy_from_slice(&label_bytes);
        // last 6 bytes are edge_id range

        let mut max_ftle = [0u8; 22];
        max_ftle[0..6].copy_from_slice(&from_bytes);
        max_ftle[6..12].copy_from_slice(&to_bytes);
        max_ftle[12..16].copy_from_slice(&label_bytes);
        max_ftle[16..22].fill(0xFF);

        let mut iter = catalog2
            .from_to_label_edge
            .get_range(&Record::new(min_ftle), &Record::new(max_ftle))
            .unwrap();

        let rec = iter.next().expect("Edge must be found").unwrap();
        let mut edge_bytes = [0u8; 6];
        edge_bytes.copy_from_slice(&rec[16..22]);
        let found_edge = EdgeId::from_6_bytes(&edge_bytes, graph_id2);
        assert_eq!(found_edge, edge_1);
    }
}

#[test]
fn test_string_deduplication_and_large_multipage_string() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();
    let buffer_manager = BufferManager::with_page_count(50).unwrap();

    let graph_id = buffer_manager.register_graph(&path).unwrap();
    let catalog = GraphCatalog::create(buffer_manager.clone(), graph_id).unwrap();

    // 1. Test external string deduplication
    let sample = "This is a string longer than 8 bytes for testing deduplication.";
    let off1 = catalog.put_ext_str(sample).unwrap();
    let off2 = catalog.put_ext_str(sample).unwrap();
    assert_eq!(off1, off2, "Identical strings must return the same offset");

    let read_back = catalog.get_ext_str(off1).unwrap();
    assert_eq!(read_back, sample);

    // 2. Test large multi-page spanning string (> 10,000 bytes)
    let large_string = "A".repeat(12_345);
    let large_off = catalog.put_ext_str(&large_string).unwrap();
    let large_read = catalog.get_ext_str(large_off).unwrap();
    assert_eq!(large_read.len(), 12_345);
    assert_eq!(large_read, large_string);
}

#[test]
fn test_free_page_gc_recycling() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();
    let buffer_manager = BufferManager::with_page_count(50).unwrap();

    let graph_id = buffer_manager.register_graph(&path).unwrap();
    let catalog = GraphCatalog::create(buffer_manager.clone(), graph_id).unwrap();

    let page_count_before = buffer_manager.page_count(graph_id).unwrap();

    // Allocate a page
    let page1 = catalog
        .strings
        .allocate_page(&catalog.catalog_root)
        .unwrap();
    let p1_num = page1.page_number();
    drop(page1);

    assert_eq!(
        buffer_manager.page_count(graph_id).unwrap(),
        page_count_before + 1
    );

    // Free the page
    catalog
        .strings
        .free_page(p1_num, &catalog.catalog_root)
        .unwrap();

    // Allocate again: should recycle p1_num without increasing page_count
    let page2 = catalog
        .strings
        .allocate_page(&catalog.catalog_root)
        .unwrap();
    let p2_num = page2.page_number();
    drop(page2);

    assert_eq!(p2_num, p1_num, "Should have recycled the freed page");
    assert_eq!(
        buffer_manager.page_count(graph_id).unwrap(),
        page_count_before + 1,
        "Page count should not have increased"
    );
}

#[test]
fn test_dictionary_continuation_pages() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path().to_path_buf();
    let buffer_manager = BufferManager::with_page_count(100).unwrap();

    let graph_id = buffer_manager.register_graph(&path).unwrap();
    let catalog = GraphCatalog::create(buffer_manager.clone(), graph_id).unwrap();

    // Register 200 keys with long names to exceed Page 0's 4096-byte limit and force continuation pages
    for i in 0..200 {
        let key_name = format!("long_property_key_name_with_lots_of_characters_{:04}", i);
        let key_id = catalog.get_or_create_key_id(&key_name).unwrap();
        assert_eq!(key_id.id, i as u32);
    }

    buffer_manager.flush_all().unwrap();

    // Re-open and verify all 200 keys were read across continuation pages
    let buffer_manager2 = BufferManager::with_page_count(100).unwrap();
    let graph_id2 = buffer_manager2.register_graph(&path).unwrap();
    let catalog2 = GraphCatalog::open(buffer_manager2.clone(), graph_id2).unwrap();

    for i in 0..200 {
        let key_name = format!("long_property_key_name_with_lots_of_characters_{:04}", i);
        let key_id = catalog2.get_key_id(&key_name);
        assert!(key_id.is_valid(), "Key {} must be found", key_name);
        assert_eq!(key_id.id, i as u32);
    }
}

#[test]
fn test_global_catalog_registry() {
    let temp_file1 = NamedTempFile::new().unwrap();
    let temp_file2 = NamedTempFile::new().unwrap();

    let buffer_manager = BufferManager::with_page_count(100).unwrap();
    let mut catalog = Catalog::new();

    let (g1, cat1) = catalog
        .get_or_open_graph(buffer_manager.clone(), temp_file1.path())
        .unwrap();
    let (g2, cat2) = catalog
        .get_or_open_graph(buffer_manager.clone(), temp_file2.path())
        .unwrap();

    assert_eq!(g1, 0);
    assert_eq!(g2, 1);
    assert_eq!(catalog.num_graphs(), 2);

    cat1.get_or_create_label_id("LabelInGraph1").unwrap();
    cat2.get_or_create_label_id("LabelInGraph2").unwrap();

    assert!(cat1.get_label_id("LabelInGraph1").is_valid());
    assert!(!cat1.get_label_id("LabelInGraph2").is_valid());

    assert!(!cat2.get_label_id("LabelInGraph1").is_valid());
    assert!(cat2.get_label_id("LabelInGraph2").is_valid());
}

#[test]
fn test_value_encoding_and_ordering() {
    // Test basic values
    let v_null = Value::Null;
    let v_int = Value::from(42i64);
    let v_double = Value::from(std::f64::consts::PI);
    let v_bool = Value::from(true);
    let v_dec = Value::from(Decimal(12345));
    let dt_sample = DateTime::parse_datetime("2026-12-04T09:14:00.500Z").unwrap();
    let v_dt = Value::from(dt_sample);
    let v_str_inl = Value::from("short");

    assert!(v_null.is_null());
    assert!(v_int.is_int());
    assert_eq!(v_int.get_int(), Some(42));
    assert!(v_double.is_double());
    assert_eq!(v_double.get_double(), Some(std::f64::consts::PI));
    assert!(v_bool.is_bool());
    assert_eq!(v_bool.get_bool(), Some(true));
    assert!(v_dec.is_decimal());
    assert_eq!(v_dec.get_decimal(), Some(Decimal(12345)));
    assert!(v_dt.is_datetime());
    assert_eq!(v_dt.get_datetime(), Some(dt_sample));
    assert_eq!(v_dt.to_string(), "datetime(\"2026-12-04T09:14:00.500Z\")");

    // Test ordering
    assert!(v_null < v_int);
    assert!(v_int > v_null);
    assert!(v_int < Value::from(100i64));
    assert!(Value::from(10i64) < Value::from(20.0f64));

    // Test inline string roundtrip
    let rec = v_str_inl
        .to_record(|_| panic!("Should not be called for inline"))
        .unwrap();
    let decoded = Value::from_record(&rec, |_| panic!("Should not be called for inline")).unwrap();
    assert_eq!(decoded, v_str_inl);

    // Test int roundtrip
    let rec_int = v_int.to_record(|_| panic!()).unwrap();
    let decoded_int = Value::from_record(&rec_int, |_| panic!()).unwrap();
    assert_eq!(decoded_int, v_int);
}

#[test]
fn test_node_name_encoding_and_catalog_roundtrip() {
    use tucodb::catalog::NodeName;

    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(temp_file.path()).unwrap();
    let catalog = GraphCatalog::create(bm.clone(), gid).unwrap();

    let n_str = NodeId::new(1, gid);
    let n_u64 = NodeId::new(2, gid);
    let n_hex_inl = NodeId::new(3, gid);
    let n_hex_ext = NodeId::new(4, gid);
    let n_uuid = NodeId::new(5, gid);

    catalog
        .insert_node_name_typed(n_str, &NodeName::string("MY NAME"))
        .unwrap();
    catalog
        .insert_node_name_typed(n_u64, &NodeName::Uint64(u64::MAX))
        .unwrap();
    catalog
        .insert_node_name_typed(n_hex_inl, &NodeName::hex_from_str("0xFACADE").unwrap())
        .unwrap();
    catalog
        .insert_node_name_typed(
            n_hex_ext,
            &NodeName::hex_from_str("0x010203040506070809").unwrap(),
        )
        .unwrap();
    catalog
        .insert_node_name_typed(
            n_uuid,
            &NodeName::uuid_from_str("123e4567-e89b-12d3-a456-426614174000").unwrap(),
        )
        .unwrap();

    assert_eq!(catalog.get_node("MY NAME").unwrap(), Some(n_str));
    assert_eq!(catalog.get_node_by_uint64(u64::MAX).unwrap(), Some(n_u64));
    assert_eq!(
        catalog.get_node_by_hex("0x00facade").unwrap(),
        Some(n_hex_inl)
    );
    assert_eq!(
        catalog.get_node_by_hex("0x010203040506070809").unwrap(),
        Some(n_hex_ext)
    );
    assert_eq!(
        catalog
            .get_node_by_uuid("123E4567-E89B-12D3-A456-426614174000")
            .unwrap(),
        Some(n_uuid)
    );

    assert_eq!(
        catalog.get_node_name_typed(n_str).unwrap(),
        Some(NodeName::string("MY NAME"))
    );
    assert_eq!(
        catalog.get_node_name_typed(n_u64).unwrap(),
        Some(NodeName::Uint64(u64::MAX))
    );
    assert_eq!(
        catalog.get_node_name_typed(n_hex_inl).unwrap(),
        Some(NodeName::Hex(vec![0xFA, 0xCA, 0xDE]))
    );
    assert_eq!(
        catalog.get_node_name_typed(n_hex_ext).unwrap(),
        Some(NodeName::Hex(vec![1, 2, 3, 4, 5, 6, 7, 8, 9]))
    );
    assert_eq!(
        catalog.get_node_name_typed(n_uuid).unwrap(),
        Some(NodeName::uuid_from_str("123e4567-e89b-12d3-a456-426614174000").unwrap())
    );
}

#[test]
fn test_temporal_value_inline_bptree_and_collections_roundtrip() {
    use std::collections::BTreeMap;
    use tucodb::catalog::DateTimeType;

    let d_plain = DateTime::parse_date("2026-12-04").unwrap();
    let d_tz = DateTime::parse_date("2026-12-04-03:00").unwrap();
    let dt_utc_ms = DateTime::parse_datetime("2026-12-04T09:14:00.500Z").unwrap();
    let dt_tz = DateTime::parse_datetime("2026-12-04T06:14:00.500-03:00").unwrap();
    let dt_naive = DateTime::parse_datetime("2002-05-30T09:00:00").unwrap();
    let t_plain = DateTime::parse_time("09:00:00").unwrap();
    let t_tz_ms = DateTime::parse_time("09:14:00.500Z").unwrap();

    // Verify printing & types
    assert_eq!(d_plain.kind(), DateTimeType::Date);
    assert_eq!(d_plain.to_string(), "date(\"2026-12-04\")");
    assert_eq!(dt_utc_ms.kind(), DateTimeType::DateTime);
    assert_eq!(
        dt_utc_ms.to_string(),
        "datetime(\"2026-12-04T09:14:00.500Z\")"
    );
    assert_eq!(t_plain.kind(), DateTimeType::Time);
    assert_eq!(t_plain.to_string(), "time(\"09:00:00\")");

    // Verify 100% inline 8-byte serialization in Record<9> (no external storage called)
    for dt in [d_plain, d_tz, dt_utc_ms, dt_tz, dt_naive, t_plain, t_tz_ms] {
        let v = Value::from(dt);
        let rec = v
            .to_record(|_| panic!("DateTime must be stored inline in 8 bytes"))
            .unwrap();
        let decoded =
            Value::from_record(&rec, |_| panic!("DateTime must not read external storage"))
                .unwrap();
        let decoded_dt = decoded.get_datetime().expect("Expected DateTime");
        assert!(dt.identical(&decoded_dt));
        assert_eq!(decoded.to_string(), dt.to_string());
    }

    // Cross-type Date vs DateTime comparisons
    assert!(Value::from(dt_naive) < Value::from(d_plain));
    assert!(Value::from(d_plain) < Value::from(dt_utc_ms));
    assert_eq!(Value::from(dt_utc_ms), Value::from(dt_tz));
    assert!(Value::from(dt_utc_ms) < Value::from(t_plain));

    // Roundtrip inside List & Dict external blobs
    let list_val = Value::List(vec![
        Value::from(d_plain),
        Value::from(dt_utc_ms),
        Value::from(t_plain),
    ]);
    let list_bytes = Value::encode_list_bytes(list_val.get_list().unwrap());
    let decoded_list = Value::decode_list_bytes(&list_bytes).unwrap();
    assert_eq!(decoded_list, list_val);
    assert_eq!(
        decoded_list.to_string(),
        "[date(\"2026-12-04\"), datetime(\"2026-12-04T09:14:00.500Z\"), time(\"09:00:00\")]"
    );

    let mut map = BTreeMap::new();
    map.insert("d".to_string(), Value::from(d_plain));
    map.insert("dt".to_string(), Value::from(dt_tz));
    map.insert("t".to_string(), Value::from(t_tz_ms));
    let dict_val = Value::Dict(map);
    let dict_bytes = Value::encode_dict_bytes(dict_val.get_dict().unwrap());
    let decoded_dict = Value::decode_dict_bytes(&dict_bytes).unwrap();
    assert_eq!(decoded_dict, dict_val);
    assert_eq!(
        decoded_dict
            .get_dict()
            .unwrap()
            .get("dt")
            .unwrap()
            .to_string(),
        "datetime(\"2026-12-04T06:14:00.500-03:00\")"
    );
}

// ---------------------------------------------------------------------------------------------
// String store append cursor (finding C1 in docs/dev/review_findings.md)
// ---------------------------------------------------------------------------------------------

mod string_store_append_cursor {
    use tempfile::TempDir;
    use tucodb::{Database, DatabaseConfig, ImportConfig, PAGE_SIZE};

    const LAST_STR_PAGE_OFFSET: usize = 72;

    fn cfg() -> DatabaseConfig {
        DatabaseConfig::default().with_buffer_pool_mb(8)
    }

    fn qm_with_big_list() -> String {
        let items: Vec<String> = (0..1000).map(|i| i.to_string()).collect();
        format!("SB1 :StrBlob big:[{}]\nOTHER :Other\n", items.join(","))
    }

    fn read_big(db: &Database) -> String {
        let rows = db
            .query("MATCH (?a :StrBlob) WHERE ?a.big IS NOT NULL RETURN ?a.big")
            .unwrap();
        assert_eq!(rows.len(), 1);
        format!("{:?}", rows.rows()[0].get(0).unwrap())
    }

    fn read_string(db: &Database, name: &str) -> String {
        let rows = db
            .query(&format!("MATCH (?a :{name}) RETURN ?a.s"))
            .unwrap();
        assert_eq!(rows.len(), 1);
        match rows.rows()[0].get(0).unwrap() {
            tucodb::Value::String(s) => s.to_string(),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Imported multi-page blob ends on a continuation page; a write after reopen must not
    /// overwrite its tail.
    #[test]
    fn imported_multipage_blob_survives_append_after_reopen() {
        let dir = TempDir::new().unwrap();
        let (db, _) = Database::import_from_str(
            &qm_with_big_list(),
            dir.path(),
            ImportConfig::default(),
            cfg(),
        )
        .unwrap();
        let before = read_big(&db);
        drop(db);

        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        db.execute(&format!(
            "INSERT (SB2 :Short {{s: \"{}\"}})",
            "y".repeat(300)
        ))
        .unwrap();
        assert_eq!(read_big(&db), before);
        drop(db);

        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        assert_eq!(read_big(&db), before);
        assert_eq!(read_string(&db, "Short"), "y".repeat(300));
    }

    /// Same scenario with blobs written at runtime (not by the importer), across reopens.
    #[test]
    fn runtime_multipage_string_survives_append_after_reopen() {
        let dir = TempDir::new().unwrap();
        let (db, _) =
            Database::import_from_str("OTHER :Other\n", dir.path(), ImportConfig::default(), cfg())
                .unwrap();
        let long = "abcdefghij".repeat(900); // 9000 bytes: spans three pages
        db.execute(&format!("INSERT (L1 :Long {{s: \"{long}\"}})"))
            .unwrap();
        drop(db);

        for i in 0..3 {
            let db = Database::open_with_config(dir.path(), cfg()).unwrap();
            db.execute(&format!(
                "INSERT (X{i} :Extra{i} {{s: \"{}\"}})",
                "z".repeat(200 + i)
            ))
            .unwrap();
            assert_eq!(read_string(&db, "Long"), long);
        }
        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        assert_eq!(read_string(&db, "Long"), long);
        for i in 0..3 {
            assert_eq!(read_string(&db, &format!("Extra{i}")), "z".repeat(200 + i));
        }
    }

    /// Files written before the end-of-chain marker store 0 in the last page's next-page slot;
    /// the cursor must be recovered by walking the chain.
    #[test]
    fn legacy_file_without_chain_end_marker_recovers_cursor() {
        let dir = TempDir::new().unwrap();
        let (db, _) = Database::import_from_str(
            &qm_with_big_list(),
            dir.path(),
            ImportConfig::default(),
            cfg(),
        )
        .unwrap();
        let before = read_big(&db);
        drop(db);

        // Rewrite the last string page's slot to 0, as files written before the fix had it.
        let db_file = dir.path().join("graph.db");
        let mut bytes = std::fs::read(&db_file).unwrap();
        let last = u32::from_le_bytes(
            bytes[LAST_STR_PAGE_OFFSET..LAST_STR_PAGE_OFFSET + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        assert!(last > 1, "expected the list to span several string pages");
        bytes[last * PAGE_SIZE..last * PAGE_SIZE + 4].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&db_file, bytes).unwrap();

        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        assert_eq!(read_big(&db), before);
        db.execute(&format!(
            "INSERT (SB2 :Short {{s: \"{}\"}})",
            "y".repeat(300)
        ))
        .unwrap();
        assert_eq!(read_big(&db), before);
        drop(db);

        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        assert_eq!(read_big(&db), before);
        assert_eq!(read_string(&db, "Short"), "y".repeat(300));
    }

    /// Rollback must reset the cursor to the restored pages, not keep the rolled-back position.
    #[test]
    fn rollback_restores_string_append_cursor() {
        let dir = TempDir::new().unwrap();
        let (db, _) = Database::import_from_str(
            &qm_with_big_list(),
            dir.path(),
            ImportConfig::default(),
            cfg(),
        )
        .unwrap();
        let before = read_big(&db);

        {
            let mut tx = db.begin_write().unwrap();
            tx.execute(&format!(
                "INSERT (RB :Rolled {{s: \"{}\"}})",
                "r".repeat(5000)
            ))
            .unwrap();
            tx.rollback().unwrap();
        }
        db.execute(&format!(
            "INSERT (SB2 :Short {{s: \"{}\"}})",
            "y".repeat(300)
        ))
        .unwrap();
        assert_eq!(read_big(&db), before);
        assert_eq!(read_string(&db, "Short"), "y".repeat(300));
        drop(db);

        let db = Database::open_with_config(dir.path(), cfg()).unwrap();
        assert_eq!(read_big(&db), before);
        assert_eq!(read_string(&db, "Short"), "y".repeat(300));
        assert!(db.query("MATCH (?a :Rolled) RETURN ?a").unwrap().is_empty());
    }
}

/// C7: a node, edge, label or key stored as a property reads back as itself, not as `Int`, and
/// compares equal to the object it references.
#[test]
fn c7_graph_references_round_trip_as_themselves() {
    use tucodb::Database;
    let dir = tempfile::TempDir::new().unwrap();
    let db = Database::create(dir.path()).unwrap();
    db.execute("INSERT (A :N {v: 1}), (B :N {v: 2}), (A)-[:E {w: 1}]->(B)")
        .unwrap();
    db.execute("MATCH (?a :N), (?b :N) WHERE ?a.v == 1 AND ?b.v == 2 SET ?a.ref = ?b")
        .unwrap();
    db.execute("MATCH (?a)-[?e :E]->(?b) SET ?a.eref = ?e")
        .unwrap();

    let check = |db: &Database| {
        let r = db
            .query("MATCH (?a :N) WHERE ?a.v == 1 RETURN ?a.ref, ?a.eref")
            .unwrap();
        let row = r.rows()[0].values();
        assert!(
            matches!(row[0], Value::Node(_)),
            "node reference read back as {:?}",
            row[0]
        );
        assert!(
            matches!(row[1], Value::Edge(_)),
            "edge reference read back as {:?}",
            row[1]
        );
        let r = db
            .query("MATCH (?a :N), (?b :N) WHERE ?a.ref == ?b RETURN ?b.v")
            .unwrap();
        assert_eq!(r.rows().len(), 1);
        assert_eq!(r.rows()[0].values()[0], Value::Int(2));
    };
    check(&db);
    drop(db);
    check(&Database::open(dir.path()).unwrap());
}

/// C7: the 9-byte records of graph references keep their type and sort by id.
#[test]
fn c7_reference_records() {
    use tucodb::catalog::{KeyId, LabelId};
    let none = |_: &[u8]| -> tucodb::error::Result<u64> { unreachable!() };
    let get = |_: u64| -> tucodb::error::Result<Vec<u8>> { unreachable!() };
    let values = [
        Value::Node(NodeId::new(7, 0)),
        Value::Node(NodeId::new(300, 0)),
        Value::Edge(EdgeId::new(5, 0)),
        Value::Label(LabelId::new(3, 0)),
        Value::Key(KeyId::new(9, 0)),
    ];
    let records: Vec<_> = values.iter().map(|v| v.to_record(none).unwrap()).collect();
    for (v, r) in values.iter().zip(&records) {
        assert_eq!(&Value::from_record(r, get).unwrap(), v);
    }
    assert!(
        records[0].as_bytes() < records[1].as_bytes(),
        "records sort by id"
    );
    assert_ne!(
        Value::Int(7).to_record(none).unwrap().as_bytes(),
        records[0].as_bytes()
    );
}

/// C8: lists that are equal under `==` (`-0.0 == 0.0`, all NaNs equal) encode to the same
/// blob, so they deduplicate and a lookup by either finds the other.
#[test]
fn c8_equal_lists_encode_identically() {
    let enc = |v: f64| Value::encode_list_bytes(&[Value::Double(v)]);
    assert_eq!(enc(-0.0), enc(0.0));
    assert_eq!(enc(f64::from_bits(0x7FF8_0000_0000_0001)), enc(f64::NAN));
    let nested = |v: f64| Value::encode_list_bytes(&[Value::List(vec![Value::Double(v)])]);
    assert_eq!(nested(-0.0), nested(0.0));
    assert_ne!(enc(1.0), enc(0.0));
}

/// C9: a corrupt string length near `usize::MAX` is an error, not an overflow panic.
#[test]
fn c9_huge_nested_string_length_is_an_error() {
    // count = 1, TAG_STRING (6), LEB128 length = usize::MAX (10 bytes), then one byte.
    let mut bytes = vec![1u8, 6];
    bytes.extend_from_slice(&[0xFF; 9]);
    bytes.push(0x01);
    bytes.push(b'x');
    let res = std::panic::catch_unwind(|| Value::decode_list_bytes(&bytes));
    assert!(matches!(res, Ok(Err(_))), "expected an error, got {res:?}");
}

/// C10: an empty external blob is refused. Its length prefix is a 0 byte, which readers take
/// for the end of the string data, so the next blob would land on top of it.
#[test]
fn c10_empty_blob_is_refused() {
    let temp_file = NamedTempFile::new().unwrap();
    let buffer_manager = BufferManager::with_page_count(50).unwrap();
    let graph_id = buffer_manager.register_graph(temp_file.path()).unwrap();
    let catalog = GraphCatalog::create(buffer_manager.clone(), graph_id).unwrap();
    assert!(catalog.put_ext_bytes(&[]).is_err());
    let off = catalog
        .put_ext_bytes(b"a blob after the refused one")
        .unwrap();
    assert_eq!(
        catalog.get_ext_bytes(off).unwrap(),
        b"a blob after the refused one"
    );
}

#[test]
fn format_version_compatibility_rules() {
    use tucodb::FormatVersion;

    let supported = FormatVersion::new(1, 2, 0);
    assert_eq!(supported.to_string(), "1.2.0");

    // Same major and minor <= supported (any patch) are compatible
    assert!(FormatVersion::new(1, 0, 0).is_compatible_with(supported));
    assert!(FormatVersion::new(1, 2, 0).is_compatible_with(supported));
    assert!(FormatVersion::new(1, 2, 99).is_compatible_with(supported));
    assert!(FormatVersion::new(1, 1, 7).is_compatible_with(supported));

    // Newer minor or any major mismatch are incompatible
    assert!(!FormatVersion::new(1, 3, 0).is_compatible_with(supported));
    assert!(!FormatVersion::new(0, 9, 0).is_compatible_with(supported));
    assert!(!FormatVersion::new(2, 0, 0).is_compatible_with(supported));
}

#[test]
fn open_validates_on_disk_format_version_and_magic() {
    use std::fs::OpenOptions;
    use std::io::{Seek, SeekFrom, Write};
    use tucodb::{
        CURRENT_FORMAT_VERSION, Database, DatabaseConfig, DatabaseError, FormatVersion,
        ImportConfig,
    };

    let dir = tempfile::TempDir::new().unwrap();
    let db_dir = dir.path().join("ver_db");
    let db_file = db_dir.join("graph.db");

    // 1. Freshly created database records CURRENT_FORMAT_VERSION.
    {
        let db = Database::create(&db_dir).unwrap();
        assert_eq!(db.format_version(), CURRENT_FORMAT_VERSION);
    }

    let patch_version = |ver: FormatVersion| {
        let mut f = OpenOptions::new().write(true).open(&db_file).unwrap();
        f.seek(SeekFrom::Start(8)).unwrap();
        f.write_all(&[ver.major, ver.minor, ver.patch]).unwrap();
        f.sync_all().unwrap();
    };

    // 2. Same major/minor with a newer patch version opens cleanly.
    let newer_patch = FormatVersion::new(
        CURRENT_FORMAT_VERSION.major,
        CURRENT_FORMAT_VERSION.minor,
        CURRENT_FORMAT_VERSION.patch.saturating_add(5),
    );
    patch_version(newer_patch);
    {
        let db = Database::open(&db_dir).unwrap();
        assert_eq!(db.format_version(), newer_patch);
    }

    // 3. Newer minor version is rejected with IncompatibleFormatVersion.
    let newer_minor = FormatVersion::new(
        CURRENT_FORMAT_VERSION.major,
        CURRENT_FORMAT_VERSION.minor.saturating_add(1),
        0,
    );
    patch_version(newer_minor);
    match Database::open(&db_dir) {
        Err(DatabaseError::IncompatibleFormatVersion {
            path,
            found,
            supported,
        }) => {
            assert_eq!(found, newer_minor);
            assert_eq!(supported, CURRENT_FORMAT_VERSION);
            assert!(
                path.ends_with("graph.db"),
                "expected real db path, got {}",
                path.display()
            );
        }
        other => panic!("expected IncompatibleFormatVersion for newer minor, got {other:?}"),
    }

    // 4. Higher and lower major versions are rejected.
    for bad_major in [
        FormatVersion::new(CURRENT_FORMAT_VERSION.major.saturating_add(1), 0, 0),
        FormatVersion::new(CURRENT_FORMAT_VERSION.major.saturating_sub(1), 9, 0),
    ] {
        patch_version(bad_major);
        match Database::open(&db_dir) {
            Err(DatabaseError::IncompatibleFormatVersion { found, .. }) => {
                assert_eq!(found, bad_major);
            }
            other => panic!("expected IncompatibleFormatVersion for {bad_major}, got {other:?}"),
        }
    }

    // 5. Corrupted magic number returns CorruptedDatabase with the real file path.
    {
        let mut f = OpenOptions::new().write(true).open(&db_file).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(b"BADMAGIC").unwrap();
        f.sync_all().unwrap();
    }
    match Database::open(&db_dir) {
        Err(DatabaseError::CorruptedDatabase(path, msg)) => {
            assert!(
                path.ends_with("graph.db"),
                "expected real db path, got {}",
                path.display()
            );
            assert!(msg.contains("magic"), "unexpected error message: {msg}");
        }
        other => panic!("expected CorruptedDatabase for bad magic, got {other:?}"),
    }

    // 6. Bulk-imported databases also record CURRENT_FORMAT_VERSION.
    let imported_dir = dir.path().join("imported_db");
    let (imported, _) = Database::import_from_str(
        "N1 :Person name:\"Ada\"\n",
        &imported_dir,
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(imported.format_version(), CURRENT_FORMAT_VERSION);
}
