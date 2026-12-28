use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tempfile::TempDir;

use tucodb::error::Result;
use tucodb::{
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
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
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
        Some(&Value::List(vec![
            Value::from("Admin"),
            Value::from("Person")
        ]))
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
    assert_eq!(
        anon_edge.rows()[0].get_by_name("l"),
        Some(&Value::from("left"))
    );
    assert_eq!(
        anon_edge.rows()[0].get_by_name("r"),
        Some(&Value::from("right"))
    );

    // 4. Typed node names (HEX, UUID, _n<uint64>, quoted string)
    db.execute(
        r#"INSERT (0xFACADE :HexNode), (123e4567-e89b-12d3-a456-426614174000 :UuidNode), (_n999 :UintNode), ("Space Name" :QuotedNode)"#,
    )
    .unwrap();
    assert_eq!(
        db.query("MATCH (0xfacade :HexNode) RETURN 0xfacade")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.query("MATCH (123e4567-e89b-12d3-a456-426614174000 :UuidNode) RETURN 123e4567-e89b-12d3-a456-426614174000")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.query("MATCH (_n999 :UintNode) RETURN _n999")
            .unwrap()
            .len(),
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
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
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
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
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
    let err = db.execute(r#"MATCH (?p :Person {name: "Alice"}) SET ?p.marked = true DELETE ?p"#);
    assert!(matches!(err, Err(DatabaseError::NodeHasEdges(_))));
    // Verify SET ?p.marked = true was atomically rolled back!
    let check_rollback = db
        .query("MATCH (?p :Person {name: \"Alice\"}) RETURN ?p.marked AS ?m")
        .unwrap();
    assert_eq!(
        check_rollback.rows()[0].get_by_name("m"),
        Some(&Value::Null)
    );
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
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    let hook = Arc::new(MockSecondaryIndex::new("mock_name_trie"));
    db.attach_index_hook(hook.clone());

    // 1. Committed mutation emits exact events + on_commit
    db.execute(
        r#"INSERT (N1 :Person {name: "Alice"}), (N2 :Person {name: "Bob"}), (N1)-[:Knows]->(N2)"#,
    )
    .unwrap();
    db.execute(r#"MATCH (?p :Person {name: "Alice"}) SET ?p.name = "Alicia""#)
        .unwrap();

    assert_eq!(*hook.commits.lock().unwrap(), 2);
    assert_eq!(*hook.rollbacks.lock().unwrap(), 0);
    {
        let evs = hook.events.lock().unwrap();
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::NodeCreated { .. }))
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::EdgeCreated { .. }))
        );
        assert!(evs.iter().any(|e| matches!(
            e,
            MutationEvent::NodePropertySet { key, old_value: Some(old), new_value, .. }
                if key == "name" && old == &Value::from("Alice") && new_value == &Value::from("Alicia")
        )));
    }

    // 2. Rolled-back transaction calls on_rollback
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute(r#"INSERT (N3 :Person {name: "Ghost"})"#)
            .unwrap();
        tx.rollback().unwrap();
    }
    assert_eq!(*hook.rollbacks.lock().unwrap(), 1);

    // 3. DETACH DELETE emits EdgeDeleted, NodeLabelRemoved, NodePropertyRemoved, NodeDeleted
    hook.events.lock().unwrap().clear();
    db.execute(r#"MATCH (?p :Person {name: "Alicia"}) DETACH DELETE ?p"#)
        .unwrap();
    {
        let evs = hook.events.lock().unwrap();
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::EdgeDeleted { .. }))
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::NodeLabelRemoved { .. }))
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::NodePropertyRemoved { .. }))
        );
        assert!(
            evs.iter()
                .any(|e| matches!(e, MutationEvent::NodeDeleted { .. }))
        );
    }

    check_all_14_trees(db.catalog());
}

#[test]
fn test_direct_delete_by_node_name_and_edge_id() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // Insert named, typed, and connected nodes
    db.execute(
        r#"INSERT (X1 :Isolated {tag: "solo"}),
                  (X2 :Person {name: "Alice"}),
                  (X3 :Person {name: "Bob"}),
                  (X2)-[:Knows {since: 2024}]->(X3),
                  (X3)-[:SelfRef]->(X3),
                  (_n99 :Uint),
                  ("quoted node" :Quoted),
                  (0xCAFE :HexNode),
                  (550e8400-e29b-41d4-a716-446655440000 :UuidNode)"#,
    )
    .unwrap();
    assert_eq!(db.stats().unwrap().node_count, 7);
    assert_eq!(db.stats().unwrap().edge_count, 2);

    // 1. Direct DELETE on isolated node X1
    let s1 = db.execute("DELETE X1").unwrap();
    assert_eq!(s1.nodes_deleted, 1);
    assert_eq!(s1.labels_removed, 1);
    assert_eq!(s1.properties_removed, 1);
    assert_eq!(db.stats().unwrap().node_count, 6);

    // 2. Direct DELETE on connected node X2 fails with NodeHasEdges
    let err = db.execute("DELETE X2");
    assert!(matches!(err, Err(DatabaseError::NodeHasEdges(_))));
    assert_eq!(db.stats().unwrap().node_count, 6);
    assert_eq!(db.stats().unwrap().edge_count, 2);

    // 3. Edge IDs > 48 bits must NOT truncate to _e0
    let noop_big = db.execute("DELETE _e281474976710656").unwrap();
    assert_eq!(noop_big.edges_deleted, 0);
    assert_eq!(db.stats().unwrap().edge_count, 2);

    // 4. Direct DELETE _e0 deletes the Knows edge; then X2 becomes isolated and DELETE X2 succeeds
    let s_edge = db.execute("DELETE _e0").unwrap();
    assert_eq!(s_edge.edges_deleted, 1);
    assert_eq!(s_edge.properties_removed, 1);
    assert_eq!(db.stats().unwrap().edge_count, 1);

    let s_x2 = db.execute("DELETE X2").unwrap();
    assert_eq!(s_x2.nodes_deleted, 1);
    assert_eq!(db.stats().unwrap().node_count, 5);

    // 5. Direct DETACH DELETE X3 cascades its self-loop edge _e1
    let s_x3 = db.execute("DETACH DELETE X3").unwrap();
    assert_eq!(s_x3.nodes_deleted, 1);
    assert_eq!(s_x3.edges_deleted, 1);
    assert_eq!(db.stats().unwrap().node_count, 4);
    assert_eq!(db.stats().unwrap().edge_count, 0);

    // 6. Direct DELETE with typed node names (uint64, quoted string, hex, UUID) in one statement
    let s_typed = db
        .execute(r#"DELETE _n99, "quoted node", 0xCAFE, 550e8400-e29b-41d4-a716-446655440000"#)
        .unwrap();
    assert_eq!(s_typed.nodes_deleted, 4);
    assert_eq!(db.stats().unwrap().node_count, 0);

    // 7. Non-existent targets are clean no-ops
    let s_missing = db.execute("DELETE DoesNotExist, _e999999").unwrap();
    assert!(s_missing.is_empty());

    // 8. Chained INSERT + direct DELETE in a single statement, and duplicate target dedup
    let s_chain = db.execute("INSERT (Z1 :Tmp) DELETE Z1, Z1").unwrap();
    assert_eq!(s_chain.nodes_created, 1);
    assert_eq!(s_chain.nodes_deleted, 1);
    assert_eq!(db.stats().unwrap().node_count, 0);

    // 9. Mixed edge + node deletion in order (`DELETE _e<id>, NodeName`)
    db.execute("INSERT (A1), (A2), (A1)-[:Link]->(A2)").unwrap();
    let edge_rows = db
        .query("MATCH (A1)-[?e :Link]->(A2) RETURN ?e AS ?e")
        .unwrap();
    let eid = match edge_rows.rows()[0].get_by_name("e") {
        Some(Value::Edge(e)) => e.id,
        other => panic!("Expected Edge value, got {:?}", other),
    };
    let s_mixed = db.execute(&format!("DELETE _e{}, A1, A2", eid)).unwrap();
    assert_eq!(s_mixed.edges_deleted, 1);
    assert_eq!(s_mixed.nodes_deleted, 2);
    assert_eq!(db.stats().unwrap().node_count, 0);
    assert_eq!(db.stats().unwrap().edge_count, 0);

    check_all_14_trees(db.catalog());
}

// ---------------------------------------------------------------------------------------------
// Updates must never write onto entities deleted earlier in the statement (findings E1, E2)
// ---------------------------------------------------------------------------------------------

fn fresh_db() -> (TempDir, Database) {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("upd.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    db.execute(
        r#"INSERT (H :Hub), (T1 :T), (T2 :T), (T3 :T),
           (H)-[:E {w: 1}]->(T1), (H)-[:E {w: 2}]->(T2), (T3)-[:E {w: 3}]->(H)"#,
    )
    .unwrap();
    (tmp, db)
}

/// E1: DETACH DELETE removes incident edges; SET/REMOVE on those edges later in the same
/// statement (also from other rows) must be skipped and leave no orphan index entries.
#[test]
fn test_set_and_remove_on_edges_removed_by_detach_delete_are_skipped() {
    let (_tmp, db) = fresh_db();
    let edge_keys_before = db.stats().unwrap().edge_key_count;
    assert_eq!(edge_keys_before, 3);

    let s = db
        .execute("MATCH (?h :Hub)-[?e :E]->(?t) DETACH DELETE ?h SET ?e.w = 7, ?e.extra = 1")
        .unwrap();
    assert_eq!(s.nodes_deleted, 1);
    assert_eq!(s.edges_deleted, 3);
    assert_eq!(s.properties_set, 0);
    // Only the deleted edges' own properties were removed.
    assert_eq!(s.properties_removed, 3);

    let stats = db.stats().unwrap();
    assert_eq!(stats.edge_count, 0);
    assert_eq!(stats.edge_key_count, 0, "orphan edge property entries");
    check_all_14_trees(db.catalog());
    assert!(
        db.query("MATCH (?a)-[?e {w: 7}]->(?b) RETURN ?e")
            .unwrap()
            .is_empty()
    );

    let (_tmp, db) = fresh_db();
    let s = db
        .execute("MATCH (?h :Hub)-[?e :E]->(?t) DETACH DELETE ?h REMOVE ?e.w")
        .unwrap();
    assert_eq!(s.properties_removed, 3, "removed with the edges, not twice");
    assert_eq!(db.stats().unwrap().edge_key_count, 0);
}

/// E2: INSERT through a variable bound to a node deleted earlier in the statement fails and
/// the whole statement is rolled back.
#[test]
fn test_insert_onto_node_deleted_in_same_statement_errors_and_rolls_back() {
    for stmt in [
        "MATCH (?a :Hub) DETACH DELETE ?a INSERT (?a :Zombie {w: 1})",
        "MATCH (?a :Hub) DETACH DELETE ?a INSERT (?a)-[:E]->(T1)",
        "MATCH (?a :Hub) DETACH DELETE ?a INSERT (T1)-[:E]->(?a)",
    ] {
        let (_tmp, db) = fresh_db();
        let err = db.execute(stmt).unwrap_err();
        assert!(
            err.to_string()
                .contains("deleted earlier in this statement"),
            "{stmt}: {err}"
        );
        // Rolled back: the hub and its edges are intact, no ghost label was written.
        assert_eq!(db.query("MATCH (?a :Hub) RETURN ?a").unwrap().len(), 1);
        assert!(db.query("MATCH (?a :Zombie) RETURN ?a").unwrap().is_empty());
        let stats = db.stats().unwrap();
        assert_eq!((stats.node_count, stats.edge_count), (4, 3), "{stmt}");
        check_all_14_trees(db.catalog());
    }

    // Re-creating a node *by name* after deleting it is still allowed.
    let (_tmp, db) = fresh_db();
    db.execute("MATCH (?a :Hub) DETACH DELETE ?a INSERT (H :Reborn)")
        .unwrap();
    assert_eq!(db.query("MATCH (?a :Reborn) RETURN ?a").unwrap().len(), 1);
    assert!(db.query("MATCH (?a :Hub) RETURN ?a").unwrap().is_empty());
}

/// Catalog API guard: mutations on a node or edge that no longer exists return
/// `EntityNotFound` instead of writing orphan records (stale IDs held by API users).
#[test]
fn test_catalog_mutations_on_deleted_entities_return_entity_not_found() {
    let (_tmp, db) = fresh_db();
    let catalog = db.catalog().clone();
    let row = db
        .query("MATCH (?h :Hub)-[?e]->(?t) RETURN ?h, ?e LIMIT 1")
        .unwrap();
    let (Some(Value::Node(hub)), Some(Value::Edge(edge))) =
        (row.rows()[0].get(0).cloned(), row.rows()[0].get(1).cloned())
    else {
        panic!("unexpected row");
    };
    db.execute("MATCH (?h :Hub) DETACH DELETE ?h").unwrap();

    let mut tx = db.begin_write().unwrap();
    let not_found = |r: Result<()>| {
        assert!(
            matches!(r, Err(DatabaseError::EntityNotFound(_))),
            "expected EntityNotFound, got {r:?}"
        )
    };
    not_found(catalog.add_node_label(hub, "X").map(|_| ()));
    not_found(catalog.remove_node_label(hub, "Hub").map(|_| ()));
    not_found(
        catalog
            .set_node_property(hub, "k", &Value::Int(1))
            .map(|_| ()),
    );
    not_found(
        catalog
            .set_node_property(hub, "k", &Value::Null)
            .map(|_| ()),
    );
    not_found(catalog.remove_node_property(hub, "k").map(|_| ()));
    not_found(
        catalog
            .set_edge_property(edge, "w", &Value::Int(1))
            .map(|_| ()),
    );
    not_found(catalog.remove_edge_property(edge, "w").map(|_| ()));
    tx.execute("INSERT (OK :Fine)").unwrap();
    tx.commit().unwrap();

    let stats = db.stats().unwrap();
    assert_eq!((stats.node_key_count, stats.edge_key_count), (0, 0));
    check_all_14_trees(db.catalog());
}
