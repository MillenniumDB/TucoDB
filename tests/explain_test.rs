use std::process::Command;
use std::sync::Arc;
use tempfile::TempDir;

use tucodb::catalog::GraphCatalog;
use tucodb::catalog::import::{BulkImporter, ImportConfig};
use tucodb::query::explain::{PlanNode, explain_query};
use tucodb::query::logical::op::Op;
use tucodb::query::parse_query;
use tucodb::query::var::VarManager;
use tucodb::storage::buffer_manager::BufferManager;

const TEST_GRAPH: &str = r#"
N1 :Person age:10 name:"John Doe"
N2 :Person age:60 name:"John Senior"
N3 :Person age:50 name:"Jane Doe"
N2->N3 :Married date:"2020-01-01" valid:true
N2->N1 :Father
N3->N1 :Mother
"#;

fn setup_db() -> (Arc<GraphCatalog>, TempDir) {
    let graph_dir = TempDir::new().unwrap();
    let db_path = graph_dir.path().join("explain.db");

    let mut importer = BulkImporter::new(ImportConfig::default()).unwrap();
    importer.import_from_str(TEST_GRAPH, &db_path).unwrap();

    let bm = BufferManager::with_page_count(100).unwrap();
    let gid = bm.register_graph(&db_path).unwrap();
    let catalog = GraphCatalog::open(bm, gid).unwrap();

    (Arc::new(catalog), graph_dir)
}

fn find_node<'a>(root: &'a PlanNode, name: &str) -> Option<&'a PlanNode> {
    if root.name == name {
        return Some(root);
    }
    for child in &root.children {
        if let Some(found) = find_node(child, name) {
            return Some(found);
        }
    }
    None
}

fn assert_no_stats(node: &PlanNode) {
    assert!(
        node.stats.is_none(),
        "Expected no runtime stats for EXPLAIN node '{}'",
        node.name
    );
    for child in &node.children {
        assert_no_stats(child);
    }
}

fn assert_all_have_stats(node: &PlanNode) {
    assert!(
        node.stats.is_some(),
        "Expected runtime stats for EXPLAIN ANALYZE node '{}'",
        node.name
    );
    for child in &node.children {
        assert_all_have_stats(child);
    }
}

#[test]
fn test_parse_explain_and_explain_analyze() {
    let mut vm = VarManager::new();
    let op = parse_query("EXPLAIN MATCH (?p :Person) RETURN ?p", &mut vm).unwrap();
    match op {
        Op::Explain { op: inner, analyze } => {
            assert!(!analyze);
            assert!(matches!(*inner, Op::Return { .. }));
        }
        other => panic!("Expected Op::Explain, got {:?}", other),
    }

    let mut vm2 = VarManager::new();
    let op2 = parse_query("explain analyze match (?p :Person) return ?p;", &mut vm2).unwrap();
    match op2 {
        Op::Explain { op: inner, analyze } => {
            assert!(analyze);
            assert!(matches!(*inner, Op::Return { .. }));
        }
        other => panic!("Expected Op::Explain, got {:?}", other),
    }

    // Invalid EXPLAIN forms
    let mut vm3 = VarManager::new();
    assert!(parse_query("EXPLAIN", &mut vm3).is_err());
    assert!(parse_query("EXPLAIN ANALYZE", &mut vm3).is_err());
    assert!(parse_query("EXPLAIN EXPLAIN MATCH (?p) RETURN ?p", &mut vm3).is_err());
    assert!(parse_query("ANALYZE MATCH (?p) RETURN ?p", &mut vm3).is_err());
}

#[test]
fn test_explain_does_not_execute_plan() {
    let (catalog, _guard) = setup_db();
    let bm_before = catalog.buffer_manager.stats();

    let report = explain_query(
        catalog.clone(),
        "EXPLAIN MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p, ?p.age",
    )
    .unwrap();

    let bm_after = catalog.buffer_manager.stats();

    assert!(!report.analyze);
    assert!(report.execution_time.is_none());
    assert!(report.result_rows.is_none());
    assert!(report.buffer_pool_exec.is_none());
    assert_no_stats(&report.physical_plan);

    // No B+Tree pages should have been accessed since the plan was not executed.
    assert_eq!(bm_before, bm_after);

    let rendered = report.to_string();
    assert!(rendered.contains("=== Logical Plan ==="));
    assert!(rendered.contains("=== Physical Plan ==="));
    assert!(rendered.contains("Filter("));
    assert!(rendered.contains("AssignProperties("));
    assert!(rendered.contains("key_value_node"));
    assert!(rendered.contains("est_rows="));
    assert!(rendered.contains("(Plan not executed)"));
}

#[test]
fn test_explain_analyze_simple_scan_counters() {
    let (catalog, _guard) = setup_db();

    let report = explain_query(catalog, "EXPLAIN ANALYZE MATCH (?p :Person) RETURN ?p").unwrap();

    assert!(report.analyze);
    assert_eq!(report.result_rows, Some(3));
    assert!(report.execution_time.is_some());
    assert!(report.buffer_pool_exec.is_some());
    assert_all_have_stats(&report.physical_plan);

    let bgp = find_node(&report.physical_plan, "BGPIter").expect("BGPIter must exist");
    let bgp_stats = bgp.stats.unwrap();
    assert_eq!(bgp_stats.begin_calls, 1);
    assert_eq!(bgp_stats.results, 3);
    assert_eq!(bgp_stats.next_calls, 4);

    let scan = find_node(&report.physical_plan, "IndexScan").expect("IndexScan must exist");
    let scan_stats = scan.stats.unwrap();
    assert_eq!(scan_stats.begin_calls, 1);
    assert_eq!(scan_stats.results, 3);
    assert_eq!(scan_stats.next_calls, 4);
    assert!(scan.estimate.is_some());

    let rendered = report.to_string();
    assert!(rendered.contains("=== Physical Plan (Analyzed) ==="));
    assert!(rendered.contains("=== Execution Summary ==="));
    assert!(rendered.contains("Rows returned:        3"));
    assert!(rendered.contains("Parser time:"));
    assert!(rendered.contains("Optimizer time:"));
    assert!(rendered.contains("Execution time:"));
    assert!(rendered.contains("Buffer pool (exec):"));
}

#[test]
fn test_explain_analyze_full_pipeline_operators() {
    let (catalog, _guard) = setup_db();

    let report = explain_query(
        catalog,
        "EXPLAIN ANALYZE MATCH (?p :Person) WHERE ?p.age != 10 ORDER BY ?p.age DESC RETURN DISTINCT ?p, ?p.age + 1 AS ?next_age LIMIT 1",
    )
    .unwrap();

    assert!(report.analyze);
    assert_eq!(report.result_rows, Some(1));
    assert_all_have_stats(&report.physical_plan);

    let slice = find_node(&report.physical_plan, "Slice").unwrap();
    assert_eq!(slice.stats.unwrap().results, 1);
    assert_eq!(slice.stats.unwrap().begin_calls, 1);
    assert_eq!(slice.stats.unwrap().next_calls, 2);

    let distinct = find_node(&report.physical_plan, "DistinctHash").unwrap();
    assert_eq!(distinct.stats.unwrap().results, 1);

    let order_by = find_node(&report.physical_plan, "OrderBy").unwrap();
    assert_eq!(order_by.stats.unwrap().results, 1);
    assert_eq!(order_by.stats.unwrap().begin_calls, 1);

    let filter = find_node(&report.physical_plan, "Filter").unwrap();
    assert_eq!(filter.stats.unwrap().results, 2);

    let assign_props = find_node(&report.physical_plan, "AssignProperties").unwrap();
    assert_eq!(assign_props.stats.unwrap().results, 3);

    let rendered = report.to_string();
    assert!(rendered.contains("selectivity=66.7%"));
    assert!(rendered.contains("materialized=2"));
    assert!(rendered.contains("lookups=3"));
    assert!(rendered.contains("unique=100.0%"));
}

#[test]
fn test_explain_analyze_join_begin_calls() {
    let (catalog, _guard) = setup_db();

    // Triangle query selects LeapfrogJoin (WCOJ)
    let report = explain_query(
        catalog.clone(),
        "EXPLAIN ANALYZE MATCH (?h :Person)-[:Married]->(?w :Person), (?h)-[:Father]->(?c :Person), (?w)-[:Mother]->(?c) RETURN ?h, ?w, ?c",
    )
    .unwrap();

    assert!(report.analyze);
    assert_eq!(report.result_rows, Some(1));
    assert_all_have_stats(&report.physical_plan);
    assert!(
        find_node(&report.physical_plan, "LeapfrogJoin").is_some(),
        "Expected LeapfrogJoin for triangle query"
    );

    // Range-predicate join falls back to GreedyOptimizer IndexNestedLoopJoinId
    let inlj_report = explain_query(
        catalog,
        "EXPLAIN ANALYZE MATCH (?h :Person)-[:Married]->(?w :Person) WHERE ?h.age >= 50 RETURN ?h, ?w",
    )
    .unwrap();
    assert!(inlj_report.analyze);
    assert_eq!(inlj_report.result_rows, Some(1));
    assert_all_have_stats(&inlj_report.physical_plan);

    let join = find_node(&inlj_report.physical_plan, "IndexNestedLoopJoinId")
        .expect("Expected IndexNestedLoopJoinId in range-predicate join");
    assert_eq!(join.children.len(), 2);

    let lhs_results = join.children[0].stats.unwrap().results;
    let rhs_begins = join.children[1].stats.unwrap().begin_calls;
    assert_eq!(
        rhs_begins, lhs_results,
        "RHS begin_calls must match LHS intermediate results in IndexNestedLoopJoinId"
    );
}

#[test]
fn test_explain_analyze_disjoint_property_and_empty_plans() {
    let (catalog, _guard) = setup_db();

    // Disjoint node scan
    let disjoint = explain_query(catalog.clone(), "EXPLAIN ANALYZE MATCH (?x) RETURN ?x").unwrap();
    assert_eq!(disjoint.result_rows, Some(3));
    assert!(find_node(&disjoint.physical_plan, "NodeScan").is_some());
    assert!(disjoint.to_string().contains("DisjointVar(?x)"));

    // Pattern property scan (single-relation BGP -> direct IndexScan)
    let prop = explain_query(
        catalog.clone(),
        "EXPLAIN ANALYZE MATCH (?p {name: \"John Senior\"}) RETURN ?p",
    )
    .unwrap();
    assert_eq!(prop.result_rows, Some(1));
    let prop_text = prop.to_string();
    assert!(prop_text.contains("key=name, value=\"John Senior\""));

    // Unknown label short-circuits to Empty
    let empty = explain_query(
        catalog,
        "EXPLAIN ANALYZE MATCH (?x :UnknownLabel) RETURN ?x",
    )
    .unwrap();
    assert_eq!(empty.result_rows, Some(0));
    let empty_node = find_node(&empty.physical_plan, "Empty").expect("Expected Empty operator");
    assert_eq!(empty_node.stats.unwrap().begin_calls, 1);
    assert_eq!(empty_node.stats.unwrap().next_calls, 1);
    assert_eq!(empty_node.stats.unwrap().results, 0);
}

#[test]
fn test_explain_analyze_buffer_pool_cold_vs_warm() {
    let (catalog, _guard) = setup_db();

    // First execution touches pages from disk (misses > 0)
    let first = explain_query(
        catalog.clone(),
        "EXPLAIN ANALYZE MATCH (?p :Person) RETURN ?p, ?p.name",
    )
    .unwrap();
    let bp1 = first.buffer_pool_exec.unwrap();
    assert!(bp1.total_accesses() > 0);
    assert!(bp1.page_misses > 0);

    // Second execution on the same catalog hits warm buffer pool (misses == 0, hits > 0)
    let second = explain_query(
        catalog,
        "EXPLAIN ANALYZE MATCH (?p :Person) RETURN ?p, ?p.name",
    )
    .unwrap();
    let bp2 = second.buffer_pool_exec.unwrap();
    assert!(bp2.page_hits > 0);
    assert_eq!(bp2.page_misses, 0);
    assert_eq!(bp2.hit_rate(), Some(100.0));
}

#[test]
fn test_query_cli_explain_and_explain_analyze() {
    let (_catalog, db_temp) = setup_db();
    let db_file = db_temp.path().join("explain.db");
    let db_path = db_file.to_str().unwrap();
    let bin = env!("CARGO_BIN_EXE_tucodb");

    // EXPLAIN via CLI
    let out = Command::new(bin)
        .args([
            "query",
            db_path,
            "EXPLAIN MATCH (?p :Person) RETURN ?p, ?p.age",
        ])
        .output()
        .expect("Failed to execute tucodb binary");
    assert!(
        out.status.success(),
        "CLI EXPLAIN failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("=== Logical Plan ==="));
    assert!(stdout.contains("=== Physical Plan ==="));
    assert!(stdout.contains("(Plan not executed)"));

    // EXPLAIN ANALYZE via CLI
    let out2 = Command::new(bin)
        .args([
            "query",
            db_path,
            "EXPLAIN ANALYZE MATCH (?h :Person)-[?e :Married]->(?w :Person) WHERE ?h.age >= 50 ORDER BY ?h.age DESC RETURN ?h, ?w, ?h.age LIMIT 2",
        ])
        .output()
        .expect("Failed to execute tucodb binary");
    assert!(
        out2.status.success(),
        "CLI EXPLAIN ANALYZE failed: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(stdout2.contains("=== Logical Plan ==="));
    assert!(stdout2.contains("=== Physical Plan (Analyzed) ==="));
    assert!(stdout2.contains("=== Execution Summary ==="));
    assert!(stdout2.contains("Rows returned:        1"));
    assert!(stdout2.contains("begin="));
    assert!(stdout2.contains("next="));
    assert!(stdout2.contains("results="));
}

/// Range pushdown (Q2): an unbound scan also covers the types ranked above a lower bound; a
/// bound node is checked with a single scan over all of them.
#[test]
fn test_explain_range_pushdown_covers_other_types() {
    let (catalog, _guard) = setup_db();
    let rendered = explain_query(
        catalog.clone(),
        "EXPLAIN MATCH (?p :Person) WHERE ?p.age >= 50 RETURN ?p",
    )
    .unwrap()
    .to_string();
    for tag in [
        "[Int]",
        "[Double]",
        "[Decimal]",
        "[StrInl..Uuid]",
        "[Bool..Dict]",
        "[Uint64..TensorF64]",
    ] {
        assert!(
            rendered.contains(&format!("key_value_node {tag}: key=age")),
            "{tag}:\n{rendered}"
        );
    }

    // Two-sided numeric ranges scan only numbers.
    let rendered = explain_query(
        catalog.clone(),
        "EXPLAIN MATCH (?p :Person) WHERE ?p.age >= 50 AND ?p.age < 70 RETURN ?p",
    )
    .unwrap()
    .to_string();
    assert!(!rendered.contains(".."), "{rendered}");

    // With ?c bound by the edge, one node_key_value scan spans every candidate type.
    let rendered = explain_query(
        catalog,
        "EXPLAIN MATCH (?p :Person)-[:Father]->(?c) WHERE ?c.age >= 1 RETURN ?c",
    )
    .unwrap()
    .to_string();
    assert!(
        rendered.contains("node_key_value [StrInl..TensorF64]"),
        "{rendered}"
    );
    assert_eq!(
        rendered.matches("node_key_value [").count(),
        1,
        "{rendered}"
    );
}

/// E4: `OrderedPropertyScan` decides at `begin()` whether the index order can be used. The
/// plan always shows its fallback (`TopK`) as a child with its own statistics, and the
/// analyzed scan says which path ran and why, so the fallback's work is not hidden in it.
#[test]
fn test_explain_analyze_shows_ordered_scan_fallback() {
    use tucodb::{Database, DatabaseConfig};
    let dir = TempDir::new().unwrap();
    let qm = "N1 :Item rank:30 mix:10\nN2 :Item rank:10 mix:2.5\nN3 :Item rank:50 mix:50\nN4 :Item rank:20 mix:15.5\n";
    let (db, _) = Database::import_from_str(
        qm,
        dir.path().join("g"),
        ImportConfig::default(),
        DatabaseConfig::default(),
    )
    .unwrap();
    let scan_and_topk = |q: &str, analyze: bool| {
        let plan = db.explain(q, analyze).unwrap().physical_plan;
        let scan = find_node(&plan, "OrderedPropertyScan")
            .unwrap_or_else(|| {
                panic!(
                    "no OrderedPropertyScan for {q}:\n{}",
                    plan.format_tree(None)
                )
            })
            .clone();
        let topk = scan.children.first().filter(|c| c.name == "TopK").cloned();
        let topk = topk.unwrap_or_else(|| panic!("no TopK child:\n{}", scan.format_tree(None)));
        (plan, scan, topk)
    };

    // `mix` holds Ints and Doubles: the index order cannot be used.
    let mixed = "MATCH (?n :Item) RETURN ?n ORDER BY ?n.mix DESC LIMIT 2";
    let (plan, scan, topk) = scan_and_topk(mixed, true);
    let details = scan.details.clone().unwrap();
    assert!(
        details.contains("used: fallback (values of mixed or unordered types)"),
        "{details}"
    );
    assert_all_have_stats(&plan);
    let stats = topk.stats.unwrap();
    assert_eq!(
        (stats.begin_calls, stats.results),
        (1, 2),
        "the fallback did the work"
    );

    // `rank` is all Ints: the index order is used and the fallback never runs.
    let (_, scan, topk) = scan_and_topk(
        "MATCH (?n :Item) RETURN ?n ORDER BY ?n.rank DESC LIMIT 2",
        true,
    );
    assert!(scan.details.clone().unwrap().contains("used: index order"));
    assert_eq!(topk.stats.unwrap().begin_calls, 0);

    // Plain EXPLAIN: the fallback is part of the plan shape, and nothing ran.
    let (plan, scan, _) = scan_and_topk(mixed, false);
    assert!(
        scan.details
            .clone()
            .unwrap()
            .contains("fallback if the index order cannot be used")
    );
    assert_no_stats(&plan);
}

#[test]
fn test_explain_bm25_score_top_k_rewrite() {
    use tucodb::Database;
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("bm25_explain.db")).unwrap();
    db.execute(
        r#"INSERT (D1 :Doc {body: "rust graph engine"}), (D2 :Doc {body: "graph graph theory"}),
                  (D3 :Doc {body: "cooking pasta"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body" }"#)
        .unwrap();

    let rewritten = r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
                       ORDER BY ?s DESC RETURN ?d.body, ?s LIMIT 2"#;
    let plan = db.explain(rewritten, false).unwrap().physical_plan;
    let scan = find_node(&plan, "Bm25SearchScan").unwrap_or_else(|| {
        panic!(
            "ORDER BY BM25_SCORE DESC LIMIT must rewrite:\n{}",
            plan.format_tree(None)
        )
    });
    let details = scan.details.clone().unwrap();
    assert!(
        details.contains("rewritten from ORDER BY BM25_SCORE"),
        "{details}"
    );
    assert!(details.contains("index_name="), "{details}");
    assert_no_stats(&plan);

    // EXPLAIN ANALYZE: the scan ran and carries stats.
    let plan = db.explain(rewritten, true).unwrap().physical_plan;
    let scan = find_node(&plan, "Bm25SearchScan").unwrap();
    assert!(scan.stats.is_some());

    // Shapes that must keep the per-row expression path (no Bm25SearchScan).
    for q in [
        // ASC: MaxScore is DESC-only.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           ORDER BY ?s ASC RETURN ?d.body, ?s LIMIT 2"#,
        // Two sort keys.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           ORDER BY ?s DESC, ?d.body RETURN ?d.body, ?s LIMIT 2"#,
        // DISTINCT.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           ORDER BY ?s DESC RETURN DISTINCT ?d.body, ?s LIMIT 2"#,
        // Dynamic (non-literal) index name.
        r#"LET ?idx = "b"
           MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, ?idx, "rust graph")
           ORDER BY ?s DESC RETURN ?d.body, ?s LIMIT 2"#,
        // Property filter on the BGP.
        r#"MATCH (?d :Doc {body: "rust graph engine"})
           LET ?s = BM25_SCORE(?d, "b", "rust graph")
           ORDER BY ?s DESC RETURN ?d.body, ?s LIMIT 2"#,
    ] {
        let plan = db.explain(q, false).unwrap().physical_plan;
        assert!(
            find_node(&plan, "Bm25SearchScan").is_none(),
            "must not rewrite: {q}\n{}",
            plan.format_tree(None)
        );
    }
}

#[test]
fn test_explain_bm25_threshold_rewrite() {
    use tucodb::Database;
    let dir = TempDir::new().unwrap();
    let db = Database::create(dir.path().join("bm25_threshold_explain.db")).unwrap();
    db.execute(
        r#"INSERT (D1 :Doc {body: "rust graph engine"}), (D2 :Doc {body: "graph graph theory"}),
                  (D3 :Doc {body: "cooking pasta"})"#,
    )
    .unwrap();
    db.execute(r#"CREATE BM25 INDEX "b" WITH { property: "body" }"#)
        .unwrap();

    // WHERE-only fires with a threshold annotation.
    let q = r#"MATCH (?d :Doc) WHERE BM25_SCORE(?d, "b", "rust graph") > 0.5 RETURN ?d.body"#;
    let plan = db.explain(q, false).unwrap().physical_plan;
    let scan = find_node(&plan, "Bm25SearchScan").unwrap_or_else(|| {
        panic!(
            "WHERE BM25_SCORE threshold must rewrite:\n{}",
            plan.format_tree(None)
        )
    });
    let details = scan.details.clone().unwrap();
    assert!(details.contains("threshold>0.5"), "{details}");
    assert!(
        details.contains("rewritten from WHERE BM25_SCORE"),
        "{details}"
    );

    // WHERE + ORDER BY + LIMIT combines the floor with top-k retrieval.
    let q = r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
               WHERE ?s > 0.5 ORDER BY ?s DESC RETURN ?d.body, ?s LIMIT 2"#;
    let plan = db.explain(q, false).unwrap().physical_plan;
    let scan = find_node(&plan, "Bm25SearchScan").unwrap();
    assert!(scan.details.clone().unwrap().contains("threshold>0.5"));

    // Shapes that must keep the per-row path.
    for q in [
        // Inclusive zero admits indexed 0.0 rows the scan cannot emit.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           WHERE ?s >= 0 RETURN ?d.body, ?s"#,
        // Non-literal threshold.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           WHERE ?s > 0.5 + 0 RETURN ?d.body, ?s"#,
        // Compound predicate.
        r#"MATCH (?d :Doc) LET ?s = BM25_SCORE(?d, "b", "rust graph")
           WHERE ?s > 0.5 AND ?s < 9 RETURN ?d.body, ?s"#,
    ] {
        let plan = db.explain(q, false).unwrap().physical_plan;
        assert!(
            find_node(&plan, "Bm25SearchScan").is_none(),
            "must not rewrite: {q}\n{}",
            plan.format_tree(None)
        );
    }
}
