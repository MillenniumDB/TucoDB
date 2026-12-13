use std::sync::Arc;
use tempfile::NamedTempFile;

use hupaludb::catalog::import::{BulkImporter, ImportConfig};
use hupaludb::catalog::{GraphCatalog, Value};
use hupaludb::query::logical::{Op, OpBasicGraphPattern, log_gte, log_prop, log_val, log_var};
use hupaludb::query::optimizer::Optimizer;
use hupaludb::query::var::{VarManager, VarType};
use hupaludb::storage::buffer_manager::BufferManager;

const SAMPLE_GRAPH: &str = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Married date:"2020-01-01" valid:true
N2->N1 :Father
N3->N1 :Mother
"#;

fn setup_db() -> (Arc<GraphCatalog>, NamedTempFile) {
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(SAMPLE_GRAPH, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    (Arc::new(catalog), db_temp)
}

#[test]
fn test_optimizer_simple_bgp_scan() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let person = var_mgr.create_var("person", VarType::Node);

    // Logical Plan: MATCH (person:Person)
    let mut bgp = OpBasicGraphPattern::new();
    bgp.add_node_label(person.clone(), "Person");

    let op = Op::bgp(bgp);

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).unwrap();

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut found_names = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        if let Value::Node(nid) = ctx.binding.get(&person) {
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
fn test_optimizer_edge_join() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let husband = var_mgr.create_var("husband", VarType::Node);
    let wife = var_mgr.create_var("wife", VarType::Node);
    let edge = var_mgr.create_var("edge", VarType::Edge);

    // Logical Plan:
    // MATCH (husband:Person)-[edge:Married]->(wife:Person)
    let mut bgp = OpBasicGraphPattern::new();
    bgp.add_node_label(husband.clone(), "Person");
    bgp.add_node_label(wife.clone(), "Person");
    bgp.add_edge(husband.clone(), wife.clone(), "Married", edge.clone());

    let op = Op::bgp(bgp);

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).unwrap();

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
fn test_optimizer_where_filter_and_lazy_properties() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let n = var_mgr.create_var("n", VarType::Node);

    // Logical Plan:
    // MATCH (n:Person)
    // WHERE n.age >= 50
    let mut bgp = OpBasicGraphPattern::new();
    bgp.add_node_label(n.clone(), "Person");

    let op = Op::bgp(bgp).r#where(log_gte(log_prop(n.clone(), "age"), log_val(50i64)));

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).unwrap();

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut matching_names = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        if let Value::Node(nid) = ctx.binding.get(&n) {
            let name_val = catalog.get_node_name(*nid).unwrap().unwrap();
            matching_names.push(name_val);
        }
    }

    // Ages: N1 = 10, N2 = 60, N3 = 50. So N2 and N3 match!
    assert_eq!(matching_names.len(), 2);
    assert!(matching_names.contains(&Value::String("N2".into())));
    assert!(matching_names.contains(&Value::String("N3".into())));
    assert!(!matching_names.contains(&Value::String("N1".into())));
}

#[test]
fn test_optimizer_order_by_and_return_slice() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let n = var_mgr.create_var("n", VarType::Node);
    let age = var_mgr.create_var("age", VarType::Value);

    // Logical Plan:
    // MATCH (n:Person)
    // ORDER BY n.age DESC
    // RETURN n, n.age AS age
    // LIMIT 2
    let mut bgp = OpBasicGraphPattern::new();
    bgp.add_node_label(n.clone(), "Person");

    let op = Op::bgp(bgp)
        .order_by(vec![(log_prop(n.clone(), "age"), false)]) // DESC
        .r#return(
            vec![
                (log_var(n.clone()), n.clone()),
                (log_prop(n.clone(), "age"), age.clone()),
            ],
            false,
            Some(2),
            Some(0),
        );

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).unwrap();

    let mut ctx = optimizer.create_context();
    physical_plan.begin(&mut ctx).unwrap();

    let mut returned_ages = Vec::new();
    while physical_plan.next(&mut ctx).unwrap() {
        returned_ages.push(ctx.binding.get(&age).clone());
    }

    // Ages ordered DESC: 60 (N2), then 50 (N3). Limit 2 truncates before 10 (N1).
    assert_eq!(returned_ages.len(), 2);
    assert_eq!(returned_ages[0], Value::Int(60));
    assert_eq!(returned_ages[1], Value::Int(50));
}

#[test]
fn test_optimizer_triangle_join() {
    let (catalog, _guard) = setup_db();
    let mut var_mgr = VarManager::new();

    let h = var_mgr.create_var("h", VarType::Node);
    let w = var_mgr.create_var("w", VarType::Node);
    let c = var_mgr.create_var("c", VarType::Node);

    let e_m = var_mgr.create_var("e_m", VarType::Edge);
    let e_f = var_mgr.create_var("e_f", VarType::Edge);
    let e_mo = var_mgr.create_var("e_mo", VarType::Edge);

    // Triangle join:
    // (h)-[e_m:Married]->(w)
    // (h)-[e_f:Father]->(c)
    // (w)-[e_mo:Mother]->(c)
    let mut bgp = OpBasicGraphPattern::new();
    bgp.add_edge(h.clone(), w.clone(), "Married", e_m);
    bgp.add_edge(h.clone(), c.clone(), "Father", e_f);
    bgp.add_edge(w.clone(), c.clone(), "Mother", e_mo);

    let op = Op::bgp(bgp);

    let mut optimizer = Optimizer::new(catalog.clone(), var_mgr);
    let mut physical_plan = optimizer.optimize(&op).unwrap();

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
