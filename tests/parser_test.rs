use std::sync::Arc;
use tempfile::NamedTempFile;

use rust_db::catalog::import::{BulkImporter, ImportConfig};
use rust_db::catalog::{GraphCatalog, Value};
use rust_db::query::optimizer::Optimizer;
use rust_db::query::var::VarManager;
use rust_db::query::{parse_query, parse_query_with_catalog};
use rust_db::storage::buffer_manager::BufferManager;

fn setup_db() -> (Arc<GraphCatalog>, NamedTempFile) {
    let input = std::fs::read_to_string("db.graph").expect("db.graph must exist");
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(&input, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    (Arc::new(catalog), db_temp)
}

#[test]
fn test_query_simple_scan() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?p :Person) RETURN ?p";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let p_var = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "p")
        .cloned()
        .expect("variable 'p' must exist");

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut found_names = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        if let Value::Node(nid) = ctx.binding.get(&p_var) {
            let name_val = catalog.get_node_name(*nid).unwrap().unwrap();
            found_names.push(name_val);
        }
    }

    assert_eq!(found_names.len(), 3);
    assert!(found_names.contains(&Value::String("N1".into())));
    assert!(found_names.contains(&Value::String("N2".into())));
    assert!(found_names.contains(&Value::String("N3".into())));
}

#[test]
fn test_query_edge_join() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?husband :Person)-[?edge :Married]->(?wife :Person) RETURN ?husband, ?wife";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let husband = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "husband")
        .cloned()
        .unwrap();
    let wife = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "wife")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let (Value::Node(h_id), Value::Node(w_id)) =
            (ctx.binding.get(&husband), ctx.binding.get(&wife))
        {
            let h_name = catalog.get_node_name(*h_id).unwrap().unwrap();
            let w_name = catalog.get_node_name(*w_id).unwrap().unwrap();
            assert_eq!(h_name, Value::String("N2".into()));
            assert_eq!(w_name, Value::String("N3".into()));
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_where_filter() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?n :Person) WHERE ?n.age >= 50 RETURN ?n, ?n.age";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let n = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "n")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut matching_names = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        if let Value::Node(nid) = ctx.binding.get(&n) {
            let name_val = catalog.get_node_name(*nid).unwrap().unwrap();
            matching_names.push(name_val);
        }
    }

    assert_eq!(matching_names.len(), 2);
    assert!(matching_names.contains(&Value::String("N2".into())));
    assert!(matching_names.contains(&Value::String("N3".into())));
    assert!(!matching_names.contains(&Value::String("N1".into())));
}

#[test]
fn test_query_order_by_and_slice() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?n :Person) ORDER BY ?n.age DESC RETURN ?n, ?n.age AS ?age LIMIT 2";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let age_var = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "age")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut returned_ages = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        returned_ages.push(ctx.binding.get(&age_var).clone());
    }

    assert_eq!(returned_ages.len(), 2);
    assert_eq!(returned_ages[0], Value::Int(60));
    assert_eq!(returned_ages[1], Value::Int(50));
}

#[test]
fn test_query_triangle_join() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?h :Person)-[:Married]->(?w :Person), (?h)-[:Father]->(?c :Person), (?w)-[:Mother]->(?c) RETURN ?h, ?w, ?c";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let h = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "h")
        .cloned()
        .unwrap();
    let w = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "w")
        .cloned()
        .unwrap();
    let c = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "c")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let (Value::Node(h_id), Value::Node(w_id), Value::Node(c_id)) = (
            ctx.binding.get(&h),
            ctx.binding.get(&w),
            ctx.binding.get(&c),
        ) {
            let h_name = catalog.get_node_name(*h_id).unwrap().unwrap();
            let w_name = catalog.get_node_name(*w_id).unwrap().unwrap();
            let c_name = catalog.get_node_name(*c_id).unwrap().unwrap();
            assert_eq!(h_name, Value::String("N2".into()));
            assert_eq!(w_name, Value::String("N3".into()));
            assert_eq!(c_name, Value::String("N1".into()));
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_incoming_edge() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?c :Person)<-[:Father]-(?h :Person) RETURN ?c, ?h";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let c = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "c")
        .cloned()
        .unwrap();
    let h = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "h")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let (Value::Node(c_id), Value::Node(h_id)) = (ctx.binding.get(&c), ctx.binding.get(&h)) {
            let c_name = catalog.get_node_name(*c_id).unwrap().unwrap();
            let h_name = catalog.get_node_name(*h_id).unwrap().unwrap();
            assert_eq!(c_name, Value::String("N1".into()));
            assert_eq!(h_name, Value::String("N2".into()));
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_properties_in_node_pattern() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?n :Person {name: \"John Senior\"}) RETURN ?n";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let n = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "n")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let Value::Node(nid) = ctx.binding.get(&n) {
            let name_val = catalog.get_node_name(*nid).unwrap().unwrap();
            assert_eq!(name_val, Value::String("N2".into()));
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_fixed_node_identifier() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    // N2 without '?' is a fixed node name resolved from catalog
    let query = "MATCH (N2)-[?e :Married]->(?w :Person) RETURN ?w, ?e";
    let op = parse_query_with_catalog(query, &mut var_mgr, catalog.clone())
        .expect("query parsing failed");

    let w = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "w")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let Value::Node(w_id) = ctx.binding.get(&w) {
            let w_name = catalog.get_node_name(*w_id).unwrap().unwrap();
            assert_eq!(w_name, Value::String("N3".into()));
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_fixed_edge_identifier() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    // _e0 without '?' is a fixed edge ID
    let query = "MATCH (?h)-[_e0 :Married]->(?w) RETURN ?h, ?w";
    let op = parse_query_with_catalog(query, &mut var_mgr, catalog.clone())
        .expect("query parsing failed");

    let h = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "h")
        .cloned()
        .unwrap();
    let w = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "w")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let (Value::Node(h_id), Value::Node(w_id)) = (ctx.binding.get(&h), ctx.binding.get(&w)) {
            assert_eq!(
                catalog.get_node_name(*h_id).unwrap().unwrap(),
                Value::String("N2".into())
            );
            assert_eq!(
                catalog.get_node_name(*w_id).unwrap().unwrap(),
                Value::String("N3".into())
            );
        }
    }

    assert_eq!(count, 1);
}

#[test]
fn test_query_rejects_unprefixed_variable() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    // 'p' is not a node in db.graph and has no '?' prefix
    let query = "MATCH (p :Person) RETURN p";
    let res = parse_query_with_catalog(query, &mut var_mgr, catalog);
    assert!(res.is_err());
    assert!(res.unwrap_err().contains("Variables must begin with '?'"));
}

#[test]
fn test_query_arithmetic_in_where() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let query = "MATCH (?n :Person) WHERE ?n.age > 20 + 20 AND ?n.age <= 60 RETURN ?n";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    let n = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "n")
        .cloned()
        .unwrap();

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).expect("optimizer failed");

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut count = 0;
    while physical_plan.next(&mut ctx).unwrap() {
        count += 1;
        if let Value::Node(nid) = ctx.binding.get(&n) {
            let name_val = catalog.get_node_name(*nid).unwrap().unwrap();
            // N2 has age 60, N3 has age 50 -> both > 40 and <= 60
            assert!(
                name_val == Value::String("N2".into()) || name_val == Value::String("N3".into())
            );
        }
    }

    assert_eq!(count, 2);
}

#[test]
fn test_return_star_excludes_anonymous_vars() {
    let mut var_mgr = VarManager::new();
    let query = "MATCH (?x)->(?y)->(?z) RETURN *";
    let op = parse_query(query, &mut var_mgr).expect("query parsing failed");

    match op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "y", "z"]);
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    }

    // Anonymous intermediate node and unlabeled edges should also be excluded
    let mut var_mgr2 = VarManager::new();
    let query2 = "MATCH (?x)->()->(?z) RETURN *";
    let op2 = parse_query(query2, &mut var_mgr2).expect("query parsing failed");

    match op2 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "z"]);
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    }

    // Implicit projection with LIMIT (no RETURN clause) should also exclude anonymous vars
    let mut var_mgr3 = VarManager::new();
    let query3 = "MATCH (?x)->(?y) LIMIT 5";
    let op3 = parse_query(query3, &mut var_mgr3).expect("query parsing failed");

    match op3 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "y"]);
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    }
}

#[test]
fn test_return_star_includes_referenced_properties() {
    let assert_proj = |query: &str, expected: &[&str]| {
        let mut var_mgr = VarManager::new();
        let op = parse_query(query, &mut var_mgr).expect("query parsing failed");
        match op {
            rust_db::query::logical::op::Op::Return { projection, .. } => {
                let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
                assert_eq!(names, expected, "Failed for query: {}", query);
            }
            other => panic!("Expected Op::Return for '{}', got {:?}", query, other),
        }
    };

    assert_proj(
        "MATCH (?x) WHERE ?x.name == 'Joe' RETURN *",
        &["x", "x.name"],
    );
    assert_proj(
        "MATCH (?x)->(?y) WHERE ?x.name == 'Joe' AND ?y.age > 20 AND ?x.name != 'Bob' RETURN *",
        &["x", "y", "x.name", "y.age"],
    );
    assert_proj(
        "MATCH (?x) ORDER BY ?x.age DESC RETURN *",
        &["x", "x.age"],
    );
    assert_proj(
        "MATCH (?x) RETURN * ORDER BY ?x.age DESC",
        &["x", "x.age"],
    );
    assert_proj(
        "MATCH (?x) WHERE ?x.name == 'Joe' ORDER BY ?x.age DESC RETURN *",
        &["x", "x.name", "x.age"],
    );
    assert_proj(
        "MATCH (?x) WHERE ?x.name == 'Joe' LIMIT 5",
        &["x", "x.name"],
    );
    assert_proj(
        "MATCH (?x)-[?e]->(?y) WHERE ?e.weight > 1 RETURN *",
        &["x", "e", "y", "e.weight"],
    );
}

#[test]
fn test_return_star_executes_with_properties_and_chains() {
    let graph = r#"
N1 :Person name:"Joe" age:30
N2 :Person name:"Bob" age:25
N3 :Person name:"Ana" age:40
N1->N2 :Knows
N2->N3 :Knows
"#;
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. Property referenced in WHERE is returned alongside ?x
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x) WHERE ?x.name == 'Joe' RETURN *",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars = match &op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "x.name"]);
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).expect("optimizer failed");
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut rows = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        let node = match ctx.binding.get(&proj_vars[0]) {
            Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
            other => panic!("Expected Node, got {:?}", other),
        };
        let name = ctx.binding.get(&proj_vars[1]).clone();
        rows.push((node, name));
    }
    assert_eq!(rows, vec![(Value::from("N1"), Value::from("Joe"))]);

    // 2. Chain with anonymous edges returns only named variables
    let mut var_mgr2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x)->(?y)->(?z) RETURN *",
        &mut var_mgr2,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars2 = match &op2 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "y", "z"]);
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer2 = Optimizer::new(catalog.clone(), var_mgr2);
    let mut plan2 = optimizer2.optimize(&op2).expect("optimizer failed");
    let mut ctx2 = optimizer2.create_context();
    plan2.begin(&mut ctx2).unwrap();

    let mut chain_rows = Vec::new();
    while plan2.next(&mut ctx2).unwrap() {
        let row: Vec<Value> = proj_vars2
            .iter()
            .map(|v| match ctx2.binding.get(v) {
                Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
                other => panic!("Expected Node, got {:?}", other),
            })
            .collect();
        chain_rows.push(row);
    }
    assert_eq!(
        chain_rows,
        vec![vec![
            Value::from("N1"),
            Value::from("N2"),
            Value::from("N3")
        ]]
    );
}

#[test]
fn test_return_labels_single_multi_and_empty() {
    let graph = r#"
N1 :Person :Employee name:"Alice"
N2 :City name:"Paris"
N3 name:"Unlabeled"
N1->N2 :LivesIn
N1->N3 :Knows
N2->N1 :HasResident
"#;
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. MATCH (?x) RETURN ?x, LABELS(?x)
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x) RETURN ?x, LABELS(?x)",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars = match &op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            assert_eq!(projection.len(), 2);
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).expect("optimizer failed");
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut rows = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        let name = match ctx.binding.get(&proj_vars[0]) {
            Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
            other => panic!("Expected Node, got {:?}", other),
        };
        let lbls = ctx.binding.get(&proj_vars[1]).clone();
        rows.push((name, lbls));
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    assert_eq!(
        rows,
        vec![
            (
                Value::from("N1"),
                Value::List(vec![Value::from("Employee"), Value::from("Person")]),
            ),
            (Value::from("N2"), Value::List(vec![Value::from("City")])),
            (Value::from("N3"), Value::List(vec![])),
        ]
    );

    // 2. MATCH (?x) RETURN LABELS(?x)
    let mut var_mgr2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x) RETURN LABELS(?x)",
        &mut var_mgr2,
        catalog.clone(),
    )
    .expect("query parsing failed");
    let lbl_var = match &op2 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            assert_eq!(projection.len(), 1);
            projection[0].1.clone()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };
    let mut optimizer2 = Optimizer::new(catalog.clone(), var_mgr2);
    let mut plan2 = optimizer2.optimize(&op2).expect("optimizer failed");
    let mut ctx2 = optimizer2.create_context();
    plan2.begin(&mut ctx2).unwrap();
    let mut all_lbls = Vec::new();
    while plan2.next(&mut ctx2).unwrap() {
        all_lbls.push(ctx2.binding.get(&lbl_var).clone());
    }
    assert_eq!(all_lbls.len(), 3);
    assert!(all_lbls.contains(&Value::List(vec![
        Value::from("Employee"),
        Value::from("Person"),
    ])));
    assert!(all_lbls.contains(&Value::List(vec![Value::from("City")])));
    assert!(all_lbls.contains(&Value::List(vec![])));
}

#[test]
fn test_return_star_with_where_labels_neq() {
    let graph = r#"
N1 :Person name:"Alice"
N2 :Person name:"Bob"
C1 :City name:"Paris"
N3 name:"Unlabeled"
N1->N2 :Knows
N1->C1 :LivesIn
N1->N3 :Mentions
"#;
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x)->(?y) WHERE LABELS(?x) != LABELS(?y) RETURN *",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars = match &op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{}", v)).collect();
            assert_eq!(
                headers,
                vec!["?x", "?y", "?.LABELS(?x)", "?.LABELS(?y)"]
            );
            assert!(projection.iter().all(|(_, v)| !v.is_anonymous()));
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).expect("optimizer failed");
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut rows = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        let x = match ctx.binding.get(&proj_vars[0]) {
            Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
            other => panic!("Expected Node, got {:?}", other),
        };
        let y = match ctx.binding.get(&proj_vars[1]) {
            Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
            other => panic!("Expected Node, got {:?}", other),
        };
        let lx = ctx.binding.get(&proj_vars[2]).clone();
        let ly = ctx.binding.get(&proj_vars[3]).clone();
        rows.push((x, y, lx, ly));
    }
    rows.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());

    assert_eq!(
        rows,
        vec![
            (
                Value::from("N1"),
                Value::from("C1"),
                Value::List(vec![Value::from("Person")]),
                Value::List(vec![Value::from("City")]),
            ),
            (
                Value::from("N1"),
                Value::from("N3"),
                Value::List(vec![Value::from("Person")]),
                Value::List(vec![]),
            ),
        ]
    );
}

#[test]
fn test_return_star_includes_labels_and_deduplicates() {
    let assert_headers = |query: &str, expected: &[&str]| {
        let mut var_mgr = VarManager::new();
        let op = parse_query(query, &mut var_mgr).expect("query parsing failed");
        match op {
            rust_db::query::logical::op::Op::Return { projection, .. } => {
                let headers: Vec<String> =
                    projection.iter().map(|(_, v)| format!("{}", v)).collect();
                assert_eq!(headers, expected, "Failed for query: {}", query);
            }
            other => panic!("Expected Op::Return for '{}', got {:?}", query, other),
        }
    };

    assert_headers(
        "MATCH (?x)->(?y) WHERE LABELS(?x) != LABELS(?y) RETURN *",
        &["?x", "?y", "?.LABELS(?x)", "?.LABELS(?y)"],
    );
    assert_headers(
        "MATCH (?x)->(?y) WHERE LABELS(?x) != LABELS(?y) AND LABELS(?x) IS NOT NULL RETURN *",
        &["?x", "?y", "?.LABELS(?x)", "?.LABELS(?y)"],
    );
    assert_headers(
        "MATCH (?x)->(?y) WHERE ?x.name == 'Alice' AND LABELS(?x) != LABELS(?y) RETURN *",
        &["?x", "?y", "?x.name", "?.LABELS(?x)", "?.LABELS(?y)"],
    );
    assert_headers(
        "MATCH (?x) ORDER BY LABELS(?x) DESC RETURN *",
        &["?x", "?.LABELS(?x)"],
    );
    assert_headers(
        "MATCH (?x) RETURN * ORDER BY LABELS(?x) ASC",
        &["?x", "?.LABELS(?x)"],
    );
}

#[test]
fn test_return_edge_labels() {
    let graph = r#"
N1 :Person name:"Alice"
N2 :Person name:"Bob"
C1 :City name:"Paris"
N1->N2 :Knows
N1->C1 :LivesIn
"#;
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. MATCH (?x)-[?e]->(?y) RETURN LABELS(?e) AS ?l
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x)-[?e]->(?y) RETURN LABELS(?e) AS ?l",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let l_var = match &op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            assert_eq!(projection.len(), 1);
            assert_eq!(format!("{}", projection[0].1), "?l");
            projection[0].1.clone()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).expect("optimizer failed");
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut edge_labels = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        edge_labels.push(ctx.binding.get(&l_var).clone());
    }
    edge_labels.sort_by(|a, b| a.partial_cmp(b).unwrap());

    assert_eq!(
        edge_labels,
        vec![
            Value::List(vec![Value::from("Knows")]),
            Value::List(vec![Value::from("LivesIn")]),
        ]
    );

    // 2. RETURN * with edge LABELS(?e) in WHERE
    let mut var_mgr2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x)-[?e]->(?y) WHERE LABELS(?e) != LABELS(?x) RETURN *",
        &mut var_mgr2,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars2 = match &op2 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{}", v)).collect();
            assert_eq!(
                headers,
                vec!["?x", "?e", "?y", "?.LABELS(?e)", "?.LABELS(?x)"]
            );
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer2 = Optimizer::new(catalog.clone(), var_mgr2);
    let mut plan2 = optimizer2.optimize(&op2).expect("optimizer failed");
    let mut ctx2 = optimizer2.create_context();
    plan2.begin(&mut ctx2).unwrap();

    let mut rows2 = Vec::new();
    while plan2.next(&mut ctx2).unwrap() {
        rows2.push((
            ctx2.binding.get(&proj_vars2[3]).clone(),
            ctx2.binding.get(&proj_vars2[4]).clone(),
        ));
    }
    rows2.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    assert_eq!(
        rows2,
        vec![
            (
                Value::List(vec![Value::from("Knows")]),
                Value::List(vec![Value::from("Person")]),
            ),
            (
                Value::List(vec![Value::from("LivesIn")]),
                Value::List(vec![Value::from("Person")]),
            ),
        ]
    );

    // 3. Fixed edge literal _e0 and non-entity (string) return list vs null
    let mut var_mgr3 = VarManager::new();
    let op3 = parse_query_with_catalog(
        "RETURN LABELS(_e0) AS ?fixed_e, LABELS(\"hello\") AS ?non_entity",
        &mut var_mgr3,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars3 = match &op3 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer3 = Optimizer::new(catalog.clone(), var_mgr3);
    let mut plan3 = optimizer3.optimize(&op3).expect("optimizer failed");
    let mut ctx3 = optimizer3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    assert!(plan3.next(&mut ctx3).unwrap());
    assert_eq!(
        ctx3.binding.get(&proj_vars3[0]),
        &Value::List(vec![Value::from("Knows")])
    );
    assert_eq!(ctx3.binding.get(&proj_vars3[1]), &Value::Null);
    assert!(!plan3.next(&mut ctx3).unwrap());
}

#[test]
fn test_return_properties_nodes_edges_and_star() {
    use std::collections::BTreeMap;

    let graph = r#"
N1 :Person name:"Alice" age:30
N2 :Person name:"Bob" age:25
N3 :Thing
N1->N2 :Knows since:2020 active:true
N1->N3 :Owns
"#;
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. Node properties (multiple and empty)
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x) RETURN ?x, PROPERTIES(?x)",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars = match &op {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).expect("optimizer failed");
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut rows = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        let name = match ctx.binding.get(&proj_vars[0]) {
            Value::Node(nid) => catalog.get_node_name(*nid).unwrap().unwrap(),
            other => panic!("Expected Node, got {:?}", other),
        };
        rows.push((name, ctx.binding.get(&proj_vars[1]).clone()));
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    let n1_dict = BTreeMap::from([
        ("age".to_string(), Value::Int(30)),
        ("name".to_string(), Value::from("Alice")),
    ]);
    let n2_dict = BTreeMap::from([
        ("age".to_string(), Value::Int(25)),
        ("name".to_string(), Value::from("Bob")),
    ]);
    assert_eq!(
        rows,
        vec![
            (Value::from("N1"), Value::Dict(n1_dict.clone())),
            (Value::from("N2"), Value::Dict(n2_dict.clone())),
            (Value::from("N3"), Value::Dict(BTreeMap::new())),
        ]
    );
    assert_eq!(
        format!("{}", rows[0].1),
        "{\"age\": 30, \"name\": \"Alice\"}"
    );
    assert_eq!(format!("{}", rows[2].1), "{}");

    // 2. Edge properties + truthiness filter + RETURN *
    let mut var_mgr2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x)-[?e]->(?y) WHERE PROPERTIES(?x) != PROPERTIES(?y) AND PROPERTIES(?e) RETURN *",
        &mut var_mgr2,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars2 = match &op2 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{}", v)).collect();
            assert_eq!(
                headers,
                vec![
                    "?x",
                    "?e",
                    "?y",
                    "?.PROPERTIES(?x)",
                    "?.PROPERTIES(?y)",
                    "?.PROPERTIES(?e)",
                ]
            );
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer2 = Optimizer::new(catalog.clone(), var_mgr2);
    let mut plan2 = optimizer2.optimize(&op2).expect("optimizer failed");
    let mut ctx2 = optimizer2.create_context();
    plan2.begin(&mut ctx2).unwrap();

    let mut matched = Vec::new();
    while plan2.next(&mut ctx2).unwrap() {
        matched.push((
            ctx2.binding.get(&proj_vars2[3]).clone(),
            ctx2.binding.get(&proj_vars2[4]).clone(),
            ctx2.binding.get(&proj_vars2[5]).clone(),
        ));
    }

    let e0_dict = BTreeMap::from([
        ("active".to_string(), Value::Bool(true)),
        ("since".to_string(), Value::Int(2020)),
    ]);
    assert_eq!(
        matched,
        vec![(
            Value::Dict(n1_dict),
            Value::Dict(n2_dict),
            Value::Dict(e0_dict.clone()),
        )]
    );

    // 3. Fixed node/edge literals and non-entity returning null
    let mut var_mgr3 = VarManager::new();
    let op3 = parse_query_with_catalog(
        "RETURN PROPERTIES(_e0) AS ?ep, PROPERTIES(42) AS ?num_p",
        &mut var_mgr3,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let proj_vars3 = match &op3 {
        rust_db::query::logical::op::Op::Return { projection, .. } => {
            projection.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>()
        }
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer3 = Optimizer::new(catalog.clone(), var_mgr3);
    let mut plan3 = optimizer3.optimize(&op3).expect("optimizer failed");
    let mut ctx3 = optimizer3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    assert!(plan3.next(&mut ctx3).unwrap());
    assert_eq!(ctx3.binding.get(&proj_vars3[0]), &Value::Dict(e0_dict));
    assert_eq!(ctx3.binding.get(&proj_vars3[1]), &Value::Null);
    assert!(!plan3.next(&mut ctx3).unwrap());
}
