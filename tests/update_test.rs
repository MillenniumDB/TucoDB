use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;

use rust_db::error::Result;
use rust_db::{
    Database, DatabaseConfig, DatabaseError, GraphCatalog, IndexKind, IndexTarget, MutationEvent,
    Params, SecondaryIndex, SecondaryIndexMeta, Value,
};

fn check_all_14_trees(catalog: &GraphCatalog) {
    catalog.node_name.check().unwrap();
    catalog.name_node.check().unwrap();
    catalog.node_label.check().unwrap();
    catalog.label_node.check().unwrap();
    catalog.node_key_value.check().unwrap();
    catalog.key_value_node.check().unwrap();
    catalog.edge_key_value.check().unwrap();
    catalog.key_value_edge.check().unwrap();
    catalog.edge_from_to_label.check().unwrap();
    catalog.from_to_label_edge.check().unwrap();
    catalog.to_label_from_edge.check().unwrap();
    catalog.label_from_to_edge.check().unwrap();
    catalog.label_to_from_edge.check().unwrap();
    catalog.ext2id.check().unwrap();
}

#[derive(Debug)]
struct MockSecondaryIndex {
    meta: SecondaryIndexMeta,
    events: Mutex<Vec<MutationEvent>>,
    commits: Mutex<u32>,
    rollbacks: Mutex<u32>,
}

impl MockSecondaryIndex {
    fn new(name: &str) -> Self {
        Self {
            meta: SecondaryIndexMeta::new(
                name,
                IndexKind::TextTrie,
                IndexTarget::NodeProperty,
                "name",
            ),
            events: Mutex::new(Vec::new()),
            commits: Mutex::new(0),
            rollbacks: Mutex::new(0),
        }
    }
}

impl SecondaryIndex for MockSecondaryIndex {
    fn meta(&self) -> &SecondaryIndexMeta {
        &self.meta
    }

    fn on_event(&self, event: &MutationEvent, _catalog: &GraphCatalog) -> Result<()> {
        self.events.lock().unwrap().push(event.clone());
        Ok(())
    }

    fn on_commit(&self, _catalog: &GraphCatalog) -> Result<()> {
        *self.commits.lock().unwrap() += 1;
        Ok(())
    }

    fn on_rollback(&self, _catalog: &GraphCatalog) -> Result<()> {
        *self.rollbacks.lock().unwrap() += 1;
        Ok(())
    }
}

#[test]
fn test_insert_get_or_create_anonymous_and_typed_node_names() {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. Standalone INSERT with named nodes + edge
    let s1 = db
        .execute(
            r#"INSERT (N1 :Person {name: "Alice", age: 30}), (N2 :Person {name: "Bob", age: 25}), (N1)-[:Knows {since: 2024}]->(N2)"#,
        )
        .unwrap();
    assert_eq!(s1.nodes_created, 2);
    assert_eq!(s1.edges_created, 1);
    assert_eq!(s1.labels_added, 2);
    assert_eq!(s1.properties_set, 5);

    // 2. Get-or-create on existing N1: reuses N1, adds :Admin label & overwrites age
    let s2 = db
        .execute(r#"INSERT (N1 :Admin {age: 31, role: "owner"})"#)
        .unwrap();
    assert_eq!(s2.nodes_created, 0);
    assert_eq!(s2.labels_added, 1);
    assert_eq!(s2.properties_set, 2);
    assert_eq!(db.stats().unwrap().node_count, 2);

    let alice = db
        .query("MATCH (?n :Person {name: \"Alice\"}) RETURN ?n, LABELS(?n) AS ?lbls, ?n.age AS ?age, ?n.role AS ?role")
        .unwrap();
    assert_eq!(alice.len(), 1);
    assert_eq!(alice.rows()[0].get_by_name("age"), Some(&Value::Int(31)));
    assert_eq!(
        alice.rows()[0].get_by_name("role"),
        Some(&Value::from("owner"))
    );
    assert_eq!(
        alice.rows()[0].get_by_name("lbls"),
        Some(&Value::List(vec![Value::from("Admin"), Value::from("Person")]))
    );

    // 3. Anonymous nodes auto-generate `_n<id>` and connect properly in chained edges
    let s3 = db
        .execute(r#"INSERT (:Anon {tag: "left"})-[:Linked]->(:Anon {tag: "right"})"#)
        .unwrap();
    assert_eq!(s3.nodes_created, 2);
    assert_eq!(s3.edges_created, 1);

    let anon_edge = db
        .query("MATCH (?a :Anon)-[:Linked]->(?b :Anon) RETURN ?a.tag AS ?l, ?b.tag AS ?r")
        .unwrap();
    assert_eq!(anon_edge.len(), 1);
    assert_eq!(anon_edge.rows()[0].get_by_name("l"), Some(&Value::from("left")));
    assert_eq!(anon_edge.rows()[0].get_by_name("r"), Some(&Value::from("right")));

    // 4. Typed node names (HEX, UUID, _n<uint64>, quoted string)
    db.execute(
        r#"INSERT (0xFACADE :HexNode), (123e4567-e89b-12d3-a456-426614174000 :UuidNode), (_n999 :UintNode), ("Space Name" :QuotedNode)"#,
    )
    .unwrap();
    assert_eq!(
        db.query("MATCH (0xfacade :HexNode) RETURN 0xfacade").unwrap().len(),
        1
    );
    assert_eq!(
        db.query("MATCH (123e4567-e89b-12d3-a456-426614174000 :UuidNode) RETURN 123e4567-e89b-12d3-a456-426614174000")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.query("MATCH (_n999 :UintNode) RETURN _n999").unwrap().len(),
        1
    );
    assert_eq!(
        db.query("MATCH (\"Space Name\" :QuotedNode) RETURN \"Space Name\"")
            .unwrap()
            .len(),
        1
    );

    check_all_14_trees(db.catalog());
}

#[test]
fn test_set_remove_params_and_halloween_safety() {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let mut meta = BTreeMap::new();
    meta.insert("tier".to_string(), Value::from("gold"));

    let params = Params::new()
        .set("name", "Alice")
        .set("age", 30i64)
        .set("meta", Value::Dict(meta.clone()));

    db.execute_with_params(
        "INSERT (N1 :Person :Draft {name: $name, age: $age, meta: $meta, temp: \"drop_me\"})",
        &params,
    )
    .unwrap();

    // 1. SET using lazy property not referenced in WHERE (also verifies Halloween-safe materialization)
    db.execute_with_params(
        "MATCH (?p :Person) SET ?p.age = ?p.age + $delta, ?p :Verified",
        &Params::new().set("delta", 5i64),
    )
    .unwrap();

    let res = db
        .query("MATCH (?p :Person) RETURN ?p.age AS ?age, LABELS(?p) AS ?lbls")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get_by_name("age"), Some(&Value::Int(35)));
    assert_eq!(
        res.rows()[0].get_by_name("lbls"),
        Some(&Value::List(vec![
            Value::from("Draft"),
            Value::from("Person"),
            Value::from("Verified"),
        ]))
    );

    // 2. Verify old property value (30) was removed from key_value_node index too!
    assert!(
        db.query("MATCH (?p :Person {age: 30}) RETURN ?p")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.query("MATCH (?p :Person {age: 35}) RETURN ?p")
            .unwrap()
            .len(),
        1
    );

    // 3. SET = NULL removes property; REMOVE removes property and label
    db.execute("MATCH (?p :Person) SET ?p.temp = NULL REMOVE ?p.meta, ?p :Draft")
        .unwrap();

    let after = db
        .query("MATCH (?p :Person) RETURN ?p.temp AS ?t, ?p.meta AS ?m, LABELS(?p) AS ?lbls")
        .unwrap();
    assert_eq!(after.rows()[0].get_by_name("t"), Some(&Value::Null));
    assert_eq!(after.rows()[0].get_by_name("m"), Some(&Value::Null));
    assert_eq!(
        after.rows()[0].get_by_name("lbls"),
        Some(&Value::List(vec![
            Value::from("Person"),
            Value::from("Verified"),
        ]))
    );

    // 4. MATCH ... INSERT edge + SET/REMOVE edge property
    db.execute("INSERT (N2 :Person {name: \"Bob\"})").unwrap();
    db.execute_with_params(
        "MATCH (?a :Person {name: \"Alice\"}), (?b :Person {name: \"Bob\"}) INSERT (?a)-[:Knows {weight: $w}]->(?b)",
        &Params::new().set("w", -1.5f64),
    )
    .unwrap();
    db.execute("MATCH (?a)-[?e :Knows]->(?b) SET ?e.weight = 2.5")
        .unwrap();
    let e_res = db
        .query("MATCH (?a)-[?e :Knows]->(?b) RETURN ?e.weight AS ?w")
        .unwrap();
    assert_eq!(e_res.len(), 1);
    assert_eq!(e_res.rows()[0].get_by_name("w"), Some(&Value::Double(2.5)));

    db.execute("MATCH (?a)-[?e :Knows]->(?b) REMOVE ?e.weight")
        .unwrap();
    let e_after = db
        .query("MATCH (?a)-[?e :Knows]->(?b) RETURN ?e.weight AS ?w")
        .unwrap();
    assert_eq!(e_after.rows()[0].get_by_name("w"), Some(&Value::Null));

    check_all_14_trees(db.catalog());
}

#[test]
fn test_delete_edge_constraint_detach_delete_and_self_loops() {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Build graph with outgoing, incoming, AND self-loop edges on N1
    db.execute(
        r#"INSERT (N1 :Person {name: "Alice"}), (N2 :Person {name: "Bob"}),
                  (N1)-[:Knows {since: 2020}]->(N2),
                  (N2)-[:Follows]->(N1),
                  (N1)-[:SelfRef {note: "loop"}]->(N1)"#,
    )
    .unwrap();
    assert_eq!(db.stats().unwrap().node_count, 2);
    assert_eq!(db.stats().unwrap().edge_count, 3);

    // 1. Plain DELETE on a node with incident edges must fail with NodeHasEdges AND roll back!
    let err = db.execute(
        r#"MATCH (?p :Person {name: "Alice"}) SET ?p.marked = true DELETE ?p"#,
    );
    assert!(matches!(err, Err(DatabaseError::NodeHasEdges(_))));
    // Verify SET ?p.marked = true was atomically rolled back!
    let check_rollback = db
        .query("MATCH (?p :Person {name: \"Alice\"}) RETURN ?p.marked AS ?m")
        .unwrap();
    assert_eq!(check_rollback.rows()[0].get_by_name("m"), Some(&Value::Null));
    assert_eq!(db.stats().unwrap().node_count, 2);
    assert_eq!(db.stats().unwrap().edge_count, 3);

    // 2. DETACH DELETE cascades to outgoing, incoming, AND self-loop edges cleanly
    let summary = db
        .execute("MATCH (?p :Person {name: \"Alice\"}) DETACH DELETE ?p")
        .unwrap();
    assert_eq!(summary.nodes_deleted, 1);
    assert_eq!(summary.edges_deleted, 3);
    assert_eq!(summary.labels_removed, 1);
    assert_eq!(summary.properties_removed, 3); // Alice.name + Knows.since + SelfRef.note

    let stats = db.stats().unwrap();
    assert_eq!(stats.node_count, 1);
    assert_eq!(stats.edge_count, 0);
    assert_eq!(stats.node_label_count, 1);
    assert_eq!(stats.node_key_count, 1);
    assert_eq!(stats.edge_key_count, 0);

    // 3. Now Bob has no incident edges, so plain DELETE succeeds!
    let bob_del = db
        .execute("MATCH (?p :Person {name: \"Bob\"}) DELETE ?p")
        .unwrap();
    assert_eq!(bob_del.nodes_deleted, 1);
    assert_eq!(db.stats().unwrap().node_count, 0);
    assert!(db.query("MATCH (?p) RETURN ?p").unwrap().is_empty());

    // 4. Subsequent INSERT allocates fresh monotonic NodeId without colliding with deleted IDs
    db.execute("INSERT (N1 :Person {name: \"AliceReborn\"})")
        .unwrap();
    assert_eq!(db.stats().unwrap().node_count, 1);
    let reborn = db
        .query("MATCH (?p :Person) RETURN ?p.name AS ?name")
        .unwrap();
    assert_eq!(reborn.len(), 1);
    assert_eq!(
        reborn.rows()[0].get_by_name("name"),
        Some(&Value::from("AliceReborn"))
    );

    check_all_14_trees(db.catalog());
}

#[test]
fn test_secondary_index_mutation_hooks_on_commit_and_rollback() {
    let tmp = NamedTempFile::new().unwrap();
    let db = Database::create_with_config(
        tmp.path(),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let hook = Arc::new(MockSecondaryIndex::new("mock_name_trie"));
    db.attach_index_hook(hook.clone());

    // 1. Committed mutation emits exact events + on_commit
    db.execute(r#"INSERT (N1 :Person {name: "Alice"}), (N2 :Person {name: "Bob"}), (N1)-[:Knows]->(N2)"#)
        .unwrap();
    db.execute(r#"MATCH (?p :Person {name: "Alice"}) SET ?p.name = "Alicia""#).unwrap();

    assert_eq!(*hook.commits.lock().unwrap(), 2);
    assert_eq!(*hook.rollbacks.lock().unwrap(), 0);
    {
        let evs = hook.events.lock().unwrap();
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::NodeCreated { .. })));
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::EdgeCreated { .. })));
        assert!(evs.iter().any(|e| matches!(
            e,
            MutationEvent::NodePropertySet { key, old_value: Some(old), new_value, .. }
                if key == "name" && old == &Value::from("Alice") && new_value == &Value::from("Alicia")
        )));
    }

    // 2. Rolled-back transaction calls on_rollback
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute(r#"INSERT (N3 :Person {name: "Ghost"})"#).unwrap();
        tx.rollback().unwrap();
    }
    assert_eq!(*hook.rollbacks.lock().unwrap(), 1);

    // 3. DETACH DELETE emits EdgeDeleted, NodeLabelRemoved, NodePropertyRemoved, NodeDeleted
    hook.events.lock().unwrap().clear();
    db.execute(r#"MATCH (?p :Person {name: "Alicia"}) DETACH DELETE ?p"#)
        .unwrap();
    {
        let evs = hook.events.lock().unwrap();
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::EdgeDeleted { .. })));
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::NodeLabelRemoved { .. })));
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::NodePropertyRemoved { .. })));
        assert!(evs.iter().any(|e| matches!(e, MutationEvent::NodeDeleted { .. })));
    }

    check_all_14_trees(db.catalog());
}
