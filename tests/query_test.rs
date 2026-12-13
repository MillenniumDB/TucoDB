use std::sync::Arc;
use tempfile::NamedTempFile;

use hupaludb::catalog::import::{BulkImporter, ImportConfig};
use hupaludb::catalog::{GraphCatalog, Value};
use hupaludb::query::builder::PlanBuilder;
use hupaludb::query::expr::{gte, lt, val, var as expr_var};
use hupaludb::query::var::VarType;
use hupaludb::query::{
    AssignRange, BGPIter, BindingIdIter, BindingIter, DistinctHash, ExecutionContext,
    IndexNestedLoopJoin, IndexNestedLoopJoinId, IndexScan, InputVar, NodeScan, OrderBy, OutputVar,
    PropertyRequest, SingleResultBindingIter, Slice, Term, Var,
};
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
fn test_query_scan_node_labels() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog);

    let n = builder.create_var("n", VarType::Node);
    let id_iter = builder.scan_node_label(n.clone(), "Person").unwrap();
    let mut plan = builder.to_bgp(id_iter, vec![n.clone()]);
    let mut ctx = builder.create_context();

    let results = builder.execute(&mut plan, &mut ctx, &[n]).unwrap();
    assert_eq!(results.len(), 3);
}

#[test]
fn test_query_filter_properties() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let n = builder.create_var("n", VarType::Node);
    let age = builder.create_var("age", VarType::Value);
    let name = builder.create_var("name", VarType::Value);

    let id_iter = builder.scan_node_label(n.clone(), "Person").unwrap();
    let bgp = builder.to_bgp(id_iter, vec![n.clone()]);

    let with_props = builder.assign_properties(
        bgp,
        vec![
            PropertyRequest::new(n.clone(), "age", age.clone()),
            PropertyRequest::new(n.clone(), "name", name.clone()),
        ],
    );

    // Filter: age >= 50
    let filtered = builder.filter(with_props, vec![gte(expr_var(age.clone()), val(50i64))]);

    let mut plan = filtered;
    let mut ctx = builder.create_context();

    let results = builder
        .execute(&mut plan, &mut ctx, &[n, age, name.clone()])
        .unwrap();

    assert_eq!(results.len(), 2);
    let names: Vec<String> = results
        .iter()
        .map(|row| match &row[2] {
            Value::String(s) => s.to_string(),
            _ => panic!("Expected string name"),
        })
        .collect();

    assert!(names.contains(&"John Senior".to_string()));
    assert!(names.contains(&"Jane Doe".to_string()));
    assert!(!names.contains(&"John Doe".to_string()));
}

#[test]
fn test_query_single_hop_edge() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let husband = builder.create_var("husband", VarType::Node);
    let wife = builder.create_var("wife", VarType::Node);
    let edge = builder.create_var("e", VarType::Edge);
    let date = builder.create_var("date", VarType::Value);
    let valid = builder.create_var("valid", VarType::Value);

    let id_iter = builder
        .scan_edge(
            husband.clone(),
            false,
            "Married",
            wife.clone(),
            false,
            Some(edge.clone()),
        )
        .unwrap();

    let bgp = builder.to_bgp(id_iter, vec![husband.clone(), wife.clone(), edge.clone()]);

    let with_props = builder.assign_properties(
        bgp,
        vec![
            PropertyRequest::new(edge.clone(), "date", date.clone()),
            PropertyRequest::new(edge.clone(), "valid", valid.clone()),
        ],
    );

    let mut plan = with_props;
    let mut ctx = builder.create_context();

    let results = builder
        .execute(&mut plan, &mut ctx, &[husband, wife, date, valid])
        .unwrap();

    assert_eq!(results.len(), 1);
    let row = &results[0];
    assert_eq!(row[2], Value::from("2020-01-01"));
    assert_eq!(row[3], Value::Bool(true));
}

#[test]
fn test_query_index_nested_loop_join() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let parent = builder.create_var("parent", VarType::Node);
    let child = builder.create_var("child", VarType::Node);
    let parent_name = builder.create_var("p_name", VarType::Value);
    let child_name = builder.create_var("c_name", VarType::Value);

    // Left: Scan all Persons as parents
    let lhs = builder.scan_node_label(parent.clone(), "Person").unwrap();

    // Right: For that bound parent, find their child via :Father edge
    let rhs = builder
        .scan_edge(
            parent.clone(),
            true, // bound from lhs
            "Father",
            child.clone(),
            false, // unbound output
            None,
        )
        .unwrap();

    let joined = builder.join(lhs, rhs);
    let bgp = builder.to_bgp(joined, vec![parent.clone(), child.clone()]);

    let with_props = builder.assign_properties(
        bgp,
        vec![
            PropertyRequest::new(parent.clone(), "name", parent_name.clone()),
            PropertyRequest::new(child.clone(), "name", child_name.clone()),
        ],
    );

    let mut plan = with_props;
    let mut ctx = builder.create_context();

    let results = builder
        .execute(&mut plan, &mut ctx, &[parent_name, child_name])
        .unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0][0], Value::from("John Senior"));
    assert_eq!(results[0][1], Value::from("John Doe"));
}

#[test]
fn test_query_triangle_marriage_and_parentage() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let husband = builder.create_var("h", VarType::Node);
    let wife = builder.create_var("w", VarType::Node);
    let child = builder.create_var("c", VarType::Node);

    // 1. (?h)-[:Married]->(?w)
    let scan1 = builder
        .scan_edge(husband.clone(), false, "Married", wife.clone(), false, None)
        .unwrap();

    // 2. (?h)-[:Father]->(?c)
    let scan2 = builder
        .scan_edge(husband.clone(), true, "Father", child.clone(), false, None)
        .unwrap();

    // 3. (?w)-[:Mother]->(?c)
    let scan3 = builder
        .scan_edge(wife.clone(), true, "Mother", child.clone(), true, None)
        .unwrap();

    let join1 = builder.join(scan1, scan2);
    let join2 = builder.join(join1, scan3);

    let bgp = builder.to_bgp(join2, vec![husband.clone(), wife.clone(), child.clone()]);
    let mut plan = bgp;
    let mut ctx = builder.create_context();

    let results = builder
        .execute(&mut plan, &mut ctx, &[husband, wife, child])
        .unwrap();

    assert_eq!(results.len(), 1);
    // N2 is father, N3 is mother, N1 is child
    let h_name = catalog
        .get_node_name(match results[0][0] {
            Value::Node(n) => n,
            _ => panic!(),
        })
        .unwrap();
    let w_name = catalog
        .get_node_name(match results[0][1] {
            Value::Node(n) => n,
            _ => panic!(),
        })
        .unwrap();
    let c_name = catalog
        .get_node_name(match results[0][2] {
            Value::Node(n) => n,
            _ => panic!(),
        })
        .unwrap();

    assert_eq!(h_name, Some(Value::from("N2")));
    assert_eq!(w_name, Some(Value::from("N3")));
    assert_eq!(c_name, Some(Value::from("N1")));
}

#[test]
fn test_query_order_by_and_slice() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let n = builder.create_var("n", VarType::Node);
    let age = builder.create_var("age", VarType::Value);

    let id_iter = builder.scan_node_label(n.clone(), "Person").unwrap();
    let bgp = builder.to_bgp(id_iter, vec![n.clone()]);
    let with_props = builder.assign_properties(
        bgp,
        vec![PropertyRequest::new(n.clone(), "age", age.clone())],
    );

    // Order by age DESC (false = descending)
    let ordered = builder.order_by(with_props, vec![(age.clone(), false)]);

    // Limit 2, Offset 1 -> should return the second highest age (50) and then the third (10)
    let sliced = builder.slice(ordered, 1, 2);

    let mut plan = sliced;
    let mut ctx = builder.create_context();

    let results = builder.execute(&mut plan, &mut ctx, &[n, age]).unwrap();

    assert_eq!(results.len(), 2);
    assert_eq!(results[0][1], Value::Int(50));
    assert_eq!(results[1][1], Value::Int(10));
}

#[test]
fn test_query_distinct() {
    let (catalog, _guard) = setup_db();
    let mut builder = PlanBuilder::new(catalog.clone());

    let n = builder.create_var("n", VarType::Node);
    let age = builder.create_var("age", VarType::Value);

    let id_iter = builder.scan_node_label(n.clone(), "Person").unwrap();
    let bgp = builder.to_bgp(id_iter, vec![n.clone()]);
    let with_props = builder.assign_properties(
        bgp,
        vec![PropertyRequest::new(n.clone(), "age", age.clone())],
    );

    // Filter persons with age < 100
    let filtered = builder.filter(with_props, vec![lt(expr_var(age.clone()), val(100i64))]);

    // Distinct on age
    let distinct = builder.distinct(filtered, vec![age.clone()]);

    let mut plan = distinct;
    let mut ctx = builder.create_context();

    let results = builder.execute(&mut plan, &mut ctx, &[age]).unwrap();
    assert_eq!(results.len(), 3);
}

#[test]
fn test_direct_index_scan_inside_bgp_iter() {
    let (catalog, _guard) = setup_db();

    // 1. Resolve label ID for "Person"
    let label_id = catalog.get_label_id("Person");
    assert!(label_id.is_valid());

    // 2. Define variable ?person (Node ID: 6 bytes in binding_id at offset 0)
    let person_var = Var::new(0, "person", VarType::Node, 0);

    // 3. Construct IndexScan<10> on catalog.label_node
    // Record<10> = [Label(4) + Node(6)]
    let ranges: Vec<Box<dyn AssignRange<10>>> = vec![
        Box::new(Term::<10, 4>::new(label_id.to_4_bytes(), 0)),
        Box::new(OutputVar::<10, 6>::new(person_var.binding_id_pos, 4)),
    ];
    let scan = IndexScan::new(catalog.label_node.clone(), ranges);

    // 4. Wrap IndexScan inside BGPIter
    let mut bgp = BGPIter::new(Box::new(scan), vec![person_var.clone()]);

    // 5. Initialize ExecutionContext:
    // binding_id: 6 bytes for ?person
    // binding: 1 slot for ?person Value
    let mut ctx = ExecutionContext::new(catalog.clone(), 6, 1);

    // 6. Begin iteration
    bgp.begin(&mut ctx).unwrap();

    let mut found_names = Vec::new();

    // 7. Step through BGPIter -> calls IndexScan::next -> writes binding_id -> BGPIter writes binding
    while bgp.next(&mut ctx).unwrap() {
        let val = ctx.binding.get(&person_var).clone();
        if let Value::Node(node_id) = val {
            let name_val = catalog.get_node_name(node_id).unwrap().unwrap();
            if let Value::String(name) = name_val {
                found_names.push(name.to_string());
            }
        } else {
            panic!("Expected Value::Node, got {:?}", val);
        }
    }

    assert_eq!(found_names.len(), 3);
    assert_eq!(found_names, vec!["N1", "N2", "N3"]);

    // 8. Test calling begin() again: should rewind IndexScan and allow re-iterating all 3 nodes
    bgp.begin(&mut ctx).unwrap();
    let mut re_scanned = 0;
    while bgp.next(&mut ctx).unwrap() {
        assert!(matches!(ctx.binding.get(&person_var), Value::Node(_)));
        re_scanned += 1;
    }
    assert_eq!(re_scanned, 3);

    // 9. Test assign_nulls()
    bgp.assign_nulls(&mut ctx);
    assert_eq!(*ctx.binding.get(&person_var), Value::Null);
}

#[test]
fn test_multi_var_index_scan_inside_bgp_iter() {
    let (catalog, _guard) = setup_db();

    // Scan edge label "Married" using label_from_to_edge (B+Tree<22>)
    // Record<22> = [Label(4), From(6), To(6), Edge(6)]
    let label_id = catalog.get_label_id("Married");
    assert!(label_id.is_valid());

    // 3 variables: from (0..6), to (6..12), edge (12..18)
    let from_var = Var::new(0, "from", VarType::Node, 0);
    let to_var = Var::new(1, "to", VarType::Node, 6);
    let edge_var = Var::new(2, "edge", VarType::Edge, 12);

    let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
        Box::new(Term::<22, 4>::new(label_id.to_4_bytes(), 0)),
        Box::new(OutputVar::<22, 6>::new(from_var.binding_id_pos, 4)),
        Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)),
        Box::new(OutputVar::<22, 6>::new(edge_var.binding_id_pos, 16)),
    ];
    let scan = IndexScan::new(catalog.label_from_to_edge.clone(), ranges);

    let mut bgp = BGPIter::new(
        Box::new(scan),
        vec![from_var.clone(), to_var.clone(), edge_var.clone()],
    );

    let mut ctx = ExecutionContext::new(catalog.clone(), 18, 3);

    bgp.begin(&mut ctx).unwrap();

    let mut count = 0;
    while bgp.next(&mut ctx).unwrap() {
        count += 1;
        let from_val = ctx.binding.get(&from_var).clone();
        let to_val = ctx.binding.get(&to_var).clone();
        let edge_val = ctx.binding.get(&edge_var).clone();

        match (from_val, to_val, edge_val) {
            (Value::Node(from_id), Value::Node(to_id), Value::Edge(e_id)) => {
                let from_name = catalog.get_node_name(from_id).unwrap().unwrap();
                let to_name = catalog.get_node_name(to_id).unwrap().unwrap();
                assert_eq!(from_name, Value::String("N2".into()));
                assert_eq!(to_name, Value::String("N3".into()));
                assert_eq!(e_id.id, 0);
            }
            other => panic!("Unexpected tuple: {:?}", other),
        }
    }

    assert_eq!(count, 1);
}

fn setup_inline_db(input: &str) -> (Arc<GraphCatalog>, NamedTempFile) {
    let db_temp = NamedTempFile::new().unwrap();
    let db_path = db_temp.path().to_path_buf();

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(input, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    (Arc::new(catalog), db_temp)
}

#[test]
fn test_begin_restarts_binding_id_iters_with_context_input() {
    let graph = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Knows
N2->N1 :Knows
N3->N1 :Knows
"#;
    let (catalog, _guard) = setup_inline_db(graph);
    let knows_id = catalog.get_label_id("Knows");
    assert!(knows_id.is_valid());

    let n1 = catalog.get_node("N1").unwrap().unwrap();
    let n2 = catalog.get_node("N2").unwrap().unwrap();
    let n3 = catalog.get_node("N3").unwrap().unwrap();

    // 1. IndexScan with InputVar: restarting begin() with different from_var inputs in ctx
    let from_var = Var::new(0, "from", VarType::Node, 0);
    let to_var = Var::new(1, "to", VarType::Node, 6);
    let edge_var = Var::new(2, "edge", VarType::Edge, 12);

    // label_from_to_edge: [Label(4), From(6), To(6), Edge(6)]
    let ranges: Vec<Box<dyn AssignRange<22>>> = vec![
        Box::new(Term::<22, 4>::new(knows_id.to_4_bytes(), 0)),
        Box::new(InputVar::<22, 6>::new(from_var.binding_id_pos, 4)),
        Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)),
        Box::new(OutputVar::<22, 6>::new(edge_var.binding_id_pos, 16)),
    ];
    let mut scan = IndexScan::new(catalog.label_from_to_edge.clone(), ranges);
    let mut ctx = ExecutionContext::new(catalog.clone(), 18, 3);

    // First begin: from = N2 -> should reach N1 and N3
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n2.to_6_bytes());
    scan.begin(&mut ctx).unwrap();
    let mut targets_from_n2 = Vec::new();
    while scan.next(&mut ctx).unwrap() {
        targets_from_n2.push(ctx.binding_id.read6(to_var.binding_id_pos));
    }
    targets_from_n2.sort();
    assert_eq!(targets_from_n2, vec![n1.id, n3.id]);

    // Second begin with new input: from = N3 -> should reach only N1
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n3.to_6_bytes());
    scan.begin(&mut ctx).unwrap();
    let mut targets_from_n3 = Vec::new();
    while scan.next(&mut ctx).unwrap() {
        targets_from_n3.push(ctx.binding_id.read6(to_var.binding_id_pos));
    }
    assert_eq!(targets_from_n3, vec![n1.id]);

    // Third begin with input having no outgoing edges: from = N1 -> empty
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n1.to_6_bytes());
    scan.begin(&mut ctx).unwrap();
    assert!(!scan.next(&mut ctx).unwrap());

    // 2. NodeScan with assigned = true: restarting begin() checks new bound node ID
    let mut node_check = NodeScan::new(catalog.node_name.clone(), from_var.clone(), true);
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n2.to_6_bytes());
    node_check.begin(&mut ctx).unwrap();
    assert!(node_check.next(&mut ctx).unwrap());
    assert!(!node_check.next(&mut ctx).unwrap());

    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &[0xFF; 6]);
    node_check.begin(&mut ctx).unwrap();
    assert!(!node_check.next(&mut ctx).unwrap());

    // 3. IndexNestedLoopJoinId: calling begin() twice replays all joined pairs
    let person_id = catalog.get_label_id("Person");
    let lhs = Box::new(IndexScan::new(
        catalog.label_node.clone(),
        vec![
            Box::new(Term::<10, 4>::new(person_id.to_4_bytes(), 0)),
            Box::new(OutputVar::<10, 6>::new(from_var.binding_id_pos, 4)),
        ],
    ));
    let rhs = Box::new(IndexScan::new(
        catalog.label_from_to_edge.clone(),
        vec![
            Box::new(Term::<22, 4>::new(knows_id.to_4_bytes(), 0)),
            Box::new(InputVar::<22, 6>::new(from_var.binding_id_pos, 4)),
            Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)),
            Box::new(OutputVar::<22, 6>::new(edge_var.binding_id_pos, 16)),
        ],
    ));
    let mut join_id = IndexNestedLoopJoinId::new(lhs, rhs);

    for _ in 0..2 {
        join_id.begin(&mut ctx).unwrap();
        let mut pairs = Vec::new();
        while join_id.next(&mut ctx).unwrap() {
            pairs.push((
                ctx.binding_id.read6(from_var.binding_id_pos),
                ctx.binding_id.read6(to_var.binding_id_pos),
            ));
        }
        pairs.sort();
        assert_eq!(pairs, vec![(n2.id, n1.id), (n2.id, n3.id), (n3.id, n1.id)]);
    }
}

#[test]
fn test_begin_restarts_binding_iters_with_context_input() {
    let graph = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Knows
N2->N1 :Knows
N3->N1 :Knows
"#;
    let (catalog, _guard) = setup_inline_db(graph);
    let person_id = catalog.get_label_id("Person");
    let knows_id = catalog.get_label_id("Knows");

    let n1 = catalog.get_node("N1").unwrap().unwrap();
    let n2 = catalog.get_node("N2").unwrap().unwrap();
    let n3 = catalog.get_node("N3").unwrap().unwrap();

    let from_var = Var::new(0, "from", VarType::Node, 0);
    let to_var = Var::new(1, "to", VarType::Node, 6);
    let edge_var = Var::new(2, "edge", VarType::Edge, 12);
    let to_age_var = Var::new(3, "to_age", VarType::Value, 18);

    // 1. OrderBy over input-dependent child: begin() re-evaluates child for new ctx input
    let rhs_scan = IndexScan::new(
        catalog.label_from_to_edge.clone(),
        vec![
            Box::new(Term::<22, 4>::new(knows_id.to_4_bytes(), 0)),
            Box::new(InputVar::<22, 6>::new(from_var.binding_id_pos, 4)),
            Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)),
            Box::new(OutputVar::<22, 6>::new(edge_var.binding_id_pos, 16)),
        ],
    );
    let rhs_bgp = BGPIter::new(Box::new(rhs_scan), vec![to_var.clone()]);
    let rhs_props = hupaludb::query::AssignProperties::new(
        Box::new(rhs_bgp),
        vec![PropertyRequest::new(
            to_var.clone(),
            "age",
            to_age_var.clone(),
        )],
    );
    let mut ordered = OrderBy::new(Box::new(rhs_props), vec![(to_age_var.clone(), false)]);
    let mut ctx = ExecutionContext::new(catalog.clone(), 27, 4);

    // First begin with from = N2 -> ages [50, 10]
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n2.to_6_bytes());
    ordered.begin(&mut ctx).unwrap();
    let mut ages = Vec::new();
    while ordered.next(&mut ctx).unwrap() {
        ages.push(ctx.binding.get(&to_age_var).clone());
    }
    assert_eq!(ages, vec![Value::Int(50), Value::Int(10)]);

    // Second begin with from = N3 -> ages [10]
    ctx.binding_id
        .write_bytes::<6>(from_var.binding_id_pos, &n3.to_6_bytes());
    ordered.begin(&mut ctx).unwrap();
    let mut ages = Vec::new();
    while ordered.next(&mut ctx).unwrap() {
        ages.push(ctx.binding.get(&to_age_var).clone());
    }
    assert_eq!(ages, vec![Value::Int(10)]);

    // 2. IndexNestedLoopJoin (BindingIter level): lhs advances before rhs.begin(ctx),
    // and calling begin() twice replays all joined rows.
    let lhs_bgp = Box::new(BGPIter::new(
        Box::new(IndexScan::new(
            catalog.label_node.clone(),
            vec![
                Box::new(Term::<10, 4>::new(person_id.to_4_bytes(), 0)),
                Box::new(OutputVar::<10, 6>::new(from_var.binding_id_pos, 4)),
            ],
        )),
        vec![from_var.clone()],
    ));
    let rhs_bgp_join = Box::new(BGPIter::new(
        Box::new(IndexScan::new(
            catalog.label_from_to_edge.clone(),
            vec![
                Box::new(Term::<22, 4>::new(knows_id.to_4_bytes(), 0)),
                Box::new(InputVar::<22, 6>::new(from_var.binding_id_pos, 4)),
                Box::new(OutputVar::<22, 6>::new(to_var.binding_id_pos, 10)),
                Box::new(OutputVar::<22, 6>::new(edge_var.binding_id_pos, 16)),
            ],
        )),
        vec![to_var.clone()],
    ));
    let mut join_iter = IndexNestedLoopJoin::new(lhs_bgp, rhs_bgp_join);

    for _ in 0..2 {
        join_iter.begin(&mut ctx).unwrap();
        let mut pairs = Vec::new();
        while join_iter.next(&mut ctx).unwrap() {
            let f = match ctx.binding.get(&from_var) {
                Value::Node(id) => id.id,
                other => panic!("Expected Node, got {:?}", other),
            };
            let t = match ctx.binding.get(&to_var) {
                Value::Node(id) => id.id,
                other => panic!("Expected Node, got {:?}", other),
            };
            pairs.push((f, t));
        }
        pairs.sort();
        assert_eq!(pairs, vec![(n2.id, n1.id), (n2.id, n3.id), (n3.id, n1.id)]);
    }

    // 3. Slice & DistinctHash & SingleResultBindingIter all restart cleanly on begin()
    let person_scan = Box::new(BGPIter::new(
        Box::new(IndexScan::new(
            catalog.label_node.clone(),
            vec![
                Box::new(Term::<10, 4>::new(person_id.to_4_bytes(), 0)),
                Box::new(OutputVar::<10, 6>::new(from_var.binding_id_pos, 4)),
            ],
        )),
        vec![from_var.clone()],
    ));
    let distinct = Box::new(DistinctHash::new(person_scan, vec![from_var.clone()]));
    let mut sliced = Slice::new(distinct, 1, 2);

    for _ in 0..2 {
        sliced.begin(&mut ctx).unwrap();
        let mut count = 0;
        while sliced.next(&mut ctx).unwrap() {
            count += 1;
        }
        assert_eq!(count, 2);
    }

    let mut single = SingleResultBindingIter::new();
    for _ in 0..2 {
        single.begin(&mut ctx).unwrap();
        assert!(single.next(&mut ctx).unwrap());
        assert!(!single.next(&mut ctx).unwrap());
    }
}
