use std::sync::Arc;
use tempfile::TempDir;

use tucodb::catalog::import::{BulkImporter, ImportConfig};
use tucodb::catalog::{GraphCatalog, Value};
use tucodb::query::optimizer::Optimizer;
use tucodb::query::var::VarManager;
use tucodb::query::{parse_query, parse_query_with_catalog};
use tucodb::storage::buffer_manager::BufferManager;

const SAMPLE_GRAPH: &str = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Married date:"2020-01-01" valid:true
N2->N1 :Father
N3->N1 :Mother
"#;

fn setup_db() -> (Arc<GraphCatalog>, TempDir) {
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(SAMPLE_GRAPH, &db_path).unwrap();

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

    // 'p' is not a node in the graph and has no '?' prefix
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
            tucodb::query::logical::op::Op::Return { projection, .. } => {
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
    assert_proj("MATCH (?x) ORDER BY ?x.age DESC RETURN *", &["x", "x.age"]);
    assert_proj("MATCH (?x) RETURN * ORDER BY ?x.age DESC", &["x", "x.age"]);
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
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "x.name"]);
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
            let names: Vec<&str> = projection.iter().map(|(_, v)| v.name.as_str()).collect();
            assert_eq!(names, vec!["x", "y", "z"]);
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
            assert_eq!(projection.len(), 2);
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
                Value::list(vec![Value::from("Employee"), Value::from("Person")]),
            ),
            (Value::from("N2"), Value::list(vec![Value::from("City")])),
            (Value::from("N3"), Value::list(vec![])),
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
    assert!(all_lbls.contains(&Value::list(vec![
        Value::from("Employee"),
        Value::from("Person"),
    ])));
    assert!(all_lbls.contains(&Value::list(vec![Value::from("City")])));
    assert!(all_lbls.contains(&Value::list(vec![])));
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
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
            let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{}", v)).collect();
            assert_eq!(headers, vec!["?x", "?y", "?.LABELS(?x)", "?.LABELS(?y)"]);
            assert!(projection.iter().all(|(_, v)| !v.is_anonymous()));
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
                Value::list(vec![Value::from("Person")]),
                Value::list(vec![Value::from("City")]),
            ),
            (
                Value::from("N1"),
                Value::from("N3"),
                Value::list(vec![Value::from("Person")]),
                Value::list(vec![]),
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
            tucodb::query::logical::op::Op::Return { projection, .. } => {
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
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
            Value::list(vec![Value::from("Knows")]),
            Value::list(vec![Value::from("LivesIn")]),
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
            let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{}", v)).collect();
            assert_eq!(
                headers,
                vec!["?x", "?e", "?y", "?.LABELS(?e)", "?.LABELS(?x)"]
            );
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
                Value::list(vec![Value::from("Knows")]),
                Value::list(vec![Value::from("Person")]),
            ),
            (
                Value::list(vec![Value::from("LivesIn")]),
                Value::list(vec![Value::from("Person")]),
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
        tucodb::query::logical::op::Op::Return { projection, .. } => projection
            .iter()
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>(),
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer3 = Optimizer::new(catalog.clone(), var_mgr3);
    let mut plan3 = optimizer3.optimize(&op3).expect("optimizer failed");
    let mut ctx3 = optimizer3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    assert!(plan3.next(&mut ctx3).unwrap());
    assert_eq!(
        ctx3.binding.get(&proj_vars3[0]),
        &Value::list(vec![Value::from("Knows")])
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
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");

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
        tucodb::query::logical::op::Op::Return { projection, .. } => projection
            .iter()
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>(),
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
            (Value::from("N1"), Value::dict(n1_dict.clone())),
            (Value::from("N2"), Value::dict(n2_dict.clone())),
            (Value::from("N3"), Value::dict(BTreeMap::new())),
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
        tucodb::query::logical::op::Op::Return { projection, .. } => {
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
            projection
                .iter()
                .map(|(_, v)| v.clone())
                .collect::<Vec<_>>()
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
            Value::dict(n1_dict),
            Value::dict(n2_dict),
            Value::dict(e0_dict.clone()),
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
        tucodb::query::logical::op::Op::Return { projection, .. } => projection
            .iter()
            .map(|(_, v)| v.clone())
            .collect::<Vec<_>>(),
        other => panic!("Expected Op::Return, got {:?}", other),
    };

    let mut optimizer3 = Optimizer::new(catalog.clone(), var_mgr3);
    let mut plan3 = optimizer3.optimize(&op3).expect("optimizer failed");
    let mut ctx3 = optimizer3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    assert!(plan3.next(&mut ctx3).unwrap());
    assert_eq!(ctx3.binding.get(&proj_vars3[0]), &Value::dict(e0_dict));
    assert_eq!(ctx3.binding.get(&proj_vars3[1]), &Value::Null);
    assert!(!plan3.next(&mut ctx3).unwrap());
}

#[test]
fn test_fixed_uint64_node_name_in_pattern_and_where() {
    let graph = r#"
_n42 :Node name:"FortyTwo"
_n100 :Node name:"Hundred"
_n42 -> _n100 :LINKS
"#;
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();
    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. Fixed _n42 in MATCH pattern
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (_n42)-[:LINKS]->(?target) RETURN ?target",
        &mut var_mgr,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let target_var = var_mgr
        .vars()
        .iter()
        .find(|v| v.name == "target")
        .cloned()
        .unwrap();
    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut plan = optimizer.optimize(&op).unwrap();
    let mut ctx = optimizer.create_context();
    plan.begin(&mut ctx).unwrap();
    assert!(plan.next(&mut ctx).unwrap());
    let target_id = ctx.binding.get(&target_var).get_node().unwrap();
    assert_eq!(
        catalog.get_node_name(target_id).unwrap(),
        Some(Value::from("_n100"))
    );
    assert!(!plan.next(&mut ctx).unwrap());

    // 2. Fixed _n42 in WHERE expression
    let mut var_mgr2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x :Node) WHERE ?x == _n42 RETURN ?x.name AS ?name",
        &mut var_mgr2,
        catalog.clone(),
    )
    .expect("query parsing failed");

    let name_var = var_mgr2
        .vars()
        .iter()
        .find(|v| v.name == "name")
        .cloned()
        .unwrap();
    let mut optimizer2 = Optimizer::new(catalog.clone(), var_mgr2);
    let mut plan2 = optimizer2.optimize(&op2).unwrap();
    let mut ctx2 = optimizer2.create_context();
    plan2.begin(&mut ctx2).unwrap();
    assert!(plan2.next(&mut ctx2).unwrap());
    assert_eq!(ctx2.binding.get(&name_var), &Value::from("FortyTwo"));
    assert!(!plan2.next(&mut ctx2).unwrap());

    // 3. Unknown _n999 fails cleanly
    let mut var_mgr3 = VarManager::new();
    let err =
        parse_query_with_catalog("MATCH (_n999) RETURN _n999", &mut var_mgr3, catalog.clone());
    assert!(err.is_err());

    // 4. Overflow (> u64::MAX) gives explicit u64::MAX error in both MATCH and WHERE
    let mut var_mgr4 = VarManager::new();
    let err_match = parse_query_with_catalog(
        "MATCH (_n99999999999999999999999999) RETURN _n99999999999999999999999999",
        &mut var_mgr4,
        catalog.clone(),
    )
    .unwrap_err();
    assert!(
        err_match.contains("exceeds u64::MAX"),
        "Unexpected error for MATCH overflow: {}",
        err_match
    );

    let mut var_mgr5 = VarManager::new();
    let err_where = parse_query_with_catalog(
        "MATCH (?x :Node) WHERE ?x == _n99999999999999999999999999 RETURN ?x",
        &mut var_mgr5,
        catalog.clone(),
    )
    .unwrap_err();
    assert!(
        err_where.contains("exceeds u64::MAX"),
        "Unexpected error for WHERE overflow: {}",
        err_where
    );

    let mut var_mgr6 = VarManager::new();
    let err_one_over = parse_query_with_catalog(
        "MATCH (_n18446744073709551616) RETURN _n18446744073709551616",
        &mut var_mgr6,
        catalog,
    )
    .unwrap_err();
    assert!(
        err_one_over.contains("exceeds u64::MAX"),
        "Unexpected error for u64::MAX+1 overflow: {}",
        err_one_over
    );
}

#[test]
fn test_fixed_hex_and_uuid_node_names_in_queries() {
    let graph = r#"
0xFACADE :HexNode name:"Facade"
0x010203040506070809 :HexNode name:"ExtHex"
f47ac10b-58cc-4372-a567-0e02b2c3d479 :UuidNode name:"UuidA"
00000000-0000-0000-0000-000000000001 :UuidNode name:"UuidB"
0xFACADE -> 0x010203040506070809 :LINKS
f47ac10b-58cc-4372-a567-0e02b2c3d479 -> 00000000-0000-0000-0000-000000000001 :LINKS
"#;
    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(graph, &db_path).unwrap();
    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. Standalone MATCH with UUID + RETURN UUID
    let mut vm1 = VarManager::new();
    let op1 = parse_query_with_catalog(
        "MATCH (f47ac10b-58cc-4372-a567-0e02b2c3d479) RETURN f47ac10b-58cc-4372-a567-0e02b2c3d479 AS ?u",
        &mut vm1,
        catalog.clone(),
    )
    .expect("UUID standalone MATCH failed");
    let u_var = vm1.vars().iter().find(|v| v.name == "u").cloned().unwrap();
    let mut opt1 = Optimizer::new(catalog.clone(), vm1);
    let mut plan1 = opt1.optimize(&op1).unwrap();
    let mut ctx1 = opt1.create_context();
    plan1.begin(&mut ctx1).unwrap();
    assert!(plan1.next(&mut ctx1).unwrap());
    let u_nid = ctx1.binding.get(&u_var).get_node().unwrap();
    assert_eq!(
        catalog.get_node_name(u_nid).unwrap(),
        Some(Value::from("f47ac10b-58cc-4372-a567-0e02b2c3d479"))
    );
    assert!(!plan1.next(&mut ctx1).unwrap());

    // 2. Fixed uppercase UUID traversal + WHERE hex equality (inline & external)
    let mut vm2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (F47AC10B-58CC-4372-A567-0E02B2C3D479)-[:LINKS]->(?to) WHERE ?to == 00000000-0000-0000-0000-000000000001 RETURN ?to.name AS ?name",
        &mut vm2,
        catalog.clone(),
    )
    .expect("UUID edge traversal failed");
    let name_var = vm2
        .vars()
        .iter()
        .find(|v| v.name == "name")
        .cloned()
        .unwrap();
    let mut opt2 = Optimizer::new(catalog.clone(), vm2);
    let mut plan2 = opt2.optimize(&op2).unwrap();
    let mut ctx2 = opt2.create_context();
    plan2.begin(&mut ctx2).unwrap();
    assert!(plan2.next(&mut ctx2).unwrap());
    assert_eq!(ctx2.binding.get(&name_var), &Value::from("UuidB"));
    assert!(!plan2.next(&mut ctx2).unwrap());

    // 3. Fixed HEX (normalized lowercase + leading zeros) -> external HEX in WHERE
    let mut vm3 = VarManager::new();
    let op3 = parse_query_with_catalog(
        "MATCH (0x00facade)-[:LINKS]->(?ext) WHERE ?ext == 0x010203040506070809 RETURN ?ext.name AS ?name",
        &mut vm3,
        catalog.clone(),
    )
    .expect("HEX edge traversal failed");
    let name_var3 = vm3
        .vars()
        .iter()
        .find(|v| v.name == "name")
        .cloned()
        .unwrap();
    let mut opt3 = Optimizer::new(catalog.clone(), vm3);
    let mut plan3 = opt3.optimize(&op3).unwrap();
    let mut ctx3 = opt3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    assert!(plan3.next(&mut ctx3).unwrap());
    assert_eq!(ctx3.binding.get(&name_var3), &Value::from("ExtHex"));
    assert!(!plan3.next(&mut ctx3).unwrap());

    // 4. Malformed hex and unknown hex/UUID fail cleanly
    let mut vm4 = VarManager::new();
    assert!(
        parse_query_with_catalog("MATCH (0x123G) RETURN 0x123G", &mut vm4, catalog.clone())
            .is_err()
    );
    let mut vm5 = VarManager::new();
    assert!(
        parse_query_with_catalog(
            "MATCH (0xDEADBEEF) RETURN 0xDEADBEEF",
            &mut vm5,
            catalog.clone()
        )
        .is_err()
    );
    let mut vm6 = VarManager::new();
    assert!(
        parse_query_with_catalog(
            "MATCH (11111111-2222-3333-4444-555555555555) RETURN 11111111-2222-3333-4444-555555555555",
            &mut vm6,
            catalog
        )
        .is_err()
    );
}

#[test]
fn test_temporal_queries_end_to_end() {
    use tucodb::catalog::DateTime;

    let input = r#"
E1 :Event date: date("1999-05-15") at: time("08:30:00")
E2 :Event date: datetime("1999-12-31T23:59:59.500") at: time("09:00:00")
E3 :Event date: date("2000-01-01") at: time("09:00:00-03:00")
E4 :Event date: datetime("2000-01-01T00:00:00") at: time("12:00:00Z")
E5 :Event date: datetime("2026-12-04T09:14:00.500-03:00") at: time("15:45:00")
E1 -> E5 :FOLLOWED_BY on: date("2000-01-01")
"#;

    let db_temp = TempDir::new().unwrap();
    let db_path = db_temp.path().join("graph.db");
    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    let summary = importer.import_from_str(input, &db_path).unwrap();
    assert_eq!(summary.parsing_errors, 0);

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = Arc::new(GraphCatalog::open(bm, gid).unwrap());

    // 1. Compare Date and DateTime properties with date("2000-01-01")
    let mut vm = VarManager::new();
    let op = parse_query_with_catalog(
        "MATCH (?x) WHERE ?x.date < date(\"2000-01-01\") ORDER BY ?x.date ASC RETURN ?x, ?x.date",
        &mut vm,
        catalog.clone(),
    )
    .expect("parse failed");
    let x_var = vm.vars().iter().find(|v| v.name == "x").cloned().unwrap();
    let d_var = vm
        .vars()
        .iter()
        .find(|v| v.name == "x.date")
        .cloned()
        .unwrap();

    let mut opt = Optimizer::new(catalog.clone(), vm);
    let mut plan = opt.optimize(&op).unwrap();
    let mut ctx = opt.create_context();
    plan.begin(&mut ctx).unwrap();

    let mut rows = Vec::new();
    while plan.next(&mut ctx).unwrap() {
        let nid = ctx.binding.get(&x_var).get_node().unwrap();
        let name = catalog
            .get_node_name(nid)
            .unwrap()
            .unwrap()
            .get_string()
            .unwrap()
            .to_string();
        let d_str = ctx.binding.get(&d_var).to_string();
        rows.push((name, d_str));
    }
    assert_eq!(
        rows,
        vec![
            ("E1".to_string(), "date(\"1999-05-15\")".to_string()),
            (
                "E2".to_string(),
                "datetime(\"1999-12-31T23:59:59.500\")".to_string()
            ),
        ]
    );

    // 2. Pattern literal property index scan matches timezone-equivalent DateTime
    let mut vm2 = VarManager::new();
    let op2 = parse_query_with_catalog(
        "MATCH (?x :Event { date: datetime(\"2026-12-04T12:14:00.500Z\") }) RETURN ?x, ?x.date",
        &mut vm2,
        catalog.clone(),
    )
    .expect("pattern property parse failed");
    let x2 = vm2.vars().iter().find(|v| v.name == "x").cloned().unwrap();
    let d2 = vm2
        .vars()
        .iter()
        .find(|v| v.name == "x.date")
        .cloned()
        .unwrap();
    let mut opt2 = Optimizer::new(catalog.clone(), vm2);
    let mut plan2 = opt2.optimize(&op2).unwrap();
    let mut ctx2 = opt2.create_context();
    plan2.begin(&mut ctx2).unwrap();
    assert!(plan2.next(&mut ctx2).unwrap());
    let nid2 = ctx2.binding.get(&x2).get_node().unwrap();
    assert_eq!(
        catalog.get_node_name(nid2).unwrap(),
        Some(Value::from("E5"))
    );
    assert_eq!(
        ctx2.binding.get(&d2).to_string(),
        "datetime(\"2026-12-04T09:14:00.500-03:00\")"
    );
    assert!(!plan2.next(&mut ctx2).unwrap());

    // 3. Time comparison across timezones
    let mut vm3 = VarManager::new();
    let op3 = parse_query_with_catalog(
        "MATCH (?x :Event) WHERE ?x.at == time(\"12:00:00Z\") RETURN ?x",
        &mut vm3,
        catalog.clone(),
    )
    .expect("time query parse failed");
    let x3 = vm3.vars().iter().find(|v| v.name == "x").cloned().unwrap();
    let mut opt3 = Optimizer::new(catalog.clone(), vm3);
    let mut plan3 = opt3.optimize(&op3).unwrap();
    let mut ctx3 = opt3.create_context();
    plan3.begin(&mut ctx3).unwrap();
    let mut names3 = Vec::new();
    while plan3.next(&mut ctx3).unwrap() {
        let nid = ctx3.binding.get(&x3).get_node().unwrap();
        names3.push(
            catalog
                .get_node_name(nid)
                .unwrap()
                .unwrap()
                .get_string()
                .unwrap()
                .to_string(),
        );
    }
    names3.sort();
    assert_eq!(names3, vec!["E3", "E4"]);

    // 4. Standalone RETURN with date/datetime/time literals
    let mut vm4 = VarManager::new();
    let op4 = parse_query_with_catalog(
        "RETURN date(\"2026-12-04\") AS ?d, time(\"09:00:00\") AS ?t, datetime(\"2026-12-04T09:14:00.500Z\") AS ?dt",
        &mut vm4,
        catalog.clone(),
    )
    .unwrap();
    let vd = vm4.vars().iter().find(|v| v.name == "d").cloned().unwrap();
    let vt = vm4.vars().iter().find(|v| v.name == "t").cloned().unwrap();
    let vdt = vm4.vars().iter().find(|v| v.name == "dt").cloned().unwrap();
    let mut opt4 = Optimizer::new(catalog.clone(), vm4);
    let mut plan4 = opt4.optimize(&op4).unwrap();
    let mut ctx4 = opt4.create_context();
    plan4.begin(&mut ctx4).unwrap();
    assert!(plan4.next(&mut ctx4).unwrap());
    assert_eq!(
        ctx4.binding.get(&vd),
        &Value::from(DateTime::parse_date("2026-12-04").unwrap())
    );
    assert_eq!(
        ctx4.binding.get(&vt),
        &Value::from(DateTime::parse_time("09:00:00").unwrap())
    );
    assert_eq!(
        ctx4.binding.get(&vdt),
        &Value::from(DateTime::parse_datetime("2026-12-04T09:14:00.500Z").unwrap())
    );

    // 5. Invalid temporal literals fail cleanly
    for bad_q in [
        "RETURN date(\"2026-02-30\")",
        "RETURN time(\"25:00:00\")",
        "RETURN datetime(\"2026-12-04\")",
        "RETURN dateTimeStamp(\"2026-12-04T09:00:00\")",
        "RETURN date()",
        "RETURN date(123)",
        "RETURN date(\"2026-12-04\", \"extra\")",
        "MATCH (?x { d: date(\"not-a-date\") }) RETURN ?x",
    ] {
        let mut vm_err = VarManager::new();
        assert!(
            parse_query_with_catalog(bad_q, &mut vm_err, catalog.clone()).is_err(),
            "Expected parse error for: {}",
            bad_q
        );
    }
}

#[test]
fn test_parse_direct_delete_targets() {
    use tucodb::query::Op;
    use tucodb::{DeleteTarget, NodeName, UpdateAction};

    let mut vm = VarManager::new();
    let op = parse_query(
        r#"MATCH (?v) DETACH DELETE X1, _e123, _n42, "spaced node", 0xCAFE, 550e8400-e29b-41d4-a716-446655440000, _email, _node1, ?v"#,
        &mut vm,
    )
    .expect("Failed to parse direct DELETE targets");

    match op {
        Op::Update { input, actions } => {
            assert!(input.is_some());
            assert_eq!(actions.len(), 1);
            match &actions[0] {
                UpdateAction::Delete { targets, detach } => {
                    assert!(*detach);
                    assert_eq!(targets.len(), 9);
                    assert_eq!(
                        targets[0],
                        DeleteTarget::Node(NodeName::String("X1".into()))
                    );
                    assert_eq!(targets[1], DeleteTarget::Edge(123));
                    assert_eq!(targets[2], DeleteTarget::Node(NodeName::Uint64(42)));
                    assert_eq!(
                        targets[3],
                        DeleteTarget::Node(NodeName::String("spaced node".into()))
                    );
                    assert_eq!(
                        targets[4],
                        DeleteTarget::Node(NodeName::hex_from_str("0xCAFE").unwrap())
                    );
                    assert_eq!(
                        targets[5],
                        DeleteTarget::Node(
                            NodeName::uuid_from_str("550e8400-e29b-41d4-a716-446655440000")
                                .unwrap()
                        )
                    );
                    assert_eq!(
                        targets[6],
                        DeleteTarget::Node(NodeName::String("_email".into()))
                    );
                    assert_eq!(
                        targets[7],
                        DeleteTarget::Node(NodeName::String("_node1".into()))
                    );
                    assert!(matches!(&targets[8], DeleteTarget::Var(v) if v.name == "v"));
                }
                other => panic!("Expected UpdateAction::Delete, got {:?}", other),
            }
        }
        other => panic!("Expected Op::Update, got {:?}", other),
    }

    // A variable target must be bound by the query (here nothing binds ?v).
    let mut vm_unbound = VarManager::new();
    let err = parse_query("DETACH DELETE X1, ?v", &mut vm_unbound).unwrap_err();
    assert!(err.contains("?v in DELETE is not bound"), "{err}");

    for bad_q in [
        "DELETE 123",
        "DELETE _e99999999999999999999999999",
        "DELETE _n99999999999999999999999999",
    ] {
        let mut vm_err = VarManager::new();
        assert!(
            parse_query(bad_q, &mut vm_err).is_err(),
            "Expected parse error for: {}",
            bad_q
        );
    }
}

#[test]
fn test_integer_literal_out_of_range_reports_range_and_position() {
    let (catalog, _guard) = setup_db();
    for (query, literal, col) in [
        (
            "MATCH (?p :Person) RETURN ?p LIMIT 9223372036854775808",
            "9223372036854775808",
            36,
        ),
        (
            "RETURN 99999999999999999999 AS ?x",
            "99999999999999999999",
            8,
        ),
    ] {
        let mut var_mgr = VarManager::new();
        let err = parse_query_with_catalog(query, &mut var_mgr, catalog.clone()).unwrap_err();
        assert!(
            err.contains(&format!(
                "Integer literal '{literal}' at line 1, col {col} is out of range \
                 (-9223372036854775808 to 9223372036854775807)"
            )),
            "{query}: {err}"
        );
    }
    // The bounds themselves are accepted.
    let mut var_mgr = VarManager::new();
    parse_query_with_catalog(
        "MATCH (?p :Person) RETURN ?p LIMIT 9223372036854775807 OFFSET 9223372036854775807",
        &mut var_mgr,
        catalog,
    )
    .unwrap();
}

#[test]
fn test_parser_rejects_excessive_nesting_depth() {
    let deep_parens = format!(
        "MATCH (?a) WHERE {}1 == 1{} RETURN ?a",
        "(".repeat(200),
        ")".repeat(200)
    );
    let deep_not = format!("MATCH (?a) WHERE {}true RETURN ?a", "NOT ".repeat(200));
    let deep_rpq = format!(
        "MATCH (?a)=[{}:Knows{}]=>(?b) RETURN ?a, ?b",
        "(".repeat(200),
        ")".repeat(200)
    );
    let deep_optional = format!(
        "MATCH (?a) {}(?a)-[:E]->(?b){} RETURN ?a",
        "OPTIONAL { (?a)-[:E]->(?b) ".repeat(150),
        " }".repeat(150)
    );
    let mut deep_exists = String::from("MATCH (?a) WHERE ");
    for _ in 0..80 {
        deep_exists.push_str("EXISTS { (?a)-[:E]->(?b) WHERE ");
    }
    deep_exists.push_str("true");
    for _ in 0..80 {
        deep_exists.push_str(" }");
    }
    deep_exists.push_str(" RETURN ?a");

    for (label, query) in [
        ("parens", deep_parens),
        ("unary NOT", deep_not),
        ("RPQ", deep_rpq),
        ("OPTIONAL", deep_optional),
        ("EXISTS", deep_exists),
    ] {
        let mut vm = VarManager::new();
        let err = parse_query(&query, &mut vm)
            .expect_err(&format!("{label}: expected nesting depth error"));
        assert!(
            err.contains("Maximum query nesting depth"),
            "{label}: unexpected error: {err}"
        );
    }

    // Reasonable nesting depth still succeeds.
    let ok_parens = format!(
        "MATCH (?a) WHERE {}1 == 1{} RETURN ?a",
        "(".repeat(16),
        ")".repeat(16)
    );
    let mut vm = VarManager::new();
    parse_query(&ok_parens, &mut vm).unwrap();
}

#[test]
fn test_regex_and_raw_strings_execution() {
    use tucodb::{Database, Params, QueryResult};

    let rows_of = |res: QueryResult| -> Vec<Vec<Value>> {
        res.rows().iter().map(|r| r.values().to_vec()).collect()
    };

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r##"INSERT
            (D1 :Doc {key: "2026-12-13", note: "Hello\nWorld", path: r"C:\data\2026\report.txt", pat: r"^\d{4}"}),
            (D2 :Doc {key: "2026-1-5",   note: "hello world",  path: r#"He said "hi""#,          pat: r"^[a-z]+$"}),
            (D3 :Doc {key: "ABCD-01-02", note: "line1\nBeta",  path: "plain",                    pat: r"^[A-Z]+"}),
            (D4 :Doc {key: 12345,        note: "numeric key"}),
            (D5 :Doc {                   note: "missing key"})
        "##,
    )
    .unwrap();

    // User's exact query shape (with and without explicit RETURN)
    let no_return_rows = db
        .query(r#"MATCH (?x) WHERE REGEX(?x.key, r"^\d{4}-\d{2}-\d{2}$", "i")"#)
        .unwrap();
    assert_eq!(no_return_rows.rows().len(), 1);

    let date_rows = rows_of(
        db.query(
            r#"MATCH (?x :Doc) WHERE REGEX(?x.key, r"^\d{4}-\d{2}-\d{2}$", "i") RETURN ?x.key"#,
        )
        .unwrap(),
    );
    assert_eq!(date_rows, vec![vec![Value::string("2026-12-13")]]);

    // Case-insensitive vs case-sensitive
    let ci_rows = rows_of(
        db.query(
            r#"MATCH (?x :Doc) WHERE REGEX(?x.key, r"^[a-z]{4}-\d{2}-\d{2}$", "i") RETURN ?x.key"#,
        )
        .unwrap(),
    );
    assert_eq!(ci_rows, vec![vec![Value::string("ABCD-01-02")]]);

    let cs_rows = rows_of(
        db.query(r#"MATCH (?x :Doc) WHERE REGEX(?x.key, r"^[a-z]{4}-\d{2}-\d{2}$") RETURN ?x.key"#)
            .unwrap(),
    );
    assert!(cs_rows.is_empty());

    // Flags: `m` (multiline), `s` (dotall), `x` (ignore whitespace & comments)
    let flags_row = rows_of(
        db.query(
            r#"
            RETURN
                REGEX("line1\nBeta", r"^Beta$") AS ?no_m,
                REGEX("line1\nBeta", r"^Beta$", "m") AS ?with_m,
                REGEX("a\nb", r"a.b") AS ?no_s,
                REGEX("a\nb", r"a.b", "s") AS ?with_s,
                REGEX("2026-12-13", r"
                    ^ \d{4}  # year
                    - \d{2}  # month
                    - \d{2} $ # day
                ", "x") AS ?with_x,
                REGEX("a\nB", r"a.b", "is") AS ?with_is
            "#,
        )
        .unwrap(),
    );
    assert_eq!(
        flags_row,
        vec![vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
        ]]
    );

    // Non-string and NULL inputs evaluate to Value::Null (falsy in WHERE, truthy under NOT)
    let null_rows = rows_of(
        db.query(
            r#"
            MATCH (?x :Doc)
            WHERE ?x.note == "numeric key" OR ?x.note == "missing key"
            ORDER BY ?x.note ASC
            RETURN ?x.note, REGEX(?x.key, r"\d+") AS ?m, NOT REGEX(?x.key, r"\d+") AS ?nm
            "#,
        )
        .unwrap(),
    );
    assert_eq!(
        null_rows,
        vec![
            vec![Value::string("missing key"), Value::Null, Value::Bool(true)],
            vec![Value::string("numeric key"), Value::Null, Value::Bool(true)],
        ]
    );

    // Raw strings stored via INSERT match literal raw strings in WHERE & REGEX
    let path_rows = rows_of(
        db.query(r#"MATCH (?x :Doc) WHERE ?x.path == r"C:\data\2026\report.txt" AND REGEX(?x.path, r"\\2026\\") RETURN ?x.key"#)
            .unwrap(),
    );
    assert_eq!(path_rows, vec![vec![Value::string("2026-12-13")]]);

    let quoted_rows = rows_of(
        db.query(r##"MATCH (?x :Doc) WHERE REGEX(?x.path, r#""hi""#) RETURN ?x.key"##)
            .unwrap(),
    );
    assert_eq!(quoted_rows, vec![vec![Value::string("2026-1-5")]]);

    // Dynamic $param for pattern and flags
    let params = Params::new().set("pat", r"^abcd-\d{2}").set("flags", "i");
    let param_rows = rows_of(
        db.query_with_params(
            "MATCH (?x :Doc) WHERE REGEX(?x.key, $pat, $flags) RETURN ?x.key",
            &params,
        )
        .unwrap(),
    );
    assert_eq!(param_rows, vec![vec![Value::string("ABCD-01-02")]]);

    // Dynamic invalid regex via $param errors cleanly at execution time
    let bad_params = Params::new().set("pat", "[unclosed");
    let err = db
        .query_with_params(
            "MATCH (?x :Doc) WHERE REGEX(?x.key, $pat) RETURN ?x.key",
            &bad_params,
        )
        .expect_err("expected runtime error for invalid dynamic regex");
    assert!(err.to_string().contains("Invalid regular expression"));

    // Dynamic invalid flag via $param errors cleanly at execution time
    let bad_flags = Params::new().set("pat", "abc").set("flags", "z");
    let err = db
        .query_with_params(
            "MATCH (?x :Doc) WHERE REGEX(?x.key, $pat, $flags) RETURN ?x.key",
            &bad_flags,
        )
        .expect_err("expected runtime error for invalid dynamic regex flags");
    assert!(err.to_string().contains("Invalid REGEX flag"));

    // Dynamic pattern from entity property
    let dyn_prop_rows = rows_of(
        db.query("MATCH (?x :Doc) WHERE REGEX(?x.key, ?x.pat) ORDER BY ?x.key ASC RETURN ?x.key")
            .unwrap(),
    );
    assert_eq!(
        dyn_prop_rows,
        vec![
            vec![Value::string("2026-12-13")],
            vec![Value::string("ABCD-01-02")],
        ]
    );

    // GROUP BY + HAVING + ORDER BY with REGEX
    let agg_rows = rows_of(
        db.query(
            r#"
            MATCH (?x :Doc)
            WHERE ?x.key IS NOT NULL
            GROUP BY REGEX(?x.key, r"^\d{4}-")
            HAVING COUNT(*) >= 1
            ORDER BY ?is_year DESC
            RETURN REGEX(?x.key, r"^\d{4}-") AS ?is_year, COUNT(*) AS ?cnt
            "#,
        )
        .unwrap(),
    );
    assert_eq!(
        agg_rows,
        vec![
            vec![Value::Bool(true), Value::Int(2)],
            vec![Value::Bool(false), Value::Int(1)],
            vec![Value::Null, Value::Int(1)],
        ]
    );
}

#[test]
fn test_edit_distance_metrics_params_and_group_by() {
    use tucodb::{Database, Params, QueryResult};

    let rows_of = |res: QueryResult| -> Vec<Vec<Value>> {
        res.rows().iter().map(|r| r.values().to_vec()).collect()
    };

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r#"INSERT
            (D1 :Word {w: "MARTHA", m: "DAMERAU"}),
            (D2 :Word {w: "MARHTA", m: "HAMMING"}),
            (D3 :Word {w: "ca", m: "LCS"}),
            (D4 :Word {w: "abc", m: "LEVENSHTEIN"})"#,
    )
    .unwrap();

    // Dynamic metric via $param (JARO & JARO_WINKLER exact float checks)
    let jaro_params = Params::new().set("target", "MARHTA").set("metric", "jaro");
    let jaro_rows = rows_of(
        db.query_with_params(
            r#"MATCH (?x :Word) WHERE ?x == D1 RETURN EDIT_DISTANCE(?x.w, $target, $metric) AS ?d"#,
            &jaro_params,
        )
        .unwrap(),
    );
    let Value::Double(jd) = jaro_rows[0][0] else {
        panic!("expected Double for JARO, got {:?}", jaro_rows[0][0]);
    };
    assert!((jd - (1.0 - 17.0 / 18.0)).abs() < 1e-12);

    let jw_params = Params::new()
        .set("target", "MARHTA")
        .set("metric", "JARO_WINKLER");
    let jw_rows = rows_of(
        db.query_with_params(
            r#"MATCH (?x :Word) WHERE ?x == D1 RETURN EDIT_DISTANCE(?x.w, $target, $metric) AS ?d"#,
            &jw_params,
        )
        .unwrap(),
    );
    let Value::Double(jwd) = jw_rows[0][0] else {
        panic!("expected Double for JARO_WINKLER, got {:?}", jw_rows[0][0]);
    };
    assert!(jwd < jd && jwd > 0.0);

    // Dynamic metric from entity property (each row chooses its own metric)
    let prop_metric_rows = rows_of(
        db.query(
            r#"MATCH (?x :Word)
               WHERE ?x == D1 OR ?x == D3
               ORDER BY ?x.w
               RETURN ?x.w, EDIT_DISTANCE(?x.w, "MARHTA", ?x.m) AS ?d"#,
        )
        .unwrap(),
    );
    assert_eq!(
        prop_metric_rows,
        vec![
            vec![Value::string("MARTHA"), Value::Int(1)], // DAMERAU("MARTHA", "MARHTA") = 1
            vec![Value::string("ca"), Value::Int(8)],     // LCS("ca", "MARHTA") = 2 + 6 - 0 = 8
        ]
    );

    // Dynamic invalid metric via $param errors cleanly at execution time
    let bad = Params::new().set("metric", "NOPE");
    let err = db
        .query_with_params(
            r#"MATCH (?x :Word) WHERE ?x == D1 RETURN EDIT_DISTANCE(?x.w, "MARHTA", $metric)"#,
            &bad,
        )
        .expect_err("expected runtime error for invalid dynamic metric");
    assert!(err.to_string().contains("Invalid EDIT_DISTANCE metric"));

    // Dynamic NULL metric returns NULL
    let null_p = Params::new().set("metric", Value::Null);
    let null_rows = rows_of(
        db.query_with_params(
            r#"MATCH (?x :Word) WHERE ?x == D1 RETURN EDIT_DISTANCE(?x.w, "MARHTA", $metric)"#,
            &null_p,
        )
        .unwrap(),
    );
    assert_eq!(null_rows, vec![vec![Value::Null]]);

    // GROUP BY + ORDER BY with 3-arg EDIT_DISTANCE
    let grp_rows = rows_of(
        db.query(
            r#"MATCH (?x :Word)
               GROUP BY EDIT_DISTANCE(?x.w, "MARHTA", "HAMMING")
               ORDER BY ?hd
               RETURN EDIT_DISTANCE(?x.w, "MARHTA", "HAMMING") AS ?hd, COUNT(*) AS ?c"#,
        )
        .unwrap(),
    );
    assert_eq!(
        grp_rows,
        vec![
            vec![Value::Int(0), Value::Int(1)], // "MARHTA"
            vec![Value::Int(2), Value::Int(1)], // "MARTHA"
            vec![Value::Null, Value::Int(2)],   // "ca" and "abc" (length != 6), null sorts last
        ]
    );
}

#[test]
fn test_str_function_all_value_types_and_composition() {
    use tucodb::{Database, Params, QueryResult};

    let rows_of = |res: QueryResult| -> Vec<Vec<Value>> {
        res.rows().iter().map(|r| r.values().to_vec()).collect()
    };

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r#"INSERT
            (N1 :Doc {
                i: 42,
                d: 2.5,
                neg0: -0.0,
                dec: DECIMAL("3.14"),
                b: true,
                dt: date("2026-04-15"),
                ts: datetime("2026-04-15T12:30:00Z"),
                tm: time("08:05:00"),
                s: "hello",
                emb: tensor([1.0, 2.5])
            }),
            (_n99 :Doc),
            (0xdeadbeef :Doc),
            (550e8400-e29b-41d4-a716-446655440000 :Doc),
            (N1)-[:LINK]->(_n99)"#,
    )
    .unwrap();

    // All scalar, temporal, tensor, list, dict, null values
    let rows = rows_of(
        db.query(
            r#"MATCH (?n :Doc)
               WHERE ?n == N1
               RETURN
                   STR(?n) AS ?node_str,
                   STR(?n.i) AS ?int_str,
                   STR(?n.d) AS ?dbl_str,
                   STR(?n.neg0) AS ?neg0_str,
                   STR(?n.dec) AS ?dec_str,
                   STR(?n.b) AS ?bool_str,
                   STR(?n.dt) AS ?date_str,
                   STR(?n.ts) AS ?ts_str,
                   STR(?n.tm) AS ?tm_str,
                   STR(?n.s) AS ?str_id,
                   STR(?n.emb) AS ?tensor_str,
                   STR(LABELS(?n)) AS ?labels_str,
                   STR(?n.missing) AS ?null_str,
                   STR(null) AS ?lit_null"#,
        )
        .unwrap(),
    );
    assert_eq!(
        rows,
        vec![vec![
            Value::string("N1"),
            Value::string("42"),
            Value::string("2.5"),
            Value::string("0"),
            Value::string("3.14"),
            Value::string("true"),
            Value::string("2026-04-15"),
            Value::string("2026-04-15T12:30:00Z"),
            Value::string("08:05:00"),
            Value::string("hello"),
            Value::string("[1.0, 2.5]"),
            Value::string("[\"Doc\"]"),
            Value::Null,
            Value::Null,
        ]]
    );

    // Uint64, Hex, UUID node names and Edge IDs
    let node_strs = rows_of(
        db.query("MATCH (?n :Doc) RETURN STR(?n) AS ?s ORDER BY ?s ASC")
            .unwrap(),
    );
    assert_eq!(
        node_strs,
        vec![
            vec![Value::string("0xDEADBEEF")],
            vec![Value::string("550e8400-e29b-41d4-a716-446655440000")],
            vec![Value::string("N1")],
            vec![Value::string("_n99")],
        ]
    );

    let edge_strs = rows_of(
        db.query("MATCH (N1)-[?e :LINK]->(_n99) RETURN STR(?e) AS ?es")
            .unwrap(),
    );
    assert!(matches!(&edge_strs[0][0], Value::String(s) if s.starts_with("_e")));

    // Composition with REGEX, EDIT_DISTANCE, $param, and GROUP BY
    let params = Params::new().set("v", Value::Int(123));
    let comp = rows_of(
        db.query_with_params(
            r#"MATCH (?n :Doc)
               WHERE REGEX(STR(?n.dt), r"^2026-04")
               RETURN
                   STR($v) AS ?param_str,
                   EDIT_DISTANCE(STR(?n.i), "40") AS ?ed"#,
            &params,
        )
        .unwrap(),
    );
    assert_eq!(comp, vec![vec![Value::string("123"), Value::Int(1)]]);

    let grp = rows_of(
        db.query(
            r#"MATCH (?n :Doc)
               GROUP BY STR(?n.b)
               ORDER BY ?bs
               RETURN STR(?n.b) AS ?bs, COUNT(*) AS ?c"#,
        )
        .unwrap(),
    );
    assert_eq!(
        grp,
        vec![
            vec![Value::string("true"), Value::Int(1)],
            vec![Value::Null, Value::Int(3)], // null sorts last
        ]
    );
}

#[test]
fn test_normalize_function_all_forms_and_params() {
    use tucodb::{Database, Params, QueryResult};

    let rows_of = |res: QueryResult| -> Vec<Vec<Value>> {
        res.rows().iter().map(|r| r.values().to_vec()).collect()
    };

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r#"INSERT
            (P1 :Place {name: "Café", alt: "Café", form: "NFC_CASEFOLD", num: 7}),
            (P2 :Place {name: "ESPAÑA", alt: "ﬁLE²", form: "SEARCH"}),
            (P3 :Place {name: "Straße", alt: "STRASSE", form: "ASCII_FOLD"})"#,
    )
    .unwrap();

    // Default (NFKD_CASEFOLD) makes precomposed "Café" and decomposed "Cafe\u{0301}" equal
    let eq_default = rows_of(
        db.query(
            r#"MATCH (?p :Place)
               WHERE ?p == P1
               RETURN
                   NORMALIZE(?p.name) == NORMALIZE(?p.alt) AS ?eq_def,
                   NORMALIZE(?p.name) == NORMALIZE(?p.name, "NFKD_CASEFOLD") AS ?is_nfkd_cf,
                   NORMALIZE(?p.alt, "NFC") AS ?nfc,
                   NORMALIZE(?p.name, "NFD") AS ?nfd,
                   NORMALIZE(?p.name, "NFC_CASEFOLD") AS ?nfc_cf,
                   NORMALIZE(?p.name, "NFD_CASEFOLD") AS ?nfd_cf,
                   NORMALIZE(?p.num) AS ?non_str_null,
                   NORMALIZE(?p.missing) AS ?missing_null"#,
        )
        .unwrap(),
    );
    assert_eq!(
        eq_default,
        vec![vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::string("Café"),
            Value::string("Cafe\u{0301}"),
            Value::string("café"),
            Value::string("cafe\u{0301}"),
            Value::Null,
            Value::Null,
        ]]
    );

    // NFKC / NFKD / NFKC_CASEFOLD / SEARCH / ASCII_FOLD
    let forms_rows = rows_of(
        db.query(
            r#"MATCH (?p :Place)
               WHERE ?p == P2
               RETURN
                   NORMALIZE(?p.alt, "NFKC") AS ?nfkc,
                   NORMALIZE(?p.alt, "NFKD") AS ?nfkd,
                   NORMALIZE(?p.alt, "NFKC_CASEFOLD") AS ?nfkc_cf,
                   NORMALIZE(?p.alt) AS ?def_alt,
                   NORMALIZE(?p.name, "SEARCH") AS ?search_es,
                   NORMALIZE(?p.name, "ASCII_FOLD") AS ?ascii_es"#,
        )
        .unwrap(),
    );
    assert_eq!(
        forms_rows,
        vec![vec![
            Value::string("fiLE2"),
            Value::string("fiLE2"),
            Value::string("file2"),
            Value::string("file2"),
            Value::string("españa"),
            Value::string("espana"),
        ]]
    );

    // Dynamic $form param + entity property form + invalid dynamic form error + GROUP BY
    let p_ok = Params::new().set("form", "NFKC_CASEFOLD");
    let dyn_rows = rows_of(
        db.query_with_params(
            r#"MATCH (?p :Place)
               WHERE ?p == P3
               RETURN
                   NORMALIZE(?p.name, $form) == NORMALIZE(?p.alt, $form) AS ?ss_eq,
                   NORMALIZE(?p.name, ?p.form) AS ?prop_form"#,
            &p_ok,
        )
        .unwrap(),
    );
    assert_eq!(
        dyn_rows,
        vec![vec![Value::Bool(true), Value::string("strasse")]]
    );

    let p_bad = Params::new().set("form", "INVALID_FORM");
    let err = db
        .query_with_params(
            r#"MATCH (?p :Place) WHERE ?p == P1 RETURN NORMALIZE(?p.name, $form)"#,
            &p_bad,
        )
        .expect_err("expected runtime error for invalid dynamic normalize form");
    assert!(err.to_string().contains("Invalid NORMALIZE form"));

    let p_null = Params::new().set("form", Value::Null);
    let null_rows = rows_of(
        db.query_with_params(
            r#"MATCH (?p :Place) WHERE ?p == P1 RETURN NORMALIZE(?p.name, $form)"#,
            &p_null,
        )
        .unwrap(),
    );
    assert_eq!(null_rows, vec![vec![Value::Null]]);

    let grp_rows = rows_of(
        db.query(
            r#"MATCH (?p :Place)
               GROUP BY NORMALIZE(?p.name, "ASCII_FOLD")
               ORDER BY ?k
               RETURN NORMALIZE(?p.name, "ASCII_FOLD") AS ?k, COUNT(*) AS ?c"#,
        )
        .unwrap(),
    );
    assert_eq!(
        grp_rows,
        vec![
            vec![Value::string("cafe"), Value::Int(1)],
            vec![Value::string("espana"), Value::Int(1)],
            vec![Value::string("strasse"), Value::Int(1)],
        ]
    );
}

#[test]
fn test_parse_describe_ast_and_errors() {
    use tucodb::query::{DescribeFlag, DescribeFlagKind, DescribeTarget, Op};

    // No flags -> defaults to all 4 sections unlimited
    let mut vm = VarManager::new();
    let op = parse_query("DESCRIBE N1", &mut vm).unwrap();
    match op {
        Op::Describe {
            target,
            flags,
            headers,
            ..
        } => {
            assert_eq!(target, DescribeTarget::NamedNode("N1".to_string()));
            assert_eq!(
                flags,
                vec![
                    DescribeFlag {
                        kind: DescribeFlagKind::Labels,
                        limit: None,
                    },
                    DescribeFlag {
                        kind: DescribeFlagKind::Properties,
                        limit: None,
                    },
                    DescribeFlag {
                        kind: DescribeFlagKind::Outgoing,
                        limit: None,
                    },
                    DescribeFlag {
                        kind: DescribeFlagKind::Incoming,
                        limit: None,
                    },
                ]
            );
            assert_eq!(
                headers,
                vec!["?labels", "?properties", "?outgoing", "?incoming"]
            );
        }
        other => panic!("Expected Op::Describe, got {other:?}"),
    }

    // Specific flags in custom order with optional LIMITs, case-insensitive, trailing semicolon
    let mut vm = VarManager::new();
    let op = parse_query(
        "describe incoming limit 3 properties labels limit 0 _n42;",
        &mut vm,
    )
    .unwrap();
    match op {
        Op::Describe {
            target,
            flags,
            headers,
            ..
        } => {
            assert_eq!(target, DescribeTarget::UintNode(42));
            assert_eq!(
                flags,
                vec![
                    DescribeFlag {
                        kind: DescribeFlagKind::Incoming,
                        limit: Some(3),
                    },
                    DescribeFlag {
                        kind: DescribeFlagKind::Properties,
                        limit: None,
                    },
                    DescribeFlag {
                        kind: DescribeFlagKind::Labels,
                        limit: Some(0),
                    },
                ]
            );
            assert_eq!(headers, vec!["?incoming", "?properties", "?labels"]);
        }
        other => panic!("Expected Op::Describe, got {other:?}"),
    }

    // Other fixedObj forms: quoted string, raw string, hex, uuid, edge
    for (q, expected) in [
        (
            r#"DESCRIBE "LABELS""#,
            DescribeTarget::NamedNode("LABELS".to_string()),
        ),
        (
            r#"DESCRIBE LABELS r"a\b""#,
            DescribeTarget::NamedNode(r"a\b".to_string()),
        ),
        (
            "DESCRIBE 0xFACADE",
            DescribeTarget::HexNode("0xFACADE".to_string()),
        ),
        (
            "DESCRIBE f47ac10b-58cc-4372-a567-0e02b2c3d479",
            DescribeTarget::UuidNode("f47ac10b-58cc-4372-a567-0e02b2c3d479".to_string()),
        ),
        ("DESCRIBE _e7", DescribeTarget::Edge(7)),
    ] {
        let mut vm = VarManager::new();
        let Op::Describe { target, .. } = parse_query(q, &mut vm).unwrap() else {
            panic!("Expected Op::Describe for {q}");
        };
        assert_eq!(target, expected, "query: {q}");
    }

    // Parse errors
    for (bad, expected_err) in [
        ("DESCRIBE", "Expected fixed node or edge identifier"),
        ("DESCRIBE LABELS", "Expected fixed node or edge identifier"),
        (
            "DESCRIBE LABELS LIMIT 5",
            "Expected fixed node or edge identifier",
        ),
        ("DESCRIBE LABELS LABELS N1", "Duplicate DESCRIBE flag"),
        (
            "DESCRIBE LABELS LIMIT -1 N1",
            "Expected non-negative integer after LIMIT",
        ),
        (
            "DESCRIBE LABELS LIMIT N1",
            "Expected non-negative integer after LIMIT",
        ),
        (
            "DESCRIBE LABELS LIMIT 9223372036854775808 N1",
            "out of range",
        ),
        ("DESCRIBE ?x", "Expected fixed node or edge identifier"),
        ("DESCRIBE N1 N2", "Unexpected trailing token"),
        ("DESCRIBE _n99999999999999999999999", "exceeds u64::MAX"),
        ("DESCRIBE _e99999999999999999999999", "exceeds u64::MAX"),
    ] {
        let mut vm = VarManager::new();
        let err = parse_query(bad, &mut vm).expect_err(&format!("expected error for '{bad}'"));
        assert!(
            err.contains(expected_err),
            "unexpected error for '{bad}': got '{err}'"
        );
    }
}

#[test]
fn test_describe_execution() {
    use std::collections::BTreeMap;
    use tucodb::{Database, Params};

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r#"INSERT
            (N1 :Zeta :Alpha :Mid {z: 3, a: 1, m: 2}),
            (N2 :Other {name: "Bob"}),
            (N3 :Other),
            (Iso),
            ("LABELS" :Quoted {k: "v"}),
            (_n42 :Uint {n: 42}),
            (0xFACADE :Hex {h: 1}),
            (f47ac10b-58cc-4372-a567-0e02b2c3d479 :Uuid {u: 1}),
            (N1)-[:Knows {since: 2020, strong: true}]->(N2),
            (N1)-[:Likes]->(N3),
            (N1)-[:SelfLoop]->(N1),
            (N2)-[:Follows]->(N1)
        "#,
    )
    .unwrap();

    // Full DESCRIBE with no flags -> 1 row with all 4 sections
    let full = db.query("DESCRIBE N1").unwrap();
    assert_eq!(
        full.columns(),
        &["?labels", "?properties", "?outgoing", "?incoming"]
    );
    assert_eq!(full.rows().len(), 1);
    let row = &full.rows()[0];
    assert_eq!(
        row.get_by_name("labels"),
        Some(&Value::list(vec![
            Value::string("Alpha"),
            Value::string("Mid"),
            Value::string("Zeta"),
        ]))
    );
    assert_eq!(
        row.get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([
            ("a".to_string(), Value::Int(1)),
            ("m".to_string(), Value::Int(2)),
            ("z".to_string(), Value::Int(3)),
        ])))
    );
    let Value::List(outgoing) = row.get_by_name("outgoing").unwrap() else {
        panic!("expected list for outgoing");
    };
    assert_eq!(outgoing.len(), 3); // N1->N2, N1->N3, N1->N1
    let Value::List(incoming) = row.get_by_name("incoming").unwrap() else {
        panic!("expected list for incoming");
    };
    assert_eq!(incoming.len(), 2); // N1->N1, N2->N1

    // Flag selection, custom column order, and per-section LIMITs
    let limited = db
        .query("DESCRIBE PROPERTIES LIMIT 2 LABELS LIMIT 1 OUTGOING LIMIT 1 INCOMING LIMIT 1 N1")
        .unwrap();
    assert_eq!(
        limited.columns(),
        &["?properties", "?labels", "?outgoing", "?incoming"]
    );
    assert_eq!(limited.rows().len(), 1);
    let lrow = &limited.rows()[0];
    assert_eq!(
        lrow.get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([
            ("a".to_string(), Value::Int(1)),
            ("m".to_string(), Value::Int(2)),
        ])))
    );
    assert_eq!(
        lrow.get_by_name("labels"),
        Some(&Value::list(vec![Value::string("Alpha")]))
    );
    assert!(matches!(lrow.get_by_name("outgoing"), Some(Value::List(v)) if v.len() == 1));
    assert!(matches!(lrow.get_by_name("incoming"), Some(Value::List(v)) if v.len() == 1));

    // LIMIT 0 returns empty collections
    let zero = db
        .query("DESCRIBE LABELS LIMIT 0 PROPERTIES LIMIT 0 OUTGOING LIMIT 0 INCOMING LIMIT 0 N1")
        .unwrap();
    assert_eq!(zero.rows().len(), 1);
    assert_eq!(
        zero.rows()[0].values(),
        &[
            Value::list(vec![]),
            Value::dict(BTreeMap::new()),
            Value::list(vec![]),
            Value::list(vec![]),
        ]
    );

    // Parameterized LIMIT
    let p_res = db
        .query_with_params(
            "DESCRIBE OUTGOING LIMIT $lim N1",
            &Params::new().set("lim", 2i64),
        )
        .unwrap();
    assert_eq!(p_res.columns(), &["?outgoing"]);
    assert!(matches!(p_res.rows()[0].get(0), Some(Value::List(v)) if v.len() == 2));

    // Isolated node with no labels/properties/edges still produces 1 empty row
    let iso = db.query("DESCRIBE Iso").unwrap();
    assert_eq!(iso.rows().len(), 1);
    assert_eq!(
        iso.rows()[0].values(),
        &[
            Value::list(vec![]),
            Value::dict(BTreeMap::new()),
            Value::list(vec![]),
            Value::list(vec![]),
        ]
    );

    // Typed fixedObj targets: quoted "LABELS", _n42, 0xFACADE, UUID, and fixed edge _e0
    let q_res = db.query(r#"DESCRIBE LABELS PROPERTIES "LABELS""#).unwrap();
    assert_eq!(q_res.rows().len(), 1);
    assert_eq!(
        q_res.rows()[0].get_by_name("labels"),
        Some(&Value::list(vec![Value::string("Quoted")]))
    );

    for (q, expected_label) in [
        ("DESCRIBE LABELS _n42", "Uint"),
        ("DESCRIBE LABELS 0xfacade", "Hex"),
        (
            "DESCRIBE LABELS f47ac10b-58cc-4372-a567-0e02b2c3d479",
            "Uuid",
        ),
    ] {
        let res = db.query(q).unwrap();
        assert_eq!(res.rows().len(), 1, "query: {q}");
        assert_eq!(
            res.rows()[0].get(0),
            Some(&Value::list(vec![Value::string(expected_label)])),
            "query: {q}"
        );
    }

    // Fixed edge _e0
    let edge_res = db.query("DESCRIBE _e0").unwrap();
    assert_eq!(edge_res.rows().len(), 1);
    assert_eq!(
        edge_res.rows()[0].get_by_name("labels"),
        Some(&Value::list(vec![Value::string("Knows")]))
    );
    assert_eq!(
        edge_res.rows()[0].get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([
            ("since".to_string(), Value::Int(2020)),
            ("strong".to_string(), Value::Bool(true)),
        ])))
    );
    assert_eq!(
        edge_res.rows()[0].get_by_name("outgoing"),
        Some(&Value::list(vec![]))
    );
    assert_eq!(
        edge_res.rows()[0].get_by_name("incoming"),
        Some(&Value::list(vec![]))
    );

    // Unknown node and unknown edge return 0 rows with expected columns
    for q in [
        "DESCRIBE DoesNotExist",
        "DESCRIBE LABELS _n99999",
        "DESCRIBE 0xDEAD",
        "DESCRIBE 00000000-0000-0000-0000-000000000099",
        "DESCRIBE _e99999",
    ] {
        let res = db.query(q).unwrap();
        assert!(res.rows().is_empty(), "expected 0 rows for '{q}'");
    }

    // Deleted node returns 0 rows
    db.execute("MATCH (Iso) DELETE Iso").unwrap();
    assert!(db.query("DESCRIBE Iso").unwrap().rows().is_empty());

    // EXPLAIN and EXPLAIN ANALYZE work with DESCRIBE
    let explain = db.explain("DESCRIBE LABELS LIMIT 2 N1", false).unwrap();
    let explain_str = explain.to_string();
    assert!(explain_str.contains("OpDescribe(LABELS LIMIT 2 N1)"));
    assert!(explain_str.contains("Describe"));

    let analyze = db.explain("DESCRIBE LABELS N1", true).unwrap();
    assert_eq!(analyze.result_rows, Some(1));
}

#[test]
fn test_match_describe_pipeline() {
    use std::collections::BTreeMap;
    use tucodb::{Database, Params};

    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("parser.db")).unwrap();
    db.execute(
        r#"INSERT
            (A :Person {name: "Alice", age: 30}),
            (B :Person {name: "Bob",   age: 40}),
            (C :Person {name: "Carol", age: 20}),
            (C1 :Company {name: "Acme"}),
            (C2 :Company {name: "Globex"}),
            (A)-[:WorksAt]->(C1),
            (B)-[:WorksAt]->(C1),
            (A)-[:Knows {since: 2020}]->(B),
            (A)-[:Knows {since: 2021}]->(C)
        "#,
    )
    .unwrap();

    // 1. MATCH ... DESCRIBE ?x includes ?x column + all 4 sections, deduplicates repeated matches
    let dedup = db
        .query("MATCH (?p :Person)-[:Knows]->(?other) DESCRIBE LABELS PROPERTIES ?p")
        .unwrap();
    assert_eq!(dedup.columns(), &["?p", "?labels", "?properties"]);
    assert_eq!(dedup.rows().len(), 1); // A matched twice (B and C), deduplicated to 1 row
    assert_eq!(
        dedup.rows()[0].get_by_name("labels"),
        Some(&Value::list(vec![Value::string("Person")]))
    );
    assert_eq!(
        dedup.rows()[0].get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([
            ("age".to_string(), Value::Int(30)),
            ("name".to_string(), Value::string("Alice")),
        ])))
    );

    // 2. OPTIONAL nulls skipped + duplicates removed
    let opt = db
        .query("MATCH (?p :Person) OPTIONAL { (?p)-[:WorksAt]->(?c) } DESCRIBE LABELS ?c")
        .unwrap();
    assert_eq!(opt.columns(), &["?c", "?labels"]);
    assert_eq!(opt.rows().len(), 1); // A->C1, B->C1 (dedup), C->NULL (skipped)
    assert_eq!(
        opt.rows()[0].get_by_name("labels"),
        Some(&Value::list(vec![Value::string("Company")]))
    );

    // 3. ORDER BY + query LIMIT/OFFSET after dedup (and flag LIMIT before ?x)
    let ordered = db
        .query("MATCH (?p :Person) ORDER BY ?p.age DESC DESCRIBE PROPERTIES LIMIT 1 ?p LIMIT 1 OFFSET 1")
        .unwrap();
    assert_eq!(ordered.columns(), &["?p", "?properties"]);
    assert_eq!(ordered.rows().len(), 1); // Skips Bob (40), returns Alice (30)
    assert_eq!(
        ordered.rows()[0].get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([(
            "age".to_string(),
            Value::Int(30),
        )])))
    );

    // 4. Variable named `?labels` does not collide with `?labels` section column
    let alias_safe = db
        .query("MATCH (?labels :Company {name: \"Acme\"}) DESCRIBE LABELS ?labels")
        .unwrap();
    assert_eq!(alias_safe.rows().len(), 1);
    assert!(matches!(alias_safe.rows()[0].get(0), Some(Value::Node(_))));
    assert_eq!(
        alias_safe.rows()[0].get(1),
        Some(&Value::list(vec![Value::string("Company")]))
    );

    // 5. Describing edge variables from MATCH
    let edges = db
        .query("MATCH (A)-[?e :Knows]->(?f) ORDER BY ?e.since ASC DESCRIBE LABELS PROPERTIES ?e")
        .unwrap();
    assert_eq!(edges.columns(), &["?e", "?labels", "?properties"]);
    assert_eq!(edges.rows().len(), 2);
    assert!(matches!(edges.rows()[0].get(0), Some(Value::Edge(_))));
    assert_eq!(
        edges.rows()[0].get_by_name("properties"),
        Some(&Value::dict(BTreeMap::from([(
            "since".to_string(),
            Value::Int(2020),
        )])))
    );

    // 6. Non-entity values (e.g. from LET) are skipped cleanly
    let non_ent = db
        .query("MATCH (?p :Person) LET ?s = ?p.name DESCRIBE ?s")
        .unwrap();
    assert!(non_ent.rows().is_empty());

    // 7. Parameterized flag LIMIT and query LIMIT
    let param_res = db
        .query_with_params(
            "MATCH (?p :Person) ORDER BY ?p.age ASC DESCRIBE PROPERTIES LIMIT $plim ?p LIMIT $qlim",
            &Params::new().set("plim", 1i64).set("qlim", 2i64),
        )
        .unwrap();
    assert_eq!(param_res.rows().len(), 2);

    // 8. EXPLAIN / EXPLAIN ANALYZE on pipeline DESCRIBE
    let exp = db
        .explain("MATCH (?p :Person) DESCRIBE LABELS ?p LIMIT 2", true)
        .unwrap();
    assert_eq!(exp.result_rows, Some(2));
    assert!(exp.to_string().contains("OpDescribe(LABELS ?p LIMIT 2)"));

    // 9. Prohibited combinations fail cleanly
    for (bad, expected_err) in [
        (
            "MATCH (?p :Person) GROUP BY ?p.age DESCRIBE ?p",
            "cannot be used with GROUP BY or HAVING",
        ),
        (
            "MATCH (?p :Person) HAVING COUNT(*) > 0 DESCRIBE ?p",
            "cannot be used with GROUP BY or HAVING",
        ),
        (
            "MATCH (?p :Person) DESCRIBE ?missing",
            "is not bound in the query",
        ),
        ("MATCH (?p :Person) DESCRIBE A", "Expected variable"),
        (
            "MATCH (?p :Person) DESCRIBE ?p UNION MATCH (?q :Company) DESCRIBE ?q",
            "must end with a RETURN clause",
        ),
    ] {
        let err = db
            .query(bad)
            .expect_err(&format!("expected error for '{bad}'"));
        assert!(
            err.to_string().contains(expected_err),
            "unexpected error for '{bad}': got '{err}'"
        );
    }
}

#[test]
fn test_parse_show_indexes() {
    for q in [
        "SHOW INDEX",
        "Show Index;",
        // Plural alias still accepted by the parser
        "SHOW INDEXES",
        "show indexes",
    ] {
        let mut var_mgr = VarManager::new();
        let op =
            parse_query(q, &mut var_mgr).unwrap_or_else(|e| panic!("failed to parse '{q}': {e}"));
        match op {
            tucodb::query::logical::op::Op::ShowIndexes { headers, out_vars } => {
                assert_eq!(
                    headers,
                    vec![
                        "?name",
                        "?type",
                        "?target",
                        "?property",
                        "?options",
                        "?stats"
                    ]
                );
                assert_eq!(out_vars.len(), 6);
            }
            other => panic!("Expected Op::ShowIndexes for '{q}', got {:?}", other),
        }
    }

    // EXPLAIN and EXPLAIN ANALYZE wrap Op::ShowIndexes
    for (q, expected_analyze) in [
        ("EXPLAIN SHOW INDEX", false),
        ("EXPLAIN ANALYZE SHOW INDEX", true),
    ] {
        let mut var_mgr = VarManager::new();
        let op = parse_query(q, &mut var_mgr).unwrap();
        match op {
            tucodb::query::logical::op::Op::Explain { op: inner, analyze } => {
                assert_eq!(analyze, expected_analyze);
                assert!(matches!(
                    *inner,
                    tucodb::query::logical::op::Op::ShowIndexes { .. }
                ));
            }
            other => panic!("Expected Op::Explain for '{q}', got {:?}", other),
        }
    }

    // Invalid SHOW statements fail cleanly
    for bad in ["SHOW", "SHOW FOOBAR", "SHOW INDEX EXTRA", "SHOW 123"] {
        let mut var_mgr = VarManager::new();
        assert!(
            parse_query(bad, &mut var_mgr).is_err(),
            "expected parse error for '{bad}'"
        );
    }
}

#[test]
fn test_declarative_dict_and_list_literals() {
    use std::collections::BTreeMap;
    use tucodb::{Database, DatabaseConfig};

    let dir = TempDir::new().unwrap();
    let db = Database::create_with_config(
        dir.path().join("dicts.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. INSERT with nested dict and list literals
    db.execute(
        r#"INSERT
            (N1 :Item {name: "Alpha", score: 10, meta: {role: "admin", tags: ["a", "b"], active: true}}),
            (N2 :Item {name: "Beta",  score: 20, meta: {role: "guest", tags: [], active: false}})"#,
    )
    .unwrap();

    // 2. Constant dict/list literals in standalone RETURN, trailing comma, empty dict/list
    let res = db
        .query(r#"RETURN {}, [], {a: 1, "b c": [2, 3,], nested: {ok: true}} AS ?d, LEN({x: 1, y: 2}) AS ?n"#)
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::dict(BTreeMap::new())));
    assert_eq!(res.rows()[0].get(1), Some(&Value::list(Vec::new())));
    let expected_d = Value::dict(BTreeMap::from([
        ("a".to_string(), Value::Int(1)),
        (
            "b c".to_string(),
            Value::list(vec![Value::Int(2), Value::Int(3)]),
        ),
        (
            "nested".to_string(),
            Value::dict(BTreeMap::from([("ok".to_string(), Value::Bool(true))])),
        ),
    ]));
    assert_eq!(res.rows()[0].get(2), Some(&expected_d));
    assert_eq!(res.rows()[0].get(3), Some(&Value::Int(2)));

    // 3. Dynamic dict/list expressions in RETURN, LET, SET, and GROUP BY with aggregates
    let dyn_res = db
        .query(
            r#"MATCH (?i :Item)
               LET ?summary = {name: ?i.name, doubled: ?i.score * 2, pair: [?i.name, ?i.score]}
               RETURN ?summary ORDER BY ?i.name ASC"#,
        )
        .unwrap();
    assert_eq!(dyn_res.len(), 2);
    assert_eq!(
        dyn_res.rows()[0].get(0),
        Some(&Value::dict(BTreeMap::from([
            ("doubled".to_string(), Value::Int(20)),
            ("name".to_string(), Value::from("Alpha")),
            (
                "pair".to_string(),
                Value::list(vec![Value::from("Alpha"), Value::Int(10)]),
            ),
        ])))
    );

    let agg_res = db
        .query(r#"MATCH (?i :Item) RETURN {"count": COUNT(*), total: SUM(?i.score)} AS ?stats"#)
        .unwrap();
    assert_eq!(
        agg_res.rows()[0].get(0),
        Some(&Value::dict(BTreeMap::from([
            ("count".to_string(), Value::Int(2)),
            ("total".to_string(), Value::Int(30)),
        ])))
    );

    // 4. WHERE equality and inline MATCH property matching with dict/list literals
    let where_eq = db
        .query(r#"MATCH (?i :Item) WHERE ?i.meta == {active: true, role: "admin", tags: ["a", "b"]} RETURN ?i.name"#)
        .unwrap();
    assert_eq!(where_eq.len(), 1);
    assert_eq!(where_eq.rows()[0].get(0), Some(&Value::from("Alpha")));

    let inline_match = db
        .query(
            r#"MATCH (?i :Item {meta: {role: "guest", tags: [], active: false}}) RETURN ?i.name"#,
        )
        .unwrap();
    assert_eq!(inline_match.len(), 1);
    assert_eq!(inline_match.rows()[0].get(0), Some(&Value::from("Beta")));

    // 5. SET a dynamic dict expression onto a node and read it back
    db.execute(r#"MATCH (?i :Item) WHERE ?i.name == "Beta" SET ?i.info = {label: ?i.name, v: ?i.score + 5}"#)
        .unwrap();
    let updated = db
        .query(r#"MATCH (?i :Item) WHERE ?i.name == "Beta" RETURN ?i.info"#)
        .unwrap();
    assert_eq!(
        updated.rows()[0].get(0),
        Some(&Value::dict(BTreeMap::from([
            ("label".to_string(), Value::from("Beta")),
            ("v".to_string(), Value::Int(25)),
        ])))
    );

    // 6. Malformed dict/list literals produce clean parse errors
    for bad in [
        "RETURN { count: 1 }",
        "RETURN { a 1 }",
        "RETURN { a: 1",
        "RETURN [1, 2",
    ] {
        assert!(db.query(bad).is_err(), "expected parse error for '{bad}'");
    }
}

#[test]
fn test_multi_graph_contextual_keywords_backwards_compat() {
    // USE, GRAPH, and WITH remain contextual keywords: fixed nodes, labels, and property keys
    // with those names still work cleanly in single-graph queries without emitting GraphScope.
    let db = tucodb::Database::create_with_config(
        "contextual_kw.db",
        tucodb::DatabaseConfig::default()
            .with_vfs(tucodb::Vfs::memory())
            .with_buffer_pool_bytes(16 * 4096)
            .with_lock_file(false),
    )
    .unwrap();
    db.execute(
        r#"INSERT (USE :GRAPH {use: 1, graph: "ok", with: true}), (GRAPH :USE), (WITH :WITH)"#,
    )
    .unwrap();

    let res = db
        .query("MATCH (USE :GRAPH), (?n :GRAPH) WHERE ?n.use == 1 RETURN ?n.graph, ?n.with")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::from("ok")));
    assert_eq!(res.rows()[0].get(1), Some(&Value::Bool(true)));
}

#[test]
fn test_multi_graph_parser_valid_queries() {
    use tucodb::Params;
    use tucodb::query::logical::op::Op;
    use tucodb::query::parser::parse_query_with_params;

    let ok_queries = [
        // Single-graph USE allows bare property access
        "USE finance MATCH (?c :Customer) WHERE ?c.balance >= 5000 RETURN ?c, ?c.name, ?c.balance",
        // Single GRAPH block in scope allows bare property access inside and outside
        r#"MATCH GRAPH social { (?p :Person) WHERE ?p.city == "London" } RETURN ?p.name"#,
        // Same graph referenced twice stays single-graph
        "MATCH GRAPH social { (?a)-[:Knows]->(?b) }, GRAPH social { (?b)-[:Knows]->(?c) } RETURN ?a.name, ?c.name",
        // Multi-graph join: bare .prop allowed inside each GRAPH, @graph required outside
        r#"MATCH GRAPH social { (?a :Person)-[:Knows]->(?b) WHERE ?a.city == "London" },
                 GRAPH finance { (?a)-[?tx :Paid]->(?b) WHERE ?tx.amount > 100 }
           RETURN ?a, ?b, COALESCE(?a@finance.name, ?a@social.name) AS ?name, ?tx@finance.amount"#,
        // Namespaced quoted paths + AS aliases (both alias and canonical name valid)
        r#"USE "org/team/social" AS soc
           MATCH (?p :Person),
                 GRAPH "org/team/finance" AS fin { (?p)-[?tx :Paid]->(?m) }
           RETURN ?p@soc.name, ?p@"org/team/finance".tier, ?tx@fin.amount"#,
        // Direct @other enrichment without a GRAPH block
        "USE social MATCH (?p :Person) RETURN ?p, ?p@social.name, ?p@finance.tier",
        // Default graph mixed with GRAPH block
        "MATCH (?p :Person) OPTIONAL { GRAPH finance { (?p)-[:Paid]->(?m) } } RETURN ?p@default.name, ?m@finance.name",
        // Qualified fixed entities, LABELS, PROPERTIES, BM25_SCORE
        r#"MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p)-[?tx :Paid]->(?m) }
           WHERE ?tx == _e0@finance AND BM25_SCORE(?p@social, "bio_bm25", "pioneer") > 0.0
           RETURN COALESCE(Ada@finance.name, Ada@social.name) AS ?ada_name,
                  LABELS(?p@social) AS ?soc_labels,
                  PROPERTIES(?p@finance) AS ?fin_props"#,
        // GROUP BY + HAVING with qualified properties
        "MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p)-[?tx :Paid]->(?m) }
         GROUP BY ?p
         HAVING SUM(?tx@finance.amount) >= 200
         RETURN ?p, ?p@social.name AS ?name, SUM(?tx@finance.amount) AS ?total",
        // UNION ALL across independent single-graph USE branches
        r#"USE social MATCH (?p :Person) RETURN ?p, ?p.name AS ?name, "social" AS ?src
           UNION ALL
           USE finance MATCH (?p :Customer) RETURN ?p, COALESCE(?p.name, "(unnamed)") AS ?name, "finance" AS ?src"#,
        // DESCRIBE qualified standalone and pipeline
        "DESCRIBE Ada@finance",
        "MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p) } DESCRIBE LABELS PROPERTIES ?p@finance LIMIT 5",
        // Nested GRAPH inside OPTIONAL with single-graph inner WHERE
        r#"MATCH GRAPH social {
             (?a :Person)-[:Knows]->(?b :Person)
             WHERE ?a.city == "London"
             OPTIONAL {
               GRAPH finance {
                 (?a)-[?tx :Paid]->(?b)
                 WHERE ?tx.amount > 100
               }
             }
           }
           RETURN ?a, ?b, ?a@social.name, ?tx@finance.amount"#,
        // Cross-graph ETL updates (single write target = USE graph)
        r#"USE prod
           MATCH GRAPH staging { (?p :Person) WHERE ?p.verified == true },
                 GRAPH finance { (?p) WHERE ?p.tier == "gold" }
           LET ?name = COALESCE(?p@finance.name, ?p@staging.name)
           INSERT (?p :VipCustomer {name: ?name, tier: ?p@finance.tier})"#,
        r#"USE social
           MATCH (?p :Person), GRAPH finance { (?p) WHERE ?p.tier == "gold" }
           SET ?p.vip = true, ?p.balance_snapshot = ?p@finance.balance"#,
        // EXPLAIN over multi-graph query
        "EXPLAIN MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN ?p, ?p@social.name",
        // Parameterized graph names (parsed without Params)
        "USE $src MATCH (?p :Person), GRAPH $dst AS dst { (?p)-[?tx :Paid]->(?m) } RETURN ?p@$src.name, ?tx@dst.amount",
        // Same $param used twice stays single-graph
        "MATCH GRAPH $g { (?a)-[:Knows]->(?b) }, GRAPH $g { (?b)-[:Knows]->(?c) } RETURN ?a.name",
    ];

    for q in ok_queries {
        let mut vm = VarManager::new();
        let parsed = parse_query(q, &mut vm);
        assert!(
            parsed.is_ok(),
            "Expected query to parse:\n{q}\nError: {:?}",
            parsed.err()
        );
    }

    // RETURN * preserves qualified derived headers
    let mut vm_star = VarManager::new();
    let star_op = parse_query(
        r#"MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p)-[?tx :Paid]->(?m) }
           WHERE ?p@social.name == "Ada" AND LABELS(?p@social) != LABELS(?m@finance)
           RETURN *"#,
        &mut vm_star,
    )
    .expect("RETURN * multi-graph parse failed");
    if let Op::Return { projection, .. } = star_op {
        let headers: Vec<String> = projection.iter().map(|(_, v)| format!("{v}")).collect();
        assert!(
            headers.contains(&"?p@social.name".to_string()),
            "{headers:?}"
        );
        assert!(
            headers.contains(&"?.LABELS(?p@social)".to_string()),
            "{headers:?}"
        );
        assert!(
            headers.contains(&"?.LABELS(?m@finance)".to_string()),
            "{headers:?}"
        );
    } else {
        panic!("expected Op::Return");
    }

    // Valid parameterized graph names with Params bound
    let db = tucodb::Database::create_with_config(
        "param_graph_ok.db",
        tucodb::DatabaseConfig::default()
            .with_vfs(tucodb::Vfs::memory())
            .with_buffer_pool_bytes(16 * 4096)
            .with_lock_file(false),
    )
    .unwrap();
    let params = Params::new()
        .set("src", "org/team/social")
        .set("dst", "org/team/finance");
    let mut vm_p = VarManager::new();
    let op_p = parse_query_with_params(
        "USE $src MATCH (?p :Person), GRAPH $dst { (?p) } RETURN ?p@$src.name, ?p@$dst.tier",
        &mut vm_p,
        db.catalog().clone(),
        &params,
    );
    assert!(
        op_p.is_ok(),
        "Expected parameterized multi-graph query to parse: {:?}",
        op_p.err()
    );
}

#[test]
fn test_multi_graph_static_validation_errors() {
    use tucodb::Params;
    use tucodb::query::parser::parse_query_with_params;

    let error_cases = [
        // Ambiguous bare property in multi-graph RETURN / WHERE / ORDER BY / SET RHS
        (
            "MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN ?p.name",
            "Ambiguous property access",
        ),
        (
            "USE social MATCH (?p) OPTIONAL { GRAPH finance { (?p)-[:Paid]->(?m) } } RETURN ?p.name",
            "Ambiguous property access",
        ),
        (
            "USE social MATCH (?p) WHERE NOT EXISTS { GRAPH finance { (?p)-[:Paid]->(?x) } } RETURN ?p.name",
            "Ambiguous property access",
        ),
        (
            "USE social MATCH (?p :Person) RETURN ?p.name, ?p@finance.tier",
            "Ambiguous property access",
        ),
        (
            "USE social MATCH (?p), GRAPH finance { (?p) } SET ?p.x = ?p.y",
            "Ambiguous property access",
        ),
        (
            r#"MATCH GRAPH social { (?a)-[:Knows]->(?b) OPTIONAL { GRAPH finance { (?a)-[:Paid]->(?b) } } WHERE ?a.city == "London" } RETURN ?a"#,
            "Ambiguous property access",
        ),
        // Ambiguous bare LABELS / PROPERTIES / BM25_SCORE / fixed edge / DESCRIBE
        (
            "MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN LABELS(?p)",
            "Ambiguous LABELS",
        ),
        (
            "MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN PROPERTIES(?p)",
            "Ambiguous PROPERTIES",
        ),
        (
            r#"MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN BM25_SCORE(?p, "idx", "q")"#,
            "Ambiguous BM25_SCORE",
        ),
        (
            "MATCH GRAPH social { (?a)-[?e]->(?b) }, GRAPH finance { (?a) } WHERE ?e == _e0 RETURN ?a",
            "Unqualified edge ID",
        ),
        (
            "MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } DESCRIBE ?p",
            "Ambiguous DESCRIBE",
        ),
        // Graph variables (?g) rejected everywhere
        (
            "USE ?g MATCH (?p) RETURN ?p",
            "Graph variables (?g) are not supported",
        ),
        (
            "MATCH GRAPH ?g { (?p) } RETURN ?p",
            "Graph variables (?g) are not supported",
        ),
        (
            "MATCH (?p) RETURN ?p@?g.name",
            "Graph variables (?g) are not supported",
        ),
        // Edge variable spanning multiple graphs
        (
            "MATCH GRAPH social { (?a)-[?e]->(?b) }, GRAPH finance { (?a)-[?e]->(?b) } RETURN ?a",
            "cannot span multiple graphs",
        ),
        // Edge variable qualified with the wrong graph
        (
            "MATCH GRAPH social { (?a)-[:Knows]->(?b) }, GRAPH finance { (?a)-[?tx :Paid]->(?b) } RETURN ?tx@social.amount",
            "is bound in graph 'finance', not 'social'",
        ),
        // Duplicate alias bound to two different graphs
        (
            "USE social AS g MATCH GRAPH finance AS g { (?p) } RETURN ?p",
            "Duplicate graph alias 'g'",
        ),
        // Duplicate USE clause
        (
            "USE social USE finance MATCH (?p) RETURN ?p",
            "Duplicate USE",
        ),
        // Invalid @ target
        ("MATCH (?p) RETURN (1 + 2)@social", "Graph qualifier '@'"),
        // Foreign edge mutation rejected
        (
            "USE social MATCH GRAPH finance { (?a)-[?e :Paid]->(?b) } DELETE ?e",
            "Cannot modify edge ?e bound in graph 'finance' when writing to 'social'",
        ),
        (
            "USE social MATCH GRAPH finance { (?a)-[?e :Paid]->(?b) } SET ?e.x = 1",
            "Cannot modify edge ?e bound in graph 'finance' when writing to 'social'",
        ),
        // Invalid graph name path
        (
            r#"USE "../secret" MATCH (?p) RETURN ?p"#,
            "Invalid graph name",
        ),
    ];

    for (query, expected_substr) in error_cases {
        let mut vm = VarManager::new();
        let res = parse_query(query, &mut vm);
        assert!(res.is_err(), "Expected error for query:\n{query}");
        let err = res.unwrap_err();
        assert!(
            err.contains(expected_substr),
            "For query:\n{query}\nExpected error containing '{expected_substr}', got: '{err}'"
        );
    }

    // Parameterized graph name error cases (missing, non-string, invalid path, and distinct $g1/$g2
    // bound to the SAME graph still enforcing multi-graph rules statically!)
    let db = tucodb::Database::create_with_config(
        "param_graph_err.db",
        tucodb::DatabaseConfig::default()
            .with_vfs(tucodb::Vfs::memory())
            .with_buffer_pool_bytes(16 * 4096)
            .with_lock_file(false),
    )
    .unwrap();

    for (query, params, expected_substr) in [
        (
            "USE $g MATCH (?p) RETURN ?p",
            Params::new(),
            "Missing parameter '$g'",
        ),
        (
            "USE $g MATCH (?p) RETURN ?p",
            Params::new().set("g", 42_i64),
            "must be a string",
        ),
        (
            "USE $g MATCH (?p) RETURN ?p",
            Params::new().set("g", "../escape"),
            "Invalid graph name",
        ),
        (
            "MATCH GRAPH $g1 { (?p) }, GRAPH $g2 { (?p) } RETURN ?p.name",
            Params::new().set("g1", "social").set("g2", "social"),
            "Ambiguous property access",
        ),
        (
            "MATCH GRAPH $g1 { (?a)-[?e]->(?b) }, GRAPH $g2 { (?a)-[?e]->(?b) } RETURN ?a",
            Params::new().set("g1", "social").set("g2", "social"),
            "cannot span multiple graphs",
        ),
    ] {
        let mut vm = VarManager::new();
        let res = parse_query_with_params(query, &mut vm, db.catalog().clone(), &params);
        assert!(res.is_err(), "Expected error for query:\n{query}");
        let err = res.unwrap_err();
        assert!(
            err.contains(expected_substr),
            "For query:\n{query}\nExpected error containing '{expected_substr}', got: '{err}'"
        );
    }
}

#[test]
fn test_call_subquery_parsing_and_validation() {
    let valid_queries = [
        // Single-graph correlated Top-K subquery
        r#"MATCH (?p :Person)
           CALL {
             WITH ?p
             MATCH (?p)-[?tx :Paid]->(?to)
             ORDER BY ?tx.amount DESC
             RETURN ?to AS ?top_payee, ?tx.amount AS ?top_amt
             LIMIT 2
           }
           RETURN ?p, ?p.name, ?top_payee, ?top_amt"#,
        // Single-graph OPTIONAL CALL
        r#"MATCH (?p :Person)
           OPTIONAL CALL {
             WITH ?p
             MATCH (?p)-[:Knows]->(?f)
             RETURN ?f AS ?friend
           }
           RETURN ?p, ?friend"#,
        // Multi-graph correlated aggregation: outer stays single-graph `social`, so `?p.name` is valid!
        r#"USE social
           MATCH (?p :Person {city: "London"})
           CALL {
             USE finance
             WITH ?p
             MATCH (?p)-[?tx :Paid]->(?to)
             RETURN COUNT(?tx) AS ?n_tx, SUM(?tx.amount) AS ?total
           }
           RETURN ?p, ?p.name, ?n_tx, COALESCE(?total, 0) AS ?total_paid"#,
        // Leading CALL + OPTIONAL { GRAPH ... } enrichment (Example 5)
        r#"CALL {
             USE social
             CALL BM25_SEARCH("bio_bm25", "analytical pioneer", 10)
             YIELD ?object AS ?p, ?score
             RETURN ?p, ?score
           }
           OPTIONAL { GRAPH finance { (?p) } }
           RETURN ?p, ?score, ?p@social.name AS ?name, COALESCE(?p@finance.tier, "none") AS ?tier
           ORDER BY ?score DESC"#,
        // CALL containing UNION across graphs with WITH import
        r#"USE social
           MATCH (?p :Person)
           CALL {
             WITH ?p
             USE social MATCH (?p)-[:Knows]->(?nbr) RETURN ?nbr
             UNION
             USE finance MATCH (?p)-[:Paid]->(?nbr) RETURN ?nbr
           }
           RETURN ?p, ?p.name, ?nbr"#,
        // Nested CALL subqueries
        r#"USE social
           MATCH (?p :Person)
           CALL {
             USE finance
             WITH ?p
             MATCH (?p)-[:Paid]->(?to)
             CALL {
               USE hr
               WITH ?to
               MATCH (?to :Employee)
               RETURN ?to.dept AS ?dept
             }
             RETURN ?to AS ?payee, ?dept
           }
           RETURN ?p, ?p.name, ?payee, ?dept"#,
        // WITH before USE inside CALL
        r#"USE social
           MATCH (?p :Person)
           CALL {
             WITH ?p
             USE finance
             MATCH (?p)-[?tx :Paid]->(?to)
             RETURN COUNT(?tx) AS ?cnt
           }
           RETURN ?p, ?cnt"#,
        // Contextual keyword safety: WITH as label and property
        "MATCH (?p :WITH) RETURN ?p.with",
    ];

    for query in valid_queries {
        let mut vm = VarManager::new();
        let res = parse_query(query, &mut vm);
        assert!(
            res.is_ok(),
            "Expected valid CALL subquery to parse:\n{query}\nError: {:?}",
            res.err()
        );
    }

    let error_cases = [
        (
            "MATCH (?p :Person) CALL { WITH ?missing MATCH (?missing) RETURN ?missing } RETURN ?p",
            "unbound outer variable ?missing",
        ),
        (
            "MATCH (?p :Person) CALL { WITH ?p, ?p MATCH (?p) RETURN ?p } RETURN ?p",
            "Duplicate variable ?p",
        ),
        (
            "MATCH (?p :Person) CALL { WITH ?p MATCH (?p) RETURN ?p.name } RETURN ?p",
            "must have an explicit alias",
        ),
        (
            "MATCH (?p :Person) CALL { WITH ?p MATCH (?p)-[:E]->(?x) RETURN COUNT(?x) } RETURN ?p",
            "must have an explicit alias",
        ),
        (
            "MATCH (?p :Person) CALL { WITH ?p MATCH (?p) INSERT (?p :Bad) } RETURN ?p",
            "not allowed inside CALL",
        ),
        (
            "MATCH (?p :Person) CALL { WITH ?p MATCH (?p) } RETURN ?p",
            "must end with a RETURN clause",
        ),
        (
            "CALL { USE social MATCH (?p :Person) RETURN ?p } RETURN ?p.name",
            "No active graph in scope",
        ),
        (
            "CALL { USE social MATCH (?p :Person) RETURN ?p } RETURN LABELS(?p)",
            "No active graph in scope",
        ),
        (
            "USE social MATCH (?p) CALL { USE finance WITH ?p MATCH GRAPH social { (?p) }, GRAPH finance { (?p) } RETURN ?p.name AS ?n } RETURN ?p",
            "Ambiguous property access",
        ),
    ];

    for (query, expected_substr) in error_cases {
        let mut vm = VarManager::new();
        let res = parse_query(query, &mut vm);
        assert!(res.is_err(), "Expected error for query:\n{query}");
        let err = res.unwrap_err();
        assert!(
            err.contains(expected_substr),
            "For query:\n{query}\nExpected error containing '{expected_substr}', got: '{err}'"
        );
    }
}
