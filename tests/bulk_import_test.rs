use tempfile::{NamedTempFile, TempDir};

use tucodb::catalog::import::{BulkImporter, ImportConfig};
use tucodb::catalog::{GraphCatalog, NodeName, Value, ValueDiskType};
use tucodb::storage::bplus_tree::Record;
use tucodb::storage::buffer_manager::BufferManager;

#[test]
fn test_end_to_end_bulk_import_and_catalog_open() {
    let input = r#"
# Nodes
Alice :Person :Employee name:"Alice Cooper" age:30 active:true
Bob :Person name:"Robert" age:25
Charlie :Person name:"Charlie Brown" age:40
0x01A3 :Device ip:"192.168.1.1"
_n1 :NumericNode weight:75
LongNode :Resource desc:"This is an external string that exceeds 8 bytes significantly"

# Edges
Alice -> Bob :KNOWS since:2020 weight:1.5
Bob -> Charlie :KNOWS since:2021
Charlie <- Alice :MANAGES since:2019 active:true
0x01A3 -> Alice :ASSIGNED_TO
"#;

    let _db_temp = TempDir::new().unwrap();
    let db_path = _db_temp.path().join("graph.db");

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.parsing_errors, 0);
    assert_eq!(summary.node_count, 6);
    assert_eq!(summary.edge_count, 4);
    assert!(summary.total_pages > 1);

    // Open the imported graph using BufferManager and GraphCatalog::open
    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    assert_eq!(gid, 0);

    let catalog = GraphCatalog::open(bm.clone(), gid).unwrap();

    // 1. Verify global counts
    assert_eq!(catalog.node_count_estimation(), 6);
    assert_eq!(catalog.edge_count_estimation(), 4);

    // 2. Verify label dictionary and counts
    let l_person = catalog.get_label_id("Person");
    let l_emp = catalog.get_label_id("Employee");
    let l_device = catalog.get_label_id("Device");
    let l_knows = catalog.get_label_id("KNOWS");
    let l_manages = catalog.get_label_id("MANAGES");
    let l_assigned = catalog.get_label_id("ASSIGNED_TO");

    assert!(l_person.is_valid());
    assert!(l_emp.is_valid());
    assert!(l_device.is_valid());
    assert!(l_knows.is_valid());
    assert!(l_manages.is_valid());
    assert!(l_assigned.is_valid());

    assert_eq!(catalog.nodes_with_label_count(l_person), 3);
    assert_eq!(catalog.nodes_with_label_count(l_emp), 1);
    assert_eq!(catalog.nodes_with_label_count(l_device), 1);
    assert_eq!(catalog.edges_with_label_count(l_knows), 2);
    assert_eq!(catalog.edges_with_label_count(l_manages), 1);
    assert_eq!(catalog.edges_with_label_count(l_assigned), 1);

    // 3. Verify key dictionary and counts
    let k_name = catalog.get_key_id("name");
    let k_age = catalog.get_key_id("age");
    let k_active = catalog.get_key_id("active");
    let k_since = catalog.get_key_id("since");

    assert!(k_name.is_valid());
    assert!(k_age.is_valid());
    assert!(k_active.is_valid());
    assert!(k_since.is_valid());

    assert_eq!(catalog.nodes_with_key_count(k_name), 3);
    assert_eq!(catalog.nodes_with_key_count(k_age), 3);
    assert_eq!(catalog.edges_with_key_count(k_since), 3);

    // 4. Verify node name lookups
    let alice_node = catalog
        .get_node("Alice")
        .unwrap()
        .expect("Alice must exist");
    let bob_node = catalog.get_node("Bob").unwrap().expect("Bob must exist");
    let charlie_node = catalog
        .get_node("Charlie")
        .unwrap()
        .expect("Charlie must exist");
    let long_node = catalog
        .get_node("LongNode")
        .unwrap()
        .expect("LongNode must exist");

    assert_eq!(
        catalog.get_node_name(alice_node).unwrap(),
        Some(Value::from("Alice"))
    );
    assert_eq!(
        catalog.get_node_name(bob_node).unwrap(),
        Some(Value::from("Bob"))
    );
    assert_eq!(
        catalog.get_node_name(charlie_node).unwrap(),
        Some(Value::from("Charlie"))
    );
    assert_eq!(
        catalog.get_node_name(long_node).unwrap(),
        Some(Value::from("LongNode"))
    );

    // 5. Verify edge lookup in from_to_label_edge
    // Alice -> Bob :KNOWS
    let from_bytes = alice_node.to_6_bytes();
    let to_bytes = bob_node.to_6_bytes();
    let label_bytes = l_knows.to_4_bytes();

    let mut min_rec = [0u8; 22];
    min_rec[0..6].copy_from_slice(&from_bytes);
    min_rec[6..12].copy_from_slice(&to_bytes);
    min_rec[12..16].copy_from_slice(&label_bytes);

    let mut max_rec = [0xFFu8; 22];
    max_rec[0..6].copy_from_slice(&from_bytes);
    max_rec[6..12].copy_from_slice(&to_bytes);
    max_rec[12..16].copy_from_slice(&label_bytes);

    let mut edge_iter = catalog
        .from_to_label_edge
        .get_range(&Record::new(min_rec), &Record::new(max_rec))
        .unwrap();

    let found_edge = edge_iter
        .next()
        .expect("Alice->Bob edge must be found")
        .unwrap();
    assert_eq!(&found_edge[0..6], &from_bytes);
    assert_eq!(&found_edge[6..12], &to_bytes);
    assert_eq!(&found_edge[12..16], &label_bytes);

    // 6. Verify external string retrieval
    let offset = catalog
        .get_ext_str_offset("This is an external string that exceeds 8 bytes significantly")
        .unwrap()
        .expect("External string must be indexed in Ext2ID");

    let read_str = catalog.get_ext_str(offset).unwrap();
    assert_eq!(
        read_str,
        "This is an external string that exceeds 8 bytes significantly"
    );
}

#[test]
fn test_bulk_import_disk_spillover() {
    let temp_dir = tempfile::tempdir().unwrap();
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

    // Configure small mem limit (10 tuples) to force frequent flushes to temporary files
    let config = ImportConfig {
        temp_dir: Some(temp_dir.path().to_path_buf()),
        mem_limit_tuples: 10,
    };

    let mut importer = BulkImporter::new(config).unwrap();

    let mut input = String::new();
    // Generate 50 nodes and 50 edges
    for i in 0..50 {
        input.push_str(&format!("node_{:03} :LabelA prop:{}\n", i, i * 10));
    }
    for i in 0..49 {
        input.push_str(&format!(
            "node_{:03} -> node_{:03} :CONNECTS weight:1.0\n",
            i,
            i + 1
        ));
    }

    let summary = importer.import_from_str(&input, &db_path).unwrap();
    assert_eq!(summary.node_count, 50);
    assert_eq!(summary.edge_count, 49);

    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    assert_eq!(catalog.node_count_estimation(), 50);
    assert_eq!(catalog.edge_count_estimation(), 49);

    let l_a = catalog.get_label_id("LabelA");
    assert_eq!(catalog.nodes_with_label_count(l_a), 50);

    let l_conn = catalog.get_label_id("CONNECTS");
    assert_eq!(catalog.edges_with_label_count(l_conn), 49);
}

#[test]
fn test_bulk_import_multi_pass_external_sort_matches_in_memory() {
    let mut input = String::new();
    for i in (0..80).rev() {
        input.push_str(&format!(
            "node_{:03} :LabelA :LabelB prop:{} tag:\"external_string_value_{:03}\"\n",
            i,
            i % 15,
            i % 20
        ));
    }
    for i in (0..79).rev() {
        input.push_str(&format!(
            "node_{:03} -> node_{:03} :CONNECTS weight:{}\n",
            i,
            (i + 7) % 80,
            i % 10
        ));
    }

    let temp_dir = tempfile::tempdir().unwrap();
    let db_disk_dir = TempDir::new().unwrap();
    let db_disk_path = db_disk_dir.path().join("graph.db");
    let db_mem_dir = TempDir::new().unwrap();
    let db_mem_path = db_mem_dir.path().join("graph.db");

    // Very small mem_limit_tuples (3) forces multi-pass external merge sort on all streams.
    let mut disk_importer = BulkImporter::new(ImportConfig {
        temp_dir: Some(temp_dir.path().to_path_buf()),
        mem_limit_tuples: 3,
    })
    .unwrap();
    let mut mem_importer = BulkImporter::new(ImportConfig::default()).unwrap();

    let disk_summary = disk_importer
        .import_from_str(&input, &db_disk_path)
        .unwrap();
    let mem_summary = mem_importer.import_from_str(&input, &db_mem_path).unwrap();

    assert_eq!(disk_summary.node_count, mem_summary.node_count);
    assert_eq!(disk_summary.edge_count, mem_summary.edge_count);
    assert_eq!(disk_summary.node_label_count, mem_summary.node_label_count);
    assert_eq!(disk_summary.node_key_count, mem_summary.node_key_count);
    assert_eq!(disk_summary.edge_key_count, mem_summary.edge_key_count);
    assert_eq!(disk_summary.total_pages, mem_summary.total_pages);

    // The entire produced .db files should be byte-for-byte identical.
    let disk_bytes = std::fs::read(&db_disk_path).unwrap();
    let mem_bytes = std::fs::read(&db_mem_path).unwrap();
    assert_eq!(disk_bytes, mem_bytes);

    // The same with the temporary files in another file system, as the browser does, from a
    // compressed stream. It leaves only the database, and reports each tree.
    let fs = tucodb::MemFs::new();
    let vfs = tucodb::Vfs::Memory(std::sync::Arc::clone(&fs));
    let config = ImportConfig {
        temp_dir: Some("/.sort".into()),
        mem_limit_tuples: 3,
    };
    let mut importer = BulkImporter::new_with_vfs(config, vfs.clone()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    importer.on_tree_built(move |n| tx.send(n).unwrap());
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, input.as_bytes()).unwrap();
    let mut packed = std::io::Cursor::new(gz.finish().unwrap());
    importer
        .import_from_reader(&mut packed, "/db/graph.db")
        .unwrap();
    drop(importer);
    assert_eq!(fs.read_file("/db/graph.db").unwrap(), mem_bytes);
    assert_eq!(
        rx.iter().collect::<Vec<_>>(),
        (0..=tucodb::IMPORT_TREES).collect::<Vec<_>>()
    );
    let left = vfs
        .read_dir_names(std::path::Path::new("/.sort"))
        .unwrap_or_default();
    assert!(left.is_empty(), "sort files left behind: {left:?}");
}

#[test]
fn test_import_db_graph_file() {
    let input = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Married date:"2020-01-01" valid:true
N2->N1 :Father
N3->N1 :Mother
"#;
    let _db_temp = TempDir::new().unwrap();
    let db_path = _db_temp.path().join("graph.db");

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.parsing_errors, 0);
    assert_eq!(summary.node_count, 3);
    assert_eq!(summary.edge_count, 3);
    assert_eq!(summary.node_label_count, 3);
    assert_eq!(summary.node_key_count, 6);
    assert_eq!(summary.edge_key_count, 2);

    // Open the imported graph using BufferManager and GraphCatalog::open
    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    // 1. Verify global counts
    assert_eq!(catalog.node_count_estimation(), 3);
    assert_eq!(catalog.edge_count_estimation(), 3);

    // 2. Verify label dictionary and counts
    let l_person = catalog.get_label_id("Person");
    let l_married = catalog.get_label_id("Married");
    let l_father = catalog.get_label_id("Father");
    let l_mother = catalog.get_label_id("Mother");

    assert!(l_person.is_valid());
    assert!(l_married.is_valid());
    assert!(l_father.is_valid());
    assert!(l_mother.is_valid());

    assert_eq!(catalog.nodes_with_label_count(l_person), 3);
    assert_eq!(catalog.edges_with_label_count(l_married), 1);
    assert_eq!(catalog.edges_with_label_count(l_father), 1);
    assert_eq!(catalog.edges_with_label_count(l_mother), 1);

    // 3. Verify key dictionary and counts
    let k_age = catalog.get_key_id("age");
    let k_name = catalog.get_key_id("name");
    let k_date = catalog.get_key_id("date");
    let k_valid = catalog.get_key_id("valid");

    assert!(k_age.is_valid());
    assert!(k_name.is_valid());
    assert!(k_date.is_valid());
    assert!(k_valid.is_valid());

    assert_eq!(catalog.nodes_with_key_count(k_age), 3);
    assert_eq!(catalog.nodes_with_key_count(k_name), 3);
    assert_eq!(catalog.edges_with_key_count(k_date), 1);
    assert_eq!(catalog.edges_with_key_count(k_valid), 1);

    // 4. Verify node name lookups
    let n1 = catalog.get_node("N1").unwrap().expect("N1 must exist");
    let n2 = catalog.get_node("N2").unwrap().expect("N2 must exist");
    let n3 = catalog.get_node("N3").unwrap().expect("N3 must exist");

    assert_eq!(catalog.get_node_name(n1).unwrap(), Some(Value::from("N1")));
    assert_eq!(catalog.get_node_name(n2).unwrap(), Some(Value::from("N2")));
    assert_eq!(catalog.get_node_name(n3).unwrap(), Some(Value::from("N3")));

    // 5. Verify edges in from_to_label_edge
    // N2 -> N3 :Married
    let n2_bytes = n2.to_6_bytes();
    let n3_bytes = n3.to_6_bytes();
    let n1_bytes = n1.to_6_bytes();
    let married_bytes = l_married.to_4_bytes();
    let father_bytes = l_father.to_4_bytes();
    let mother_bytes = l_mother.to_4_bytes();

    let check_edge = |from: [u8; 6], to: [u8; 6], label: [u8; 4]| {
        let mut min_rec = [0u8; 22];
        min_rec[0..6].copy_from_slice(&from);
        min_rec[6..12].copy_from_slice(&to);
        min_rec[12..16].copy_from_slice(&label);

        let mut max_rec = [0xFFu8; 22];
        max_rec[0..6].copy_from_slice(&from);
        max_rec[6..12].copy_from_slice(&to);
        max_rec[12..16].copy_from_slice(&label);

        let mut iter = catalog
            .from_to_label_edge
            .get_range(&Record::new(min_rec), &Record::new(max_rec))
            .unwrap();
        let found = iter.next().expect("Edge must be found").unwrap();
        assert_eq!(&found[0..6], &from);
        assert_eq!(&found[6..12], &to);
        assert_eq!(&found[12..16], &label);
    };

    check_edge(n2_bytes, n3_bytes, married_bytes);
    check_edge(n2_bytes, n1_bytes, father_bytes);
    check_edge(n3_bytes, n1_bytes, mother_bytes);

    // 6. Verify external strings
    for name in &["John Senior", "2020-01-01"] {
        let offset = catalog
            .get_ext_str_offset(name)
            .unwrap()
            .unwrap_or_else(|| panic!("String '{}' must be in Ext2ID", name));
        let read = catalog.get_ext_str(offset).unwrap();
        assert_eq!(&read, name);
    }
}

#[test]
fn test_bulk_import_all_node_name_types_and_disk_formats() {
    let input = r#"
# 1. String node names: unquoted & quoted equivalence, escapes, inline vs external
N1 :StrNode a:1
"N1" :SameNode b:2
"MY NAME" :QuotedSpace
"quote: \"hi\" \\ slash" :EscapedExt
"LongExternalStringName" :ExtStr

# 2. uint64 node names (_n<uint64>) and distinction from quoted "_n1"
_n0 :UintNode val:0
_n1 :UintNode val:1
_n18446744073709551615 :UintNode val:2
"_n1" :QuotedStringNotUint

# 3. HEX node names: inline, case-insensitive, odd-nibble left-padding, leading-zero normalization, external raw bytes
0xFACADE :HexInl tag:"first"
0xfacade :HexInlSame
0x00FACADE :HexInlZeroNorm
0x000000000000000000FACADE :HexInlLongZeroNorm
0xABC :HexOdd
0x0 :HexZero
0x0102030405060708 :HexInl8B
0x010203040506070809 :HexExt9B
0x0102030405060708090a0b0c0d0e0f10 :HexExt16B
"0xFACADE" :QuotedStringNotHex

# 4. UUID node names: 16 raw bytes on disk, case-insensitive, distinct from quoted UUID string
123e4567-e89b-12d3-a456-426614174000 :UuidNode
123E4567-E89B-12D3-A456-426614174000 :UuidNodeUpper
"123e4567-e89b-12d3-a456-426614174000" :QuotedStringNotUuid

# Edges mixing all 4 node name types (including no-space arrows)
"N1"->0xFACADE :TO_HEX
0x0ABC -> _n1 :ODD_HEX_TO_UINT
123e4567-e89b-12d3-a456-426614174000->_n18446744073709551615 :UUID_TO_MAX_UINT
0x010203040506070809 <- "MY NAME" :FROM_QUOTED
"#;

    let _db_temp = TempDir::new().unwrap();
    let db_path = _db_temp.path().join("graph.db");

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.parsing_errors, 0);
    // Distinct nodes:
    // Strings (7): N1, "MY NAME", "quote: \"hi\" \\ slash", "LongExternalStringName", "_n1", "0xFACADE", "123e4567-..."
    // Uint64 (3): _n0, _n1, _n(u64::MAX)
    // Hex (6): 0xFACADE, 0x0ABC, 0x00, 0x0102030405060708, 0x010203040506070809, 0x01..10
    // Uuid (1): 123e4567-e89b-12d3-a456-426614174000
    assert_eq!(summary.node_count, 17);
    assert_eq!(summary.edge_count, 4);

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    // Helper to read raw 9-byte NodeNameID record from node_name B+Tree
    let get_raw_name_rec = |nid: tucodb::NodeId| -> Record<9> {
        let nb = nid.to_6_bytes();
        let mut min_r = [0u8; 15];
        min_r[0..6].copy_from_slice(&nb);
        let mut max_r = [0xFFu8; 15];
        max_r[0..6].copy_from_slice(&nb);
        let rec = catalog
            .node_name
            .get_range(&Record::new(min_r), &Record::new(max_r))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        Record::<9>::from_slice(&rec[6..15])
    };

    // 1. String: N1 and "N1" merged into one node with both labels & properties
    let n1 = catalog.get_node("N1").unwrap().expect("N1 must exist");
    assert_eq!(
        catalog.get_node_labels(n1).unwrap(),
        vec!["SameNode", "StrNode"]
    );
    let n1_props = catalog.get_node_properties(n1).unwrap();
    assert_eq!(n1_props.get("a"), Some(&Value::Int(1)));
    assert_eq!(n1_props.get("b"), Some(&Value::Int(2)));
    assert_eq!(
        catalog.get_node_name_typed(n1).unwrap(),
        Some(NodeName::string("N1"))
    );

    let my_name = catalog
        .get_node("MY NAME")
        .unwrap()
        .expect("MY NAME must exist");
    assert_eq!(
        catalog.get_node_name_typed(my_name).unwrap(),
        Some(NodeName::string("MY NAME"))
    );
    assert_eq!(
        catalog
            .get_node_name_typed(my_name)
            .unwrap()
            .unwrap()
            .to_string(),
        "\"MY NAME\""
    );

    let escaped = catalog
        .get_node("quote: \"hi\" \\ slash")
        .unwrap()
        .expect("Escaped node must exist");
    assert_eq!(
        catalog.get_node_name_typed(escaped).unwrap(),
        Some(NodeName::string("quote: \"hi\" \\ slash"))
    );

    // 2. uint64 (_n<u64>): stored inline as ValueDiskType::Uint64, distinct from quoted "_n1"
    let u0 = catalog
        .get_node_by_uint64(0)
        .unwrap()
        .expect("_n0 must exist");
    let u1 = catalog
        .get_node_by_uint64(1)
        .unwrap()
        .expect("_n1 must exist");
    let umax = catalog
        .get_node_by_uint64(u64::MAX)
        .unwrap()
        .expect("_n(u64::MAX) must exist");
    let str_n1 = catalog
        .get_node("_n1")
        .unwrap()
        .expect("\"_n1\" must exist");
    assert_ne!(u1, str_n1);

    let u1_rec = get_raw_name_rec(u1);
    assert_eq!(u1_rec[0], ValueDiskType::Uint64 as u8);
    assert_eq!(&u1_rec[1..9], &1u64.to_be_bytes());
    assert_eq!(
        catalog.get_node_name_typed(u1).unwrap(),
        Some(NodeName::Uint64(1))
    );
    assert_eq!(catalog.get_node_name(u1).unwrap(), Some(Value::from("_n1")));
    assert_eq!(
        catalog.get_node_name_typed(u0).unwrap(),
        Some(NodeName::Uint64(0))
    );
    assert_eq!(
        catalog.get_node_name_typed(umax).unwrap(),
        Some(NodeName::Uint64(u64::MAX))
    );
    assert_eq!(
        catalog.get_node_name(umax).unwrap(),
        Some(Value::from(format!("_n{}", u64::MAX)))
    );

    // 3. HEX inline: 0xFACADE right-aligned in 8 bytes [00, 00, 00, 00, 00, FA, CA, DE]
    let hex_facade = catalog
        .get_node_by_hex("0xFACADE")
        .unwrap()
        .expect("0xFACADE must exist");
    assert_eq!(
        catalog.get_node_by_hex("0xfacade").unwrap(),
        Some(hex_facade)
    );
    assert_eq!(
        catalog.get_node_by_hex("0x00FACADE").unwrap(),
        Some(hex_facade)
    );
    assert_eq!(
        catalog.get_node_labels(hex_facade).unwrap(),
        vec![
            "HexInl",
            "HexInlLongZeroNorm",
            "HexInlSame",
            "HexInlZeroNorm"
        ]
    );
    let facade_rec = get_raw_name_rec(hex_facade);
    assert_eq!(
        facade_rec.as_bytes(),
        &[ValueDiskType::HexInl as u8, 0, 0, 0, 0, 0, 0xFA, 0xCA, 0xDE]
    );
    assert_eq!(
        catalog.get_node_name_typed(hex_facade).unwrap(),
        Some(NodeName::Hex(vec![0xFA, 0xCA, 0xDE]))
    );
    assert_eq!(
        catalog.get_node_name(hex_facade).unwrap(),
        Some(Value::from("0xFACADE"))
    );
    let str_facade = catalog
        .get_node("0xFACADE")
        .unwrap()
        .expect("\"0xFACADE\" must exist");
    assert_ne!(hex_facade, str_facade);

    // Odd hex digits left-padded: 0xABC == 0x0ABC -> [0x0A, 0xBC]
    let hex_odd = catalog
        .get_node_by_hex("0xABC")
        .unwrap()
        .expect("0xABC must exist");
    assert_eq!(catalog.get_node_by_hex("0x0ABC").unwrap(), Some(hex_odd));
    let odd_rec = get_raw_name_rec(hex_odd);
    assert_eq!(
        odd_rec.as_bytes(),
        &[ValueDiskType::HexInl as u8, 0, 0, 0, 0, 0, 0, 0x0A, 0xBC]
    );
    assert_eq!(
        catalog.get_node_name(hex_odd).unwrap(),
        Some(Value::from("0x0ABC"))
    );

    // 0x0 -> [0x00]
    let hex_zero = catalog
        .get_node_by_hex("0x0")
        .unwrap()
        .expect("0x0 must exist");
    assert_eq!(catalog.get_node_by_hex("0x00").unwrap(), Some(hex_zero));
    assert_eq!(
        get_raw_name_rec(hex_zero).as_bytes(),
        &[ValueDiskType::HexInl as u8, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(
        catalog.get_node_name(hex_zero).unwrap(),
        Some(Value::from("0x00"))
    );

    // 8-byte hex fits inline in HEX_INL
    let hex_8b = catalog
        .get_node_by_hex("0x0102030405060708")
        .unwrap()
        .expect("8-byte hex must exist");
    assert_eq!(
        get_raw_name_rec(hex_8b).as_bytes(),
        &[
            ValueDiskType::HexInl as u8,
            0x01,
            0x02,
            0x03,
            0x04,
            0x05,
            0x06,
            0x07,
            0x08
        ]
    );

    // 9-byte and 16-byte hex stored externally as RAW BYTES (not ASCII hex strings!)
    let hex_9b = catalog
        .get_node_by_hex("0x010203040506070809")
        .unwrap()
        .expect("9-byte hex must exist");
    let hex_9b_rec = get_raw_name_rec(hex_9b);
    assert_eq!(hex_9b_rec[0], ValueDiskType::HexExt as u8);
    assert_eq!(hex_9b_rec[1], 0x01);
    assert_eq!(hex_9b_rec[2], 0x02);
    let hex_9b_off = Value::decode_ext_offset(hex_9b_rec.as_bytes());
    let hex_9b_ext = catalog.get_ext_bytes(hex_9b_off).unwrap();
    assert_eq!(hex_9b_ext, vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(
        catalog.get_node_name(hex_9b).unwrap(),
        Some(Value::from("0x010203040506070809"))
    );

    let hex_16b = catalog
        .get_node_by_hex("0x0102030405060708090A0B0C0D0E0F10")
        .unwrap()
        .expect("16-byte hex must exist");
    let hex_16b_rec = get_raw_name_rec(hex_16b);
    assert_eq!(hex_16b_rec[0], ValueDiskType::HexExt as u8);
    let hex_16b_off = Value::decode_ext_offset(hex_16b_rec.as_bytes());
    assert_eq!(catalog.get_ext_bytes(hex_16b_off).unwrap().len(), 16);

    // 4. UUID stored on disk as 16 raw bytes (not 36 ASCII chars!), case-insensitive
    let uuid_str = "123e4567-e89b-12d3-a456-426614174000";
    let uuid_node = catalog
        .get_node_by_uuid(uuid_str)
        .unwrap()
        .expect("UUID node must exist");
    assert_eq!(
        catalog
            .get_node_by_uuid("123E4567-E89B-12D3-A456-426614174000")
            .unwrap(),
        Some(uuid_node)
    );
    assert_eq!(
        catalog.get_node_labels(uuid_node).unwrap(),
        vec!["UuidNode", "UuidNodeUpper"]
    );
    let uuid_rec = get_raw_name_rec(uuid_node);
    assert_eq!(uuid_rec[0], ValueDiskType::Uuid as u8);
    assert_eq!(uuid_rec[1], 0x12);
    assert_eq!(uuid_rec[2], 0x3e);
    let uuid_off = Value::decode_ext_offset(uuid_rec.as_bytes());
    let uuid_ext = catalog.get_ext_bytes(uuid_off).unwrap();
    assert_eq!(
        uuid_ext,
        vec![
            0x12, 0x3e, 0x45, 0x67, 0xe8, 0x9b, 0x12, 0xd3, 0xa4, 0x56, 0x42, 0x66, 0x14, 0x17,
            0x40, 0x00
        ]
    );
    assert_eq!(uuid_ext.len(), 16);
    assert_eq!(
        catalog.get_node_name(uuid_node).unwrap(),
        Some(Value::from(uuid_str))
    );

    // Quoted UUID string is a separate StrExt node storing 36 UTF-8 bytes
    let str_uuid = catalog
        .get_node(uuid_str)
        .unwrap()
        .expect("Quoted UUID string node must exist");
    assert_ne!(uuid_node, str_uuid);
    let str_uuid_rec = get_raw_name_rec(str_uuid);
    assert_eq!(str_uuid_rec[0], ValueDiskType::StrExt as u8);
    let str_uuid_off = Value::decode_ext_offset(str_uuid_rec.as_bytes());
    assert_eq!(catalog.get_ext_bytes(str_uuid_off).unwrap().len(), 36);
}

#[test]
fn test_bulk_import_rejects_invalid_node_names() {
    let input = r#"
ValidNode :Ok
_a1 :OldAnonPrefixRejected
_invalid_underscore :MustBeQuoted
_n18446744073709551616 :Uint64Overflow
_n99999999999999999999999999 :Uint64HugeOverflow
0x :EmptyHex
0x123G :NonHexDigit
12345 :BareNumberNotNodeName
@special :UnquotedSpecialChar
"unterminated string :MissingQuote
AnotherValid :Ok
"#;

    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.node_count, 2);
    assert_eq!(summary.parsing_errors, 9);
    assert!(
        summary
            .error_messages
            .iter()
            .any(|m| m.contains("_n18446744073709551616") && m.contains("exceeds u64::MAX")),
        "Expected u64::MAX overflow message for _n18446744073709551616, got {:?}",
        summary.error_messages
    );
    assert!(
        summary
            .error_messages
            .iter()
            .any(|m| m.contains("_n99999999999999999999999999") && m.contains("exceeds u64::MAX")),
        "Expected u64::MAX overflow message for _n99999999999999999999999999, got {:?}",
        summary.error_messages
    );
}

#[test]
fn test_bulk_import_temporal_values_inline_and_nested() {
    use tucodb::catalog::{DateTime, DateTimeType};

    let input = r#"
E1 :Event key1: date("2026-12-04") key2:time("09:00:00") key3:datetime("2002-05-30T09:00:00")
E2 :Event key1: date("2026-12-04Z") key2: time("09:14:00.500Z") key3: dateTime("2026-12-04T09:14:00.500Z")
E3 :Event key3: datetime("2026-12-04T06:14:00.500-03:00") list_prop: [date("1999-12-31"), time("23:59:59"), datetime("2000-01-01T00:00:00Z")] dict_prop: { start: date("2020-02-29"), at: time("12:30:00-03:00") }
E1 -> E2 :BEFORE at: datetime("2026-12-04T09:14:00.500Z") on: date("2026-12-04")
"#;

    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.parsing_errors, 0, "{:?}", summary.error_messages);
    assert_eq!(summary.node_count, 3);
    assert_eq!(summary.edge_count, 1);

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    let e1 = catalog.get_node("E1").unwrap().unwrap();
    let e2 = catalog.get_node("E2").unwrap().unwrap();
    let e3 = catalog.get_node("E3").unwrap().unwrap();

    let props1 = catalog.get_node_properties(e1).unwrap();
    assert_eq!(props1["key1"].to_string(), "date(\"2026-12-04\")");
    assert_eq!(
        props1["key1"].get_datetime().unwrap().kind(),
        DateTimeType::Date
    );
    assert_eq!(props1["key2"].to_string(), "time(\"09:00:00\")");
    assert_eq!(
        props1["key2"].get_datetime().unwrap().kind(),
        DateTimeType::Time
    );
    assert_eq!(
        props1["key3"].to_string(),
        "datetime(\"2002-05-30T09:00:00\")"
    );
    assert_eq!(
        props1["key3"].get_datetime().unwrap().kind(),
        DateTimeType::DateTime
    );

    let props2 = catalog.get_node_properties(e2).unwrap();
    assert_eq!(props2["key1"].to_string(), "date(\"2026-12-04Z\")");
    assert_eq!(props2["key2"].to_string(), "time(\"09:14:00.500Z\")");
    assert_eq!(
        props2["key3"].to_string(),
        "datetime(\"2026-12-04T09:14:00.500Z\")"
    );

    let props3 = catalog.get_node_properties(e3).unwrap();
    assert_eq!(
        props3["key3"].to_string(),
        "datetime(\"2026-12-04T06:14:00.500-03:00\")"
    );
    // Same UTC instant across timezones
    assert_eq!(props2["key3"], props3["key3"]);
    assert_eq!(
        props3["list_prop"].to_string(),
        "[date(\"1999-12-31\"), time(\"23:59:59\"), datetime(\"2000-01-01T00:00:00Z\")]"
    );
    assert_eq!(
        props3["dict_prop"].get_dict().unwrap()["start"],
        Value::from(DateTime::parse_date("2020-02-29").unwrap())
    );

    // Check edge properties
    let edge_props = catalog
        .get_edge_properties(tucodb::catalog::EdgeId::new(0, gid))
        .unwrap();
    assert_eq!(
        edge_props["at"].to_string(),
        "datetime(\"2026-12-04T09:14:00.500Z\")"
    );
    assert_eq!(edge_props["on"].to_string(), "date(\"2026-12-04\")");
}

#[test]
fn test_bulk_import_rejects_invalid_temporal_literals() {
    let input = r#"
Good :Event d: date("2026-12-04")
BadDate :Event d: date("2026-02-30")
BadTime :Event t: time("25:00:00")
BadDt :Event dt: datetime("2026-12-04")
BadStamp :Event dt: dateTimeStamp("2026-12-04T09:00:00")
"#;

    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    assert_eq!(summary.parsing_errors, 4, "{:?}", summary.error_messages);
    assert_eq!(summary.node_key_count, 1);
}

#[test]
fn test_bulk_import_warns_and_ignores_from_error_to_eol() {
    let input = concat!(
        "N05bdc :Place name:Región de Tula administrative_scale:Region\n",
        "N4a2a4 :Place name:\"Campamento \"El Sapo\"\" social_space:\"Residential space\"\n",
        "Nac7c3 :Place name:Altamira administrative_scale:Municipality\n",
        "N_valid_prefix :Place ok:42 bad:Unquoted ignored:\"nope\" :IgnoredLabel\n",
        "N_hex_val :Place h:0xCAFE after:\"ignored\"\n",
        "N_uuid_val :Place u:550e8400-e29b-41d4-a716-446655440000 after:\"ignored\"\n",
        "N_bad_list :Place tags:[\"ok\", Unquoted] after:\"ignored\"\n",
        "N_bad_dict :Place meta:{a: Unquoted} after:\"ignored\"\n",
        "N_missing_colon :Place stray_key another:\"ignored\"\n",
        "N_bad_label :Place :123 after:\"ignored\"\n",
        "N05bdc -> N4a2a4 :LINK since:2020 note:Unquoted extra:\"ignored\"\n",
        "N05bdc -> N4a2a4 MissingColon\n",
        "N_clean :Place name:\"Clean Place\" count:7\n",
    );

    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();

    // Lines 1..=12 all have errors; line 13 is completely valid.
    assert_eq!(summary.parsing_errors, 12, "{:?}", summary.error_messages);
    assert_eq!(summary.error_messages.len(), 12);
    for expected_line in 1..=12 {
        let prefix = format!("Line {}: ", expected_line);
        assert!(
            summary.error_messages[expected_line - 1].starts_with(&prefix),
            "Expected error {} to start with '{}', got '{}'",
            expected_line - 1,
            prefix,
            summary.error_messages[expected_line - 1]
        );
    }

    // All 11 nodes were created (10 from lines 1..=10 + N_clean on line 13), and 1 valid edge (line 11)
    assert_eq!(summary.node_count, 11);
    assert_eq!(summary.edge_count, 1);
    // Only the valid properties before errors + line 13's properties were kept:
    // N_valid_prefix.ok=42 + N_clean.name + N_clean.count = 3 node properties; edge since=2020 = 1 edge property.
    assert_eq!(summary.node_key_count, 3);
    assert_eq!(summary.edge_key_count, 1);
    assert_eq!(summary.node_label_count, 11); // Only :Place on each of the 11 nodes (no :IgnoredLabel!)

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    // Line 1 & 2 kept :Place and dropped broken name / trailing properties
    let n1 = catalog.get_node("N05bdc").unwrap().unwrap();
    assert_eq!(catalog.get_node_labels(n1).unwrap(), vec!["Place"]);
    assert!(catalog.get_node_properties(n1).unwrap().is_empty());

    let n2 = catalog.get_node("N4a2a4").unwrap().unwrap();
    assert_eq!(catalog.get_node_labels(n2).unwrap(), vec!["Place"]);
    assert!(catalog.get_node_properties(n2).unwrap().is_empty());

    // Line 4 kept :Place and ok:42, ignored bad:Unquoted, ignored:"nope", and :IgnoredLabel
    let n_pref = catalog.get_node("N_valid_prefix").unwrap().unwrap();
    assert_eq!(catalog.get_node_labels(n_pref).unwrap(), vec!["Place"]);
    let pref_props = catalog.get_node_properties(n_pref).unwrap();
    assert_eq!(pref_props.len(), 1);
    assert_eq!(pref_props.get("ok"), Some(&Value::Int(42)));

    // Line 11 kept edge :LINK with since:2020, ignored note and extra
    let edge_props = catalog
        .get_edge_properties(tucodb::catalog::EdgeId::new(0, gid))
        .unwrap();
    assert_eq!(edge_props.len(), 1);
    assert_eq!(edge_props.get("since"), Some(&Value::Int(2020)));

    // Line 13 imported cleanly after all the bad lines
    let n_clean = catalog.get_node("N_clean").unwrap().unwrap();
    let clean_props = catalog.get_node_properties(n_clean).unwrap();
    assert_eq!(clean_props.get("name"), Some(&Value::from("Clean Place")));
    assert_eq!(clean_props.get("count"), Some(&Value::Int(7)));
}

#[test]
fn test_bulk_import_from_reader_matches_str_across_chunk_boundaries() {
    let input = concat!(
        "N1 :Person name:\"Alice Cooper\" bio:\"A long external string value\"\n",
        "N2 :Person name:\"Bob\" bio:\"A long external string value\"\n",
        "N_bad1 :Place name:UnquotedBad extra:\"ignored\"\n",
        "_n42 :UintNode note:\"escaped \\\"quote\\\" inside\"\n",
        "0xCAFE :HexNode tags:[\"a\", \"long_list_element_here\"]\n",
        "550e8400-e29b-41d4-a716-446655440000 :UuidNode meta:{k: \"value_over_8_bytes\"}\n",
        "N_bad2 :Place name:\"Campamento \"El Sapo\"\" social:\"ignored\"\n",
        "N1 -> N2 :KNOWS since:2020 note:\"shared external edge note\"\n",
        "N2 -> _n42 :LINKS note:\"shared external edge note\" weight:3.5\n",
        "N_bad3 :Place :123\n",
        "N_final :Person name:\"Final\"\n",
    );

    let db_str_dir = TempDir::new().unwrap();
    let db_str_path = db_str_dir.path().join("graph.db");
    let db_stream_dir = TempDir::new().unwrap();
    let db_stream_path = db_stream_dir.path().join("graph.db");

    let mut imp_str = BulkImporter::new(ImportConfig::default()).unwrap();
    let sum_str = imp_str.import_from_str(input, &db_str_path).unwrap();

    // Force many chunk boundaries with a tiny 64-byte target chunk size
    let mut cursor = std::io::Cursor::new(input.as_bytes());
    let mut imp_stream = BulkImporter::new(ImportConfig::default()).unwrap();
    let sum_stream = imp_stream
        .import_from_reader_with_chunk_size(&mut cursor, &db_stream_path, 64)
        .unwrap();

    assert_eq!(sum_stream.node_count, sum_str.node_count);
    assert_eq!(sum_stream.edge_count, sum_str.edge_count);
    assert_eq!(sum_stream.node_label_count, sum_str.node_label_count);
    assert_eq!(sum_stream.node_key_count, sum_str.node_key_count);
    assert_eq!(sum_stream.edge_key_count, sum_str.edge_key_count);
    assert_eq!(sum_stream.total_pages, sum_str.total_pages);
    assert_eq!(sum_stream.parsing_errors, 3);
    assert_eq!(sum_stream.error_messages, sum_str.error_messages);
    assert!(sum_stream.error_messages[0].starts_with("Line 3: "));
    assert!(sum_stream.error_messages[1].starts_with("Line 7: "));
    assert!(sum_stream.error_messages[2].starts_with("Line 10: "));
    assert_eq!(sum_stream.timings.bytes_read, input.len() as u64);

    // Output .db files must be byte-for-byte identical
    assert_eq!(
        std::fs::read(&db_stream_path).unwrap(),
        std::fs::read(&db_str_path).unwrap()
    );
}

#[test]
fn test_bulk_import_from_file_matches_str_and_handles_missing_file() {
    let input = concat!(
        "N1 :Person name:\"Alice Cooper\" bio:\"A long external string value\"\n",
        "N2 :Person name:\"Bob\" bio:\"A long external string value\"\n",
        "N_bad :Place name:UnquotedBad\n",
        "N1 -> N2 :KNOWS since:2020 note:\"shared external edge note\"\n",
    );

    let qm_file = NamedTempFile::new().unwrap();
    std::fs::write(qm_file.path(), input).unwrap();

    let db_str_dir = TempDir::new().unwrap();
    let db_str_path = db_str_dir.path().join("graph.db");
    let db_file_dir = TempDir::new().unwrap();
    let db_file_path = db_file_dir.path().join("graph.db");

    let mut imp_str = BulkImporter::new(ImportConfig::default()).unwrap();
    let sum_str = imp_str.import_from_str(input, &db_str_path).unwrap();

    let mut imp_file = BulkImporter::new(ImportConfig::default()).unwrap();
    let sum_file = imp_file
        .import_from_file(qm_file.path(), &db_file_path)
        .unwrap();

    assert_eq!(sum_file.node_count, sum_str.node_count);
    assert_eq!(sum_file.edge_count, sum_str.edge_count);
    assert_eq!(sum_file.node_label_count, sum_str.node_label_count);
    assert_eq!(sum_file.node_key_count, sum_str.node_key_count);
    assert_eq!(sum_file.edge_key_count, sum_str.edge_key_count);
    assert_eq!(sum_file.total_pages, sum_str.total_pages);
    assert_eq!(sum_file.parsing_errors, sum_str.parsing_errors);
    assert_eq!(sum_file.error_messages, sum_str.error_messages);
    assert_eq!(sum_file.timings.bytes_read, input.len() as u64);
    assert_eq!(
        std::fs::read(&db_file_path).unwrap(),
        std::fs::read(&db_str_path).unwrap()
    );

    // Missing input file must fail before creating the output DB file
    let tmp_dir = tempfile::tempdir().unwrap();
    let missing_in = tmp_dir.path().join("does_not_exist.qm");
    let untouched_out = tmp_dir.path().join("should_not_be_created.db");
    let mut imp_missing = BulkImporter::new(ImportConfig::default()).unwrap();
    assert!(
        imp_missing
            .import_from_file(&missing_in, &untouched_out)
            .is_err()
    );
    assert!(!untouched_out.exists());
}

// ---------------------------------------------------------------------------------------------
// Repeated properties are upserts: the last value wins (findings I1, I2, I7)
// ---------------------------------------------------------------------------------------------

mod repeated_properties_last_value_wins {
    use tempfile::TempDir;
    use tucodb::catalog::import::ImportConfig;
    use tucodb::{Database, DatabaseConfig, Value};

    const QM: &str = r#"
A :P k:1 name:"first name, external string"
B :P k:5
A k:2 other:true
A name:"second name, external string" k:3
C :P m:1 m:2 m:1 m:7
B k:5
D :P
D -> C :E w:1 w:2 tag:"x" w:3
D -> C :E w:9
"#;

    fn configs() -> Vec<(&'static str, ImportConfig, Option<TempDir>)> {
        let spill = TempDir::new().unwrap();
        let disk = ImportConfig {
            temp_dir: Some(spill.path().to_path_buf()),
            // Tiny runs: (Node, Key) groups span many runs and several merge passes.
            mem_limit_tuples: 2,
        };
        vec![
            ("in-memory", ImportConfig::default(), None),
            ("disk", disk, Some(spill)),
        ]
    }

    fn rows(db: &Database, q: &str) -> Vec<Vec<Value>> {
        let mut out: Vec<Vec<Value>> = db
            .query(q)
            .unwrap()
            .rows()
            .iter()
            .map(|r| r.values().to_vec())
            .collect();
        out.sort_by_key(|r| format!("{r:?}"));
        out
    }

    fn s(x: &str) -> Value {
        Value::string(x)
    }

    #[test]
    fn node_and_edge_properties_keep_last_value() {
        for (label, cfg, _spill) in configs() {
            let dir = TempDir::new().unwrap();
            let (db, _) = Database::import_from_str(
                QM,
                dir.path().join("props.db"),
                cfg,
                DatabaseConfig::default(),
            )
            .unwrap();

            // Reads, filters and index lookups all agree on the last value.
            let mut expected = vec![
                vec![Value::Null, Value::Int(5), Value::Null, Value::Null],
                vec![Value::Null, Value::Null, Value::Null, Value::Null],
                vec![Value::Null, Value::Null, Value::Int(7), Value::Null],
                vec![
                    s("second name, external string"),
                    Value::Int(3),
                    Value::Null,
                    Value::Bool(true),
                ],
            ];
            expected.sort_by_key(|r| format!("{r:?}"));
            assert_eq!(
                rows(&db, "MATCH (?a :P) RETURN ?a.name, ?a.k, ?a.m, ?a.other"),
                expected,
                "{label}"
            );
            for stale in [
                "MATCH (?a {k: 1}) RETURN ?a",
                "MATCH (?a {k: 2}) RETURN ?a",
                "MATCH (?a :P) WHERE ?a.k == 2 RETURN ?a",
                "MATCH (?a {m: 1}) RETURN ?a",
                "MATCH (?a {name: \"first name, external string\"}) RETURN ?a",
                "MATCH (?x)-[?e {w: 1}]->(?y) RETURN ?e",
            ] {
                assert!(rows(&db, stale).is_empty(), "{label}: {stale}");
            }
            assert_eq!(
                rows(&db, "MATCH (?a {k: 3}) RETURN ?a.k").len(),
                1,
                "{label}"
            );
            assert_eq!(
                rows(&db, "MATCH (?x)-[?e :E]->(?y) RETURN ?e.w, ?e.tag"),
                vec![
                    vec![Value::Int(3), s("x")],
                    vec![Value::Int(9), Value::Null]
                ],
                "{label}"
            );

            // Header counters count distinct (entity, key) pairs: A{k,name,other} B{k} C{m}.
            let stats = db.stats().unwrap();
            assert_eq!(stats.node_key_count, 5, "{label}");
            assert_eq!(stats.edge_key_count, 3, "{label}");
            assert_eq!(stats.node_label_count, 4, "{label}");
        }
    }

    #[test]
    fn repeated_tensor_property_frees_overwritten_slot() {
        let qm = r#"
A :P v:tensor([1.0, 0.0])
B :P v:tensor([0.0, 1.0])
A v:tensor([0.6, 0.8])
"#;
        for (label, cfg, _spill) in configs() {
            let dir = TempDir::new().unwrap();
            let (db, _) = Database::import_from_str(
                qm,
                dir.path().join("tensor_props.db"),
                cfg,
                DatabaseConfig::default(),
            )
            .unwrap();
            let top = |db: &Database| {
                rows(
                    db,
                    r#"MATCH (?n :P)
LET ?d = COSINE_DISTANCE(?n.v, tensor([1.0, 0.0]))
ORDER BY ?d
RETURN ?n, ?d
LIMIT 10"#,
                )
            };
            assert_eq!(top(&db).len(), 2, "{label}: entity A must appear once");
            let a = db
                .query(r#"MATCH (?n :P) WHERE ?n == A RETURN ?n.v"#)
                .unwrap();
            assert_eq!(
                a.rows()[0].get(0),
                Some(&Value::Tensor(tucodb::Tensor::F32(
                    vec![0.6f32, 0.8].into()
                ))),
                "{label}"
            );

            // The overwritten slot (0) is first on the free list and gets reused.
            use tucodb::storage::tensor_store::SlotState;
            let kid = db.catalog().get_key_id("v");
            let ty = db.catalog().tensor_types(kid)[0].ty;
            let store = db
                .catalog()
                .get_tensor_store(kid, ty, false)
                .unwrap()
                .unwrap();
            assert_eq!(store.slot_state(0).unwrap(), SlotState::Free, "{label}");
            db.execute(r#"INSERT (C :P {v: tensor([1.0, 1.0])})"#)
                .unwrap();
            assert!(
                matches!(store.slot_state(0).unwrap(), SlotState::Alive(_)),
                "{label}: freed slot should be reused"
            );
            assert_eq!(top(&db).len(), 3, "{label}");
        }
    }
}

#[cfg(feature = "compressed-import")]
#[test]
fn test_bulk_import_bz2_and_gz_files_and_readers_match_plain() {
    use bzip2::write::BzEncoder;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use tucodb::{Database, DatabaseConfig};

    let qm = concat!(
        "A :Person name:\"Alice\" age:30\n",
        "B :Person name:\"Bob\" age:25\n",
        "A -> B :KNOWS since:2022\n",
    );

    let mut bz = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    bz.write_all(qm.as_bytes()).unwrap();
    let bz_bytes = bz.finish().unwrap();

    let mut gz = GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(qm.as_bytes()).unwrap();
    let gz_bytes = gz.finish().unwrap();

    let tmp = TempDir::new().unwrap();
    let bz_path = tmp.path().join("sample.qm.bz2");
    let gz_path = tmp.path().join("sample.qm.gz");
    std::fs::write(&bz_path, &bz_bytes).unwrap();
    std::fs::write(&gz_path, &gz_bytes).unwrap();

    // Import from .qm.bz2 file
    let (db_bz, sum_bz) = Database::import_from_file(
        &bz_path,
        tmp.path().join("db_bz"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_bz.node_count, 2);
    assert_eq!(sum_bz.edge_count, 1);
    let res = db_bz
        .query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::from("Alice")));
    assert_eq!(res.rows()[0].get(1), Some(&Value::from("Bob")));

    // Import from .qm.gz file
    let (db_gz, sum_gz) = Database::import_from_file(
        &gz_path,
        tmp.path().join("db_gz"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_gz.node_count, 2);
    assert_eq!(sum_gz.edge_count, 1);
    assert_eq!(
        db_gz
            .query("MATCH (?a :Person) RETURN ?a.name ORDER BY ?a.name")
            .unwrap()
            .len(),
        2
    );

    // Import from reader (e.g., HTTP stream / stdin) with bz2 and gz
    let mut bz_cursor = std::io::Cursor::new(bz_bytes);
    let (_, sum_bz_r) = Database::import_from_reader(
        &mut bz_cursor,
        tmp.path().join("db_bz_reader"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_bz_r.node_count, 2);
    assert_eq!(sum_bz_r.edge_count, 1);

    let mut gz_cursor = std::io::Cursor::new(gz_bytes);
    let (_, sum_gz_r) = Database::import_from_reader(
        &mut gz_cursor,
        tmp.path().join("db_gz_reader"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_gz_r.node_count, 2);
    assert_eq!(sum_gz_r.edge_count, 1);

    // Import from .qm.zst file and reader
    let zst_bytes = ruzstd::encoding::compress_to_vec(
        qm.as_bytes(),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    let zst_path = tmp.path().join("sample.qm.zst");
    std::fs::write(&zst_path, &zst_bytes).unwrap();
    let (db_zst, sum_zst) = Database::import_from_file(
        &zst_path,
        tmp.path().join("db_zst"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_zst.node_count, 2);
    assert_eq!(sum_zst.edge_count, 1);
    assert_eq!(
        db_zst
            .query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name")
            .unwrap()
            .rows()[0]
            .get(0),
        Some(&Value::from("Alice"))
    );

    let mut zst_cursor = std::io::Cursor::new(zst_bytes);
    let (_, sum_zst_r) = Database::import_from_reader(
        &mut zst_cursor,
        tmp.path().join("db_zst_reader"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_zst_r.node_count, 2);
    assert_eq!(sum_zst_r.edge_count, 1);

    // Import from .qm.xz file and reader
    let mut xz_enc =
        lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(0)).unwrap();
    xz_enc.write_all(qm.as_bytes()).unwrap();
    let xz_bytes = xz_enc.finish().unwrap();
    let xz_path = tmp.path().join("sample.qm.xz");
    std::fs::write(&xz_path, &xz_bytes).unwrap();
    let (db_xz, sum_xz) = Database::import_from_file(
        &xz_path,
        tmp.path().join("db_xz"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_xz.node_count, 2);
    assert_eq!(sum_xz.edge_count, 1);
    assert_eq!(
        db_xz
            .query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?b.name")
            .unwrap()
            .rows()[0]
            .get(0),
        Some(&Value::from("Bob"))
    );

    let mut xz_cursor = std::io::Cursor::new(xz_bytes);
    let (_, sum_xz_r) = Database::import_from_reader(
        &mut xz_cursor,
        tmp.path().join("db_xz_reader"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    assert_eq!(sum_xz_r.node_count, 2);
    assert_eq!(sum_xz_r.edge_count, 1);
}
