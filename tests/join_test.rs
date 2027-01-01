use std::collections::BTreeSet;
use std::sync::Arc;

use tempfile::{NamedTempFile, TempDir};

use tucodb::query::executor::binding_iter::{HashJoin, HashJoinKind, OrderBy, TopK};
use tucodb::query::{Binding, BindingIter, ExecutionContext, Var, VarManager, VarType};
use tucodb::storage::bplus_tree::{BPlusTree, Record};
use tucodb::storage::buffer_manager::BufferManager;
use tucodb::{Database, DatabaseConfig, Value};

#[test]
fn test_bpt_iter_seek_same_leaf_and_cross_leaf() {
    let tmp = NamedTempFile::new().unwrap();
    let bm = BufferManager::new(4 * 1024 * 1024).unwrap();
    let gid = bm.register_graph(tmp.path()).unwrap();
    let tree = BPlusTree::<8>::create(bm.clone(), gid).unwrap();

    // Insert 1,500 even numbers (0, 2, 4, ..., 2998) across multiple leaf pages
    for i in 0u64..1500 {
        let key = (i * 2).to_be_bytes();
        tree.insert(&Record::new(key)).unwrap();
    }

    let mut it = tree
        .get_range(&Record::zero(), &Record::max_value())
        .unwrap();
    // Initial peek should be 0
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        0
    );

    // Same-leaf exact hit
    it.seek(&Record::new(10u64.to_be_bytes())).unwrap();
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        10
    );

    // Same-leaf miss -> next greater key (12)
    it.seek(&Record::new(11u64.to_be_bytes())).unwrap();
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        12
    );

    // Cross-leaf seek deep into the tree (exact hit)
    it.seek(&Record::new(2000u64.to_be_bytes())).unwrap();
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        2000
    );
    // Advance one record via next()
    let rec = it.next().unwrap().unwrap();
    assert_eq!(u64::from_be_bytes(*rec.as_bytes()), 2000);
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        2002
    );

    // Cross-leaf seek miss near the end -> 2998
    it.seek(&Record::new(2997u64.to_be_bytes())).unwrap();
    assert_eq!(
        u64::from_be_bytes(*it.peek().unwrap().unwrap().as_bytes()),
        2998
    );

    // Seek past max -> exhausted
    it.seek(&Record::new(2999u64.to_be_bytes())).unwrap();
    assert!(it.peek().unwrap().is_none());
    assert!(it.next().is_none());
}

#[test]
fn test_leapfrog_triejoin_triangles_cliques_and_explain_analyze() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("join.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Build a 4-clique (N1..N4 all mutually connected in ascending order + extra noise edges)
    db.execute(
        r#"INSERT
            (N1 :Node {name: "N1"}),
            (N2 :Node {name: "N2"}),
            (N3 :Node {name: "N3"}),
            (N4 :Node {name: "N4"}),
            (N5 :Node {name: "N5"}),
            (N1)-[:E]->(N2), (N1)-[:E]->(N3), (N1)-[:E]->(N4),
            (N2)-[:E]->(N3), (N2)-[:E]->(N4),
            (N3)-[:E]->(N4),
            (N4)-[:E]->(N5)"#,
    )
    .unwrap();

    // 1. Directed triangle query -> must select LeapfrogJoin!
    let q_tri = "MATCH (?a :Node)-[:E]->(?b :Node), (?b)-[:E]->(?c :Node), (?a)-[:E]->(?c) RETURN ?a.name, ?b.name, ?c.name";
    let tree = db.explain(q_tri, true).unwrap().to_string();
    assert!(
        tree.contains("LeapfrogJoin"),
        "Expected LeapfrogJoin for triangle query:\n{}",
        tree
    );

    let res = db.query(q_tri).unwrap();
    let got: BTreeSet<(String, String, String)> = res
        .into_rows()
        .into_iter()
        .map(
            |r| match (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()) {
                (Value::String(a), Value::String(b), Value::String(c)) => {
                    (a.to_string(), b.to_string(), c.to_string())
                }
                other => panic!("Unexpected: {:?}", other),
            },
        )
        .collect();
    let expected: BTreeSet<(String, String, String)> = [
        ("N1", "N2", "N3"),
        ("N1", "N2", "N4"),
        ("N1", "N3", "N4"),
        ("N2", "N3", "N4"),
    ]
    .into_iter()
    .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
    .collect();
    assert_eq!(got, expected);

    // 2. 4-clique query -> exactly 1 match (N1, N2, N3, N4)
    let q_k4 = "MATCH (?a)-[:E]->(?b), (?a)-[:E]->(?c), (?a)-[:E]->(?d), (?b)-[:E]->(?c), (?b)-[:E]->(?d), (?c)-[:E]->(?d) RETURN ?a.name, ?b.name, ?c.name, ?d.name";
    let explain_k4 = db.explain(q_k4, false).unwrap().to_string();
    assert!(
        explain_k4.contains("LeapfrogJoin"),
        "Expected LeapfrogJoin for 4-clique:\n{}",
        explain_k4
    );
    let res_k4 = db.query(q_k4).unwrap();
    assert_eq!(res_k4.len(), 1);
    assert_eq!(
        res_k4.rows()[0].values(),
        &[
            Value::String("N1".into()),
            Value::String("N2".into()),
            Value::String("N3".into()),
            Value::String("N4".into()),
        ]
    );

    // 3. Fixed node anchor with Leapfrog
    let q_fixed = "MATCH (N1)-[:E]->(?b), (?b)-[:E]->(?c), (N1)-[:E]->(?c) RETURN ?b.name, ?c.name ORDER BY ?b.name ASC, ?c.name ASC";
    let res_fixed = db.query(q_fixed).unwrap();
    assert_eq!(res_fixed.len(), 3);
}

#[test]
fn test_hash_join_property_equijoin_and_null_and_int_double() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("join.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (P1 :Person {name: "Alice", code: 10}),
            (P2 :Person {name: "Bob", code: 20}),
            (P3 :Person {name: "Carol"}),
            (O1 :Order {item: "Book", code: 10.0}),
            (O2 :Order {item: "Pen", code: 30}),
            (O3 :Order {item: "NullItem"})"#,
    )
    .unwrap();

    // Disconnected 2-component BGP with WHERE equi-join -> rewritten to HashJoin!
    let q = "MATCH (?p :Person), (?o :Order) WHERE ?p.code == ?o.code RETURN ?p.name, ?o.item";
    let plan = db.explain(q, false).unwrap().to_string();
    assert!(
        plan.contains("HashJoin"),
        "Expected HashJoin in plan:\n{}",
        plan
    );

    let res = db.query(q).unwrap();
    // Int(10) == Double(10.0) matches (Alice, Book). Join keys follow `==`, where
    // null == null is true, so the two entities missing `code` match too (Carol, NullItem).
    let mut rows: Vec<Vec<Value>> = res.rows().iter().map(|r| r.values().to_vec()).collect();
    rows.sort_by(|a, b| a[0].sort_cmp(&b[0]));
    assert_eq!(
        rows,
        vec![
            vec![Value::String("Alice".into()), Value::String("Book".into())],
            vec![
                Value::String("Carol".into()),
                Value::String("NullItem".into())
            ],
        ]
    );
}

#[derive(Debug)]
struct VecBindingIter {
    rows: Vec<Vec<(Var, Value)>>,
    idx: usize,
}

impl VecBindingIter {
    fn new(rows: Vec<Vec<(Var, Value)>>) -> Self {
        Self { rows, idx: 0 }
    }
}

impl BindingIter for VecBindingIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> tucodb::error::Result<()> {
        self.idx = 0;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> tucodb::error::Result<bool> {
        if self.idx >= self.rows.len() {
            return Ok(false);
        }
        for (v, val) in &self.rows[self.idx] {
            ctx.binding.set(v, val.clone());
        }
        self.idx += 1;
        Ok(true)
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}

    fn explain(&self) -> tucodb::query::PlanNode {
        tucodb::query::PlanNode::new("VecIter")
    }
}

#[test]
fn test_hash_join_direct_all_four_modes() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("join.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let mut vm = VarManager::new();
    let lk = vm.create_var("lk", VarType::Variant);
    let lv = vm.create_var("lv", VarType::Variant);
    let rk = vm.create_var("rk", VarType::Variant);
    let rv = vm.create_var("rv", VarType::Variant);

    let run_mode = |kind: HashJoinKind| -> Vec<(Value, Value)> {
        let left = Box::new(VecBindingIter::new(vec![
            vec![
                (lk.clone(), Value::Int(1)),
                (lv.clone(), Value::String("L1".into())),
            ],
            vec![
                (lk.clone(), Value::Int(2)),
                (lv.clone(), Value::String("L2".into())),
            ],
            vec![
                (lk.clone(), Value::Null),
                (lv.clone(), Value::String("LN".into())),
            ],
            vec![
                (lk.clone(), Value::Double(f64::NAN)),
                (lv.clone(), Value::String("LNaN".into())),
            ],
        ]));
        let right = Box::new(VecBindingIter::new(vec![
            vec![
                (rk.clone(), Value::Double(1.0)),
                (rv.clone(), Value::String("R1a".into())),
            ],
            vec![
                (rk.clone(), Value::Int(1)),
                (rv.clone(), Value::String("R1b".into())),
            ],
            vec![
                (rk.clone(), Value::Null),
                (rv.clone(), Value::String("RN".into())),
            ],
            vec![
                (rk.clone(), Value::Double(f64::NAN)),
                (rv.clone(), Value::String("RNaN".into())),
            ],
        ]));
        let mut join = HashJoin::new(
            left,
            right,
            vec![lk.clone()],
            vec![rk.clone()],
            vec![rk.clone(), rv.clone()],
            kind,
        );
        let mut ctx = ExecutionContext::new(
            Arc::clone(db.catalog()),
            vm.total_binding_id_size(),
            vm.total_var_count(),
        );
        ctx.binding = Binding::new(vm.total_var_count());
        join.begin(&mut ctx).unwrap();
        let mut out = Vec::new();
        while join.next(&mut ctx).unwrap() {
            out.push((ctx.binding.get(&lv).clone(), ctx.binding.get(&rv).clone()));
        }
        out
    };

    // Keys follow `==`: 1 == 1.0, null == null; NaN matches nothing.
    // Inner: L1 matches R1a and R1b, LN matches RN
    assert_eq!(
        run_mode(HashJoinKind::Inner),
        vec![
            (Value::String("L1".into()), Value::String("R1a".into())),
            (Value::String("L1".into()), Value::String("R1b".into())),
            (Value::String("LN".into()), Value::String("RN".into())),
        ]
    );

    // LeftOuter: L1 x {R1a, R1b}, L2 x Null, LN x RN, LNaN x Null
    assert_eq!(
        run_mode(HashJoinKind::LeftOuter),
        vec![
            (Value::String("L1".into()), Value::String("R1a".into())),
            (Value::String("L1".into()), Value::String("R1b".into())),
            (Value::String("L2".into()), Value::Null),
            (Value::String("LN".into()), Value::String("RN".into())),
            (Value::String("LNaN".into()), Value::Null),
        ]
    );

    // Semi: L1 and LN once each
    let semi: Vec<Value> = run_mode(HashJoinKind::Semi)
        .into_iter()
        .map(|(l, _)| l)
        .collect();
    assert_eq!(
        semi,
        vec![Value::String("L1".into()), Value::String("LN".into())]
    );

    // Anti: L2 and LNaN
    let anti: Vec<Value> = run_mode(HashJoinKind::Anti)
        .into_iter()
        .map(|(l, _)| l)
        .collect();
    assert_eq!(
        anti,
        vec![Value::String("L2".into()), Value::String("LNaN".into())]
    );
}

#[test]
fn test_edge_self_loop_same_source_and_target_var() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("join.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (N1 :Node {name: "N1"}),
            (N2 :Node {name: "N2"}),
            (N3 :Node {name: "N3"}),
            (N1)-[:E {tag: "non_loop"}]->(N2),
            (N2)-[:E]->(N3),
            (N1)-[:Loop {tag: "self"}]->(N1),
            (N1)-[:Loop2]->(N1)"#,
    )
    .unwrap();

    let single_col_sorted = |q: &str| -> Vec<String> {
        let mut out: Vec<String> = db
            .query(q)
            .unwrap()
            .into_rows()
            .into_iter()
            .map(|r| match r.get(0).unwrap() {
                Value::String(s) => s.to_string(),
                other => panic!("Unexpected value: {:?}", other),
            })
            .collect();
        out.sort();
        out
    };

    // 1. Unlabeled self-loop (both outgoing and incoming syntax): two self-loops on N1
    assert_eq!(
        single_col_sorted("MATCH (?x)->(?x) RETURN ?x.name"),
        vec!["N1", "N1"]
    );
    assert_eq!(
        single_col_sorted("MATCH (?x)<-(?x) RETURN ?x.name"),
        vec!["N1", "N1"]
    );

    // 2. Labeled self-loop
    assert_eq!(
        single_col_sorted("MATCH (?x)-[:Loop]->(?x) RETURN ?x.name"),
        vec!["N1"]
    );
    assert_eq!(
        single_col_sorted("MATCH (?x)-[:E]->(?x) RETURN ?x.name"),
        Vec::<String>::new()
    );

    // 3. Edge-bound self-loop (edge_from_to_label path when edge is bound by EdgePropertyPlan)
    assert_eq!(
        single_col_sorted(r#"MATCH (?x)-[?e {tag: "self"}]->(?x) RETURN ?x.name"#),
        vec!["N1"]
    );
    assert_eq!(
        single_col_sorted(r#"MATCH (?x)-[?e {tag: "non_loop"}]->(?x) RETURN ?x.name"#),
        Vec::<String>::new()
    );

    // 4. Multi-relation BGP with self-loop + join
    assert_eq!(
        single_col_sorted("MATCH (?x :Node), (?x)-[:Loop]->(?x) RETURN ?x.name"),
        vec!["N1"]
    );
    let joined: Vec<(String, String)> = db
        .query("MATCH (?x)-[:Loop]->(?x), (?x)-[:E]->(?y) RETURN ?x.name, ?y.name")
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| match (r.get(0).unwrap(), r.get(1).unwrap()) {
            (Value::String(a), Value::String(b)) => (a.to_string(), b.to_string()),
            other => panic!("Unexpected: {:?}", other),
        })
        .collect();
    assert_eq!(joined, vec![("N1".to_string(), "N2".to_string())]);

    // 5. EXISTS and OPTIONAL with self-loop
    assert_eq!(
        single_col_sorted("MATCH (?x :Node) WHERE EXISTS { (?x)->(?x) } RETURN ?x.name"),
        vec!["N1"]
    );
    let opt_rows = db
        .query(
            "MATCH (?x :Node) OPTIONAL { (?x)-[?e :Loop]->(?x) } RETURN ?x.name, ?e ORDER BY ?x.name ASC",
        )
        .unwrap();
    assert_eq!(opt_rows.len(), 3);
    assert!(matches!(opt_rows.rows()[0].get(1).unwrap(), Value::Edge(_)));
    assert_eq!(opt_rows.rows()[1].get(1).unwrap(), &Value::Null);
    assert_eq!(opt_rows.rows()[2].get(1).unwrap(), &Value::Null);
}

#[test]
fn test_mixed_bgp_leapfrog_with_ranges_rpq_self_loops_and_existence() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("mixed_leapfrog.db"),
        DatabaseConfig::default().with_buffer_pool_mb(8),
    )
    .unwrap();

    db.execute(
        r#"INSERT
            (N1 :Node {name: "N1", score: 10}),
            (N2 :Node {name: "N2", score: 20}),
            (N3 :Node {name: "N3", score: 30}),
            (N4 :Node {name: "N4", score: 40}),
            (N5 :Node {name: "N5", score: 50}),
            (T1 :Target {name: "T1"}),
            (T2 :Target {name: "T2"}),
            (N1)-[:E {w: 5}]->(N2),
            (N1)-[:E {w: 15}]->(N3),
            (N2)-[:E {w: 10}]->(N3),
            (N2)-[:E {w: 25}]->(N4),
            (N3)-[:E {w: 30}]->(N4),
            (N1)-[:E {w: 40}]->(N4),
            (N1)-[:Self]->(N1),
            (N2)-[:Self]->(N2),
            (N3)-[:Hop]->(T1),
            (N4)-[:Hop]->(N5),
            (N5)-[:Hop]->(T2),
            (N1)-[:Flag]->(N2)"#,
    )
    .unwrap();

    // 1. Triangle core + pushed-down node property range (`?a.score >= 20`)
    let q_range = "MATCH (?a :Node)-[:E]->(?b :Node), (?b)-[:E]->(?c :Node), (?a)-[:E]->(?c) \
                   WHERE ?a.score >= 20 RETURN ?a.name, ?b.name, ?c.name";
    let explain_range = db.explain(q_range, true).unwrap().to_string();
    assert!(
        explain_range.contains("LeapfrogJoin"),
        "Expected mixed BGP plan with LeapfrogJoin for triangle + range:\n{}",
        explain_range
    );
    let rows_range = db.query(q_range).unwrap();
    assert_eq!(rows_range.len(), 1);
    assert_eq!(
        rows_range.rows()[0].values(),
        &[
            Value::String("N2".into()),
            Value::String("N3".into()),
            Value::String("N4".into()),
        ]
    );

    // 2. Triangle core + edge property range (edge var shared between Leapfrog core and range)
    let q_edge_range = "MATCH (?a)-[?e :E]->(?b), (?b)-[:E]->(?c), (?a)-[:E]->(?c) \
         WHERE ?e.w >= 10 RETURN ?a.name, ?b.name, ?c.name ORDER BY ?a.name, ?b.name, ?c.name";
    let explain_er = db.explain(q_edge_range, false).unwrap().to_string();
    assert!(
        explain_er.contains("LeapfrogJoin"),
        "Expected mixed BGP plan with LeapfrogJoin for triangle + edge range:\n{}",
        explain_er
    );
    let rows_er: Vec<(String, String, String)> = db
        .query(q_edge_range)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(
            |r| match (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()) {
                (Value::String(a), Value::String(b), Value::String(c)) => {
                    (a.to_string(), b.to_string(), c.to_string())
                }
                other => panic!("Unexpected: {:?}", other),
            },
        )
        .collect();
    assert_eq!(
        rows_er,
        vec![
            ("N1".to_string(), "N3".to_string(), "N4".to_string()),
            ("N2".to_string(), "N3".to_string(), "N4".to_string()),
        ]
    );

    // 3. Triangle core + RPQ + target label (isolated `(?t :Target)` stays outside Leapfrog core)
    let q_rpq = "MATCH (?a)-[:E]->(?b), (?b)-[:E]->(?c), (?a)-[:E]->(?c), \
         (?c)=[ANY SHORTEST :Hop+]=>(?t :Target) \
         RETURN ?a.name, ?b.name, ?c.name, ?t.name ORDER BY ?a.name, ?b.name, ?c.name, ?t.name";
    let explain_rpq = db.explain(q_rpq, false).unwrap().to_string();
    assert!(
        explain_rpq.contains("LeapfrogJoin"),
        "Expected mixed BGP plan with LeapfrogJoin for triangle + RPQ:\n{}",
        explain_rpq
    );
    let rows_rpq: Vec<Vec<Value>> = db
        .query(q_rpq)
        .unwrap()
        .into_rows()
        .into_iter()
        .map(|r| r.values().to_vec())
        .collect();
    assert_eq!(
        rows_rpq,
        vec![
            vec![
                Value::from("N1"),
                Value::from("N2"),
                Value::from("N3"),
                Value::from("T1"),
            ],
            vec![
                Value::from("N1"),
                Value::from("N2"),
                Value::from("N4"),
                Value::from("T2"),
            ],
            vec![
                Value::from("N1"),
                Value::from("N3"),
                Value::from("N4"),
                Value::from("T2"),
            ],
            vec![
                Value::from("N2"),
                Value::from("N3"),
                Value::from("N4"),
                Value::from("T2"),
            ],
        ]
    );

    // 4. Triangle core + self-loop + 0-free-var constant existence check
    let q_self = "MATCH (?a)-[:E]->(?b), (?b)-[:E]->(?c), (?a)-[:E]->(?c), \
                  (?a)-[:Self]->(?a), (N1)-[:Flag]->(N2) \
                  RETURN ?a.name, ?b.name, ?c.name ORDER BY ?a.name, ?b.name, ?c.name";
    let explain_self = db.explain(q_self, false).unwrap().to_string();
    assert!(
        explain_self.contains("LeapfrogJoin"),
        "Expected mixed BGP plan with LeapfrogJoin for triangle + self-loop + existence:\n{}",
        explain_self
    );
    assert_eq!(db.query(q_self).unwrap().len(), 4);

    // False 0-free-var existence check yields 0 rows
    let q_false_exists = "MATCH (?a)-[:E]->(?b), (?b)-[:E]->(?c), (?a)-[:E]->(?c), \
                          (N2)-[:Flag]->(N1) RETURN ?a.name";
    assert_eq!(db.query(q_false_exists).unwrap().len(), 0);
}

#[test]
fn test_compact_live_vars_order_by_and_topk_all_strategies() {
    #[derive(Debug)]
    struct SliceIter {
        rows: Vec<Binding>,
        cursor: usize,
    }
    impl BindingIter for SliceIter {
        fn begin(&mut self, _ctx: &mut ExecutionContext) -> tucodb::Result<()> {
            self.cursor = 0;
            Ok(())
        }
        fn next(&mut self, ctx: &mut ExecutionContext) -> tucodb::Result<bool> {
            if self.cursor < self.rows.len() {
                ctx.binding = self.rows[self.cursor].clone();
                self.cursor += 1;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}
        fn explain(&self) -> tucodb::query::explain::PlanNode {
            tucodb::query::explain::PlanNode::new("SliceIter")
        }
    }

    let tmp = TempDir::new().unwrap();
    let db = Database::create(tmp.path().join("compact_sort.db")).unwrap();
    let cat = db.catalog().clone();

    // 1,200 wide rows (width = 10), live vars = {0 (id), 4 (key), 7 (payload)}
    let n = 1200usize;
    let mut rows = Vec::with_capacity(n);
    for i in 0..n {
        let mut b = Binding::new(10);
        b.set_by_id(0, Value::Int(i as i64));
        b.set_by_id(1, Value::string("dead_col_1"));
        b.set_by_id(4, Value::Int(((i * 37) % 100) as i64));
        b.set_by_id(7, Value::string(format!("p_{i}")));
        b.set_by_id(9, Value::Double(i as f64));
        rows.push(b);
    }

    let v_id = Var::new(0, "id", VarType::Value, 0);
    let v_key = Var::new(4, "k", VarType::Value, 0);
    let v_pay = Var::new(7, "p", VarType::Value, 0);

    // 1. OrderBy with_live_vars (multi-key: k DESC, id ASC)
    {
        let mut ob = OrderBy::new(
            Box::new(SliceIter {
                rows: rows.clone(),
                cursor: 0,
            }),
            vec![(v_key.clone(), false), (v_id.clone(), true)],
        )
        .with_live_vars(vec![0, 4, 7]);
        let mut ctx = ExecutionContext::new(cat.clone(), 0, 10);
        ob.begin(&mut ctx).unwrap();
        let mut out = Vec::new();
        while ob.next(&mut ctx).unwrap() {
            out.push((
                ctx.binding.get(&v_key).get_int().unwrap(),
                ctx.binding.get(&v_id).get_int().unwrap(),
                ctx.binding.get(&v_pay).get_string().unwrap().to_string(),
            ));
        }
        assert_eq!(out.len(), n);
        assert_eq!(out[0].0, 99);
        assert_eq!(out[0].2, format!("p_{}", out[0].1));
        assert_eq!(out.last().unwrap().0, 0);
    }

    // 2. TopK limit=1 with_live_vars
    {
        let mut tk = TopK::new(
            Box::new(SliceIter {
                rows: rows.clone(),
                cursor: 0,
            }),
            vec![(v_key.clone(), false), (v_id.clone(), true)],
            0,
            1,
        )
        .with_live_vars(vec![0, 7]);
        let mut ctx = ExecutionContext::new(cat.clone(), 0, 10);
        tk.begin(&mut ctx).unwrap();
        assert!(tk.next(&mut ctx).unwrap());
        assert_eq!(ctx.binding.get(&v_key), &Value::Int(99));
        let id0 = ctx.binding.get(&v_id).get_int().unwrap();
        assert_eq!(ctx.binding.get(&v_pay), &Value::string(format!("p_{id0}")));
        assert!(!tk.next(&mut ctx).unwrap());
    }

    // 3. TopK 4-ary heap (limit=10, offset=5) with_live_vars
    {
        let mut tk = TopK::new(
            Box::new(SliceIter {
                rows: rows.clone(),
                cursor: 0,
            }),
            vec![(v_key.clone(), false), (v_id.clone(), true)],
            5,
            10,
        )
        .with_live_vars(vec![0, 4, 7]);
        let mut ctx = ExecutionContext::new(cat.clone(), 0, 10);
        tk.begin(&mut ctx).unwrap();
        let mut count = 0usize;
        while tk.next(&mut ctx).unwrap() {
            let id = ctx.binding.get(&v_id).get_int().unwrap();
            assert_eq!(ctx.binding.get(&v_pay), &Value::string(format!("p_{id}")));
            count += 1;
        }
        assert_eq!(count, 10);
    }

    // 4. TopK distinct heap with_live_vars
    {
        let mut tk = TopK::new(
            Box::new(SliceIter {
                rows: rows.clone(),
                cursor: 0,
            }),
            vec![(v_key.clone(), false)],
            0,
            5,
        )
        .with_distinct(vec![v_key.clone()])
        .with_live_vars(vec![4]);
        let mut ctx = ExecutionContext::new(cat.clone(), 0, 10);
        tk.begin(&mut ctx).unwrap();
        let mut keys = Vec::new();
        while tk.next(&mut ctx).unwrap() {
            keys.push(ctx.binding.get(&v_key).get_int().unwrap());
        }
        assert_eq!(keys, vec![99, 98, 97, 96, 95]);
    }

    // 5. TopK chunked quickselect (keep = 1100 > HEAP_MAX_KEEP = 1024) with_live_vars
    {
        let mut tk = TopK::new(
            Box::new(SliceIter { rows, cursor: 0 }),
            vec![(v_key.clone(), true)],
            10,
            1090,
        )
        .with_live_vars(vec![0, 4, 7]);
        let mut ctx = ExecutionContext::new(cat, 0, 10);
        tk.begin(&mut ctx).unwrap();
        let mut count = 0usize;
        let mut prev = i64::MIN;
        while tk.next(&mut ctx).unwrap() {
            let k = ctx.binding.get(&v_key).get_int().unwrap();
            let id = ctx.binding.get(&v_id).get_int().unwrap();
            assert!(k >= prev);
            assert_eq!(ctx.binding.get(&v_pay), &Value::string(format!("p_{id}")));
            prev = k;
            count += 1;
        }
        assert_eq!(count, 1090);
    }
}

#[test]
fn test_e2e_orderby_live_vars_with_cached_props_labels_and_exists() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create(tmp.path().join("live_vars_e2e.db")).unwrap();
    db.execute(
        "INSERT (A :Person {name: \"Alice\", score: 10}),
                (B :Person {name: \"Bob\", score: 30}),
                (C :Person {name: \"Carol\", score: 20}),
                (A)-[:KNOWS {w: 1}]->(B),
                (B)-[:KNOWS {w: 2}]->(C),
                (C)-[:KNOWS {w: 3}]->(A)",
    )
    .unwrap();

    // OrderBy under Return with cached props, LABELS(), PROPERTIES(), and dead intermediate vars
    let res = db
        .query(
            "MATCH (?a :Person)-[?e :KNOWS]->(?b :Person)
             WHERE ?a.name != \"\"
             ORDER BY ?b.score DESC
             RETURN ?b.score, ?b.name, LABELS(?b), PROPERTIES(?b)",
        )
        .unwrap();
    assert_eq!(res.len(), 3);
    assert_eq!(res.rows()[0].get(0), Some(&Value::Int(30)));
    assert_eq!(res.rows()[0].get(1), Some(&Value::string("Bob")));
    assert_eq!(
        res.rows()[0].get(2),
        Some(&Value::list(vec![Value::string("Person")]))
    );
    let Some(Value::Dict(props)) = res.rows()[0].get(3) else {
        panic!("expected Dict from PROPERTIES(?b)");
    };
    assert_eq!(props.get("name"), Some(&Value::string("Bob")));
    assert_eq!(props.get("score"), Some(&Value::Int(30)));

    // OrderBy + RETURN containing EXISTS (must safely keep correlated vars)
    let res_exists = db
        .query(
            "MATCH (?a :Person)-[?e :KNOWS]->(?b :Person)
             ORDER BY ?b.score DESC
             RETURN ?b.name, EXISTS { (?b)-[:KNOWS]->(?c :Person) WHERE ?c.score == 20 } AS ?has_c",
        )
        .unwrap();
    assert_eq!(res_exists.len(), 3);
    assert_eq!(res_exists.rows()[0].get(0), Some(&Value::string("Bob")));
    assert_eq!(res_exists.rows()[0].get(1), Some(&Value::Bool(true)));
}
