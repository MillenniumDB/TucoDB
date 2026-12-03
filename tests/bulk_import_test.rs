use tempfile::NamedTempFile;

use rust_db::catalog::import::{BulkImporter, ImportConfig};
use rust_db::catalog::{GraphCatalog, Value};
use rust_db::storage::bplus_tree::Record;
use rust_db::storage::buffer_manager::BufferManager;

#[test]
fn test_end_to_end_bulk_import_and_catalog_open() {
    let input = r#"
# Nodes
Alice :Person :Employee name:"Alice Cooper" age:30 active:true
Bob :Person name:"Robert" age:25
Charlie :Person name:"Charlie Brown" age:40
0x01A3 :Device ip:"192.168.1.1"
_a1 :AnonymousNode weight:75
LongNode :Resource desc:"This is an external string that exceeds 8 bytes significantly"

# Edges
Alice -> Bob :KNOWS since:2020 weight:1.5
Bob -> Charlie :KNOWS since:2021
Charlie <- Alice :MANAGES since:2019 active:true
0x01A3 -> Alice :ASSIGNED_TO
"#;

    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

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
    let db_temp = NamedTempFile::new().unwrap();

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

    let summary = importer.import_from_str(&input, db_temp.path()).unwrap();
    assert_eq!(summary.node_count, 50);
    assert_eq!(summary.edge_count, 49);

    let bm = BufferManager::with_page_count(50).unwrap();
    let gid = bm.register_graph(db_temp.path()).unwrap();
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
    let db_disk = NamedTempFile::new().unwrap();
    let db_mem = NamedTempFile::new().unwrap();

    // Very small mem_limit_tuples (3) forces multi-pass external merge sort on all streams.
    let mut disk_importer = BulkImporter::new(ImportConfig {
        temp_dir: Some(temp_dir.path().to_path_buf()),
        mem_limit_tuples: 3,
    })
    .unwrap();
    let mut mem_importer = BulkImporter::new(ImportConfig::default()).unwrap();

    let disk_summary = disk_importer.import_from_str(&input, db_disk.path()).unwrap();
    let mem_summary = mem_importer.import_from_str(&input, db_mem.path()).unwrap();

    assert_eq!(disk_summary.node_count, mem_summary.node_count);
    assert_eq!(disk_summary.edge_count, mem_summary.edge_count);
    assert_eq!(disk_summary.node_label_count, mem_summary.node_label_count);
    assert_eq!(disk_summary.node_key_count, mem_summary.node_key_count);
    assert_eq!(disk_summary.edge_key_count, mem_summary.edge_key_count);
    assert_eq!(disk_summary.total_pages, mem_summary.total_pages);

    // The entire produced .db files should be byte-for-byte identical.
    let disk_bytes = std::fs::read(db_disk.path()).unwrap();
    let mem_bytes = std::fs::read(db_mem.path()).unwrap();
    assert_eq!(disk_bytes, mem_bytes);
}

#[test]
fn test_import_db_graph_file() {
    let input = std::fs::read_to_string("db.graph").expect("db.graph must exist");
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(&input, &db_path).unwrap();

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
