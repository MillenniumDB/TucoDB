use std::collections::BTreeSet;
use std::sync::Arc;

use tempfile::{NamedTempFile, TempDir};

use tucodb::query::executor::binding_iter::{HashJoin, HashJoinKind};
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
