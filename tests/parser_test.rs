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
