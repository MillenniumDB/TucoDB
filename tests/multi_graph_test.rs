use std::collections::BTreeMap;
use std::sync::Arc;

use tucodb::{Database, DatabaseConfig, GraphWorkspace, NodeName, Params, ResolvedValue, Vfs};

fn mem_db(name: &str) -> Arc<Database> {
    Arc::new(
        Database::create_with_config(
            name,
            DatabaseConfig::default()
                .with_vfs(Vfs::memory())
                .with_buffer_pool_bytes(32 * 4096)
                .with_lock_file(false),
        )
        .unwrap(),
    )
}

/// Builds the 3 sample graphs (`social`, `finance`, `hr`) from `docs/dev/multi_graph_guide.md`.
fn sample_workspace() -> GraphWorkspace {
    let social = mem_db("social.db");
    social
        .execute(
            r#"INSERT
            (Ada   :Person {name: "Ada Lovelace",   city: "London",   bio: "analytical engine pioneer"}),
            (Alan  :Person {name: "Alan Turing",    city: "London",   email: "alan@bletchley.uk"}),
            (Grace :Person {name: "Grace Hopper",   city: "New York", verified: false}),
            (Linus :Person {name: "Linus Torvalds", city: "Portland"}),
            (Ada)-[:Knows {since: 1940}]->(Alan),
            (Alan)-[:Knows {since: 1944}]->(Grace),
            (Grace)-[:Knows {since: 1991}]->(Linus)"#,
        )
        .unwrap();

    let finance = mem_db("finance.db");
    finance
        .execute(
            r#"INSERT
            (Ada   :Customer {name: "A. Lovelace",  tier: "gold",   risk: 0.0, balance: 5000}),
            (Alan  :Customer {                      tier: "silver", risk: 0.2, balance: 1200}),
            (Grace :Customer {name: "G. M. Hopper", tier: "gold",   risk: 0.1, balance: 8000, verified: true}),
            (BankX :Merchant {name: "Bank X"}),
            (Blank),
            (Ada)-[:Paid {amount: 250, year: 1941}]->(Alan),
            (Alan)-[:Paid {amount: 900, year: 1945}]->(Grace),
            (Grace)-[:Paid {amount: 400, year: 1950}]->(BankX)"#,
        )
        .unwrap();

    let hr = mem_db("hr.db");
    hr.execute(
        r#"INSERT
        (Ada   :Employee {name: "Ada Byron",      dept: "R&D"}),
        (Grace :Employee {name: "Admiral Hopper", dept: "Systems"})"#,
    )
    .unwrap();

    let ws = GraphWorkspace::new();
    ws.attach("social", social).unwrap();
    ws.attach("finance", finance).unwrap();
    ws.attach("hr", hr).unwrap();
    ws.set_default("social").unwrap();
    ws
}

fn node_str(val: &ResolvedValue) -> &str {
    match val {
        ResolvedValue::Node(n) => match &n.name {
            NodeName::String(s) => s.as_str(),
            other => panic!("expected String NodeName, got {other:?}"),
        },
        other => panic!("expected ResolvedValue::Node, got {other:?}"),
    }
}

#[test]
fn test_single_graph_use_keeps_plain_edges_without_at_graph() {
    let ws = sample_workspace();
    let res = ws
        .query("USE finance MATCH (?a :Customer)-[?tx :Paid]->(?b) RETURN ?a, ?tx, ?tx.amount ORDER BY ?tx.amount ASC")
        .unwrap();
    assert_eq!(res.len(), 3);
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Ada");
    // Single-graph query: edge has NO @graph suffix (ResolvedValue::Edge, not ScopedEdge).
    assert!(matches!(res.get(0, 1), Some(ResolvedValue::Edge(_))));
    assert_eq!(res.get(0, 2), Some(&ResolvedValue::Int(250)));
}

#[test]
fn test_cross_graph_inner_join_and_scoped_edge_output() {
    let ws = sample_workspace();
    let res = ws
        .query(
            r#"MATCH
                 GRAPH social  { (?a :Person)-[:Knows]->(?b :Person) },
                 GRAPH finance { (?a)-[?tx :Paid]->(?b) }
               RETURN ?a, ?b,
                      ?a@social.name AS ?from_name,
                      ?b@social.name AS ?to_name,
                      ?tx@finance.amount AS ?amount,
                      ?tx,
                      STR(?tx) AS ?tx_str
               ORDER BY ?amount DESC"#,
        )
        .unwrap();

    assert_eq!(res.len(), 2);
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Alan");
    assert_eq!(node_str(res.get(0, 1).unwrap()), "Grace");
    assert_eq!(
        res.get(0, 2),
        Some(&ResolvedValue::String("Alan Turing".into()))
    );
    assert_eq!(
        res.get(0, 3),
        Some(&ResolvedValue::String("Grace Hopper".into()))
    );
    assert_eq!(res.get(0, 4), Some(&ResolvedValue::Int(900)));
    assert!(matches!(
        res.get(0, 5),
        Some(ResolvedValue::ScopedEdge { graph, .. }) if graph.as_ref() == "finance"
    ));
    assert!(matches!(
        res.get(0, 6),
        Some(ResolvedValue::String(s)) if s.ends_with("@finance")
    ));

    assert_eq!(node_str(res.get(1, 0).unwrap()), "Ada");
    assert_eq!(node_str(res.get(1, 1).unwrap()), "Alan");
    assert_eq!(res.get(1, 4), Some(&ResolvedValue::Int(250)));
}

#[test]
fn test_three_graph_optional_coalesce_priority_and_falsy_values() {
    let ws = sample_workspace();
    let res = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               OPTIONAL { GRAPH finance { (?p) } }
               OPTIONAL { GRAPH hr      { (?p) } }
               LET ?display_name = COALESCE(?p@hr.name, ?p@finance.name, ?p@social.name, "Unknown")
               LET ?tier         = COALESCE(?p@finance.tier, "none")
               LET ?risk         = COALESCE(?p@finance.risk, 1.0)
               LET ?verified     = COALESCE(?p@social.verified, ?p@finance.verified)
               RETURN ?p, ?display_name, ?tier, ?risk, ?verified, ?p@social.city AS ?city
               ORDER BY ?p ASC"#,
        )
        .unwrap();

    assert_eq!(res.len(), 4);
    let rows: Vec<_> = (0..4)
        .map(|i| {
            (
                node_str(res.get(i, 0).unwrap()).to_string(),
                res.get(i, 1).unwrap().clone(),
                res.get(i, 2).unwrap().clone(),
                res.get(i, 3).unwrap().clone(),
                res.get(i, 4).unwrap().clone(),
            )
        })
        .collect();

    assert_eq!(
        rows,
        vec![
            (
                "Ada".into(),
                ResolvedValue::String("Ada Byron".into()),
                ResolvedValue::String("gold".into()),
                // 0.0 is non-null falsy -> preserved by COALESCE!
                ResolvedValue::Double(0.0),
                ResolvedValue::Null,
            ),
            (
                "Alan".into(),
                // Alan has no name in hr or finance -> falls back to social
                ResolvedValue::String("Alan Turing".into()),
                ResolvedValue::String("silver".into()),
                ResolvedValue::Double(0.2),
                ResolvedValue::Null,
            ),
            (
                "Grace".into(),
                ResolvedValue::String("Admiral Hopper".into()),
                ResolvedValue::String("gold".into()),
                ResolvedValue::Double(0.1),
                // Grace has verified:false in social -> preserved over finance's true!
                ResolvedValue::Bool(false),
            ),
            (
                "Linus".into(),
                ResolvedValue::String("Linus Torvalds".into()),
                ResolvedValue::String("none".into()),
                ResolvedValue::Double(1.0),
                ResolvedValue::Null,
            ),
        ]
    );
}

#[test]
fn test_direct_at_enrichment_missing_nodes_and_labels_properties_border_cases() {
    let ws = sample_workspace();
    // Direct @finance lookup without a GRAPH block
    let res = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               RETURN ?p, ?p@social.name AS ?name, ?p@finance.tier AS ?tier,
                      LABELS(?p@finance) AS ?fin_labels,
                      PROPERTIES(?p@finance) AS ?fin_props,
                      COALESCE(LABELS(?p@finance), LABELS(?p@social)) AS ?prio_labels
               ORDER BY ?p ASC"#,
        )
        .unwrap();

    assert_eq!(res.len(), 4);
    // Linus is absent from finance -> tier, LABELS, PROPERTIES are all Null; COALESCE falls back!
    assert_eq!(node_str(res.get(3, 0).unwrap()), "Linus");
    assert_eq!(res.get(3, 2), Some(&ResolvedValue::Null));
    assert_eq!(res.get(3, 3), Some(&ResolvedValue::Null));
    assert_eq!(res.get(3, 4), Some(&ResolvedValue::Null));
    assert_eq!(
        res.get(3, 5),
        Some(&ResolvedValue::List(vec![ResolvedValue::String(
            "Person".into()
        )]))
    );

    // Blank exists in finance with 0 labels and 0 properties -> [] and {} (NOT null!)
    let blank = ws
        .query(
            r#"RETURN LABELS(Blank@finance) AS ?bl,
                      PROPERTIES(Blank@finance) AS ?bp,
                      COALESCE(LABELS(Blank@finance), LABELS(Ada@social)) AS ?bl_coal,
                      LABELS(Linus@finance) AS ?missing_l"#,
        )
        .unwrap();
    assert_eq!(blank.get(0, 0), Some(&ResolvedValue::List(vec![])));
    assert_eq!(blank.get(0, 1), Some(&ResolvedValue::Dict(BTreeMap::new())));
    // [] is non-null, so COALESCE returns [] rather than falling through!
    assert_eq!(blank.get(0, 2), Some(&ResolvedValue::List(vec![])));
    assert_eq!(blank.get(0, 3), Some(&ResolvedValue::Null));
}

#[test]
fn test_anti_join_not_exists_and_semi_join_exists_across_graphs() {
    let ws = sample_workspace();
    let never_paid = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE NOT EXISTS { GRAPH finance { (?p)-[:Paid]->(?any) } }
               RETURN ?p, ?p@social.name AS ?name"#,
        )
        .unwrap();
    assert_eq!(never_paid.len(), 1);
    assert_eq!(node_str(never_paid.get(0, 0).unwrap()), "Linus");
    assert_eq!(
        never_paid.get(0, 1),
        Some(&ResolvedValue::String("Linus Torvalds".into()))
    );

    let paid = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE EXISTS { GRAPH finance { (?p)-[:Paid]->(?any) } }
               RETURN ?p
               ORDER BY ?p ASC"#,
        )
        .unwrap();
    let names: Vec<&str> = (0..paid.len())
        .map(|i| node_str(paid.get(i, 0).unwrap()))
        .collect();
    assert_eq!(names, vec!["Ada", "Alan", "Grace"]);

    // Fixed node `(BankX)` only exists in `finance`, NOT in `social`:
    let paid_bank = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE EXISTS { GRAPH finance { (?p)-[:Paid]->(BankX) } }
               RETURN ?p"#,
        )
        .unwrap();
    assert_eq!(paid_bank.len(), 1);
    assert_eq!(node_str(paid_bank.get(0, 0).unwrap()), "Grace");
}

#[test]
fn test_group_by_and_having_across_graphs() {
    let ws = sample_workspace();
    let res = ws
        .query(
            r#"MATCH GRAPH social { (?p :Person) },
                     GRAPH finance { (?p)-[?tx :Paid]->(?m) }
               GROUP BY ?p
               HAVING SUM(?tx@finance.amount) >= 300
               ORDER BY ?total DESC
               RETURN ?p, ?p@social.name AS ?name, SUM(?tx@finance.amount) AS ?total"#,
        )
        .unwrap();
    assert_eq!(res.len(), 2);
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Alan");
    assert_eq!(res.get(0, 2), Some(&ResolvedValue::Int(900)));
    assert_eq!(node_str(res.get(1, 0).unwrap()), "Grace");
    assert_eq!(res.get(1, 2), Some(&ResolvedValue::Int(400)));
}

#[test]
fn test_union_deduplicates_nodes_by_name_and_distinguishes_edges_by_graph() {
    let ws = sample_workspace();
    // UNION deduplicates Ada, Alan, Grace across social & finance by NodeName -> 5 distinct nodes
    let nodes = ws
        .query(
            r#"USE social MATCH (?p :Person) RETURN ?p
               UNION
               USE finance MATCH (?p :Customer) RETURN ?p"#,
        )
        .unwrap();
    assert_eq!(nodes.len(), 4); // Ada, Alan, Grace, Linus

    // UNION of edges: _e0 in social and _e0 in finance MUST NOT collapse into one row!
    let edges = ws
        .query(
            r#"USE social MATCH (?a)-[?e :Knows]->(?b) RETURN ?e
               UNION
               USE finance MATCH (?a)-[?e :Paid]->(?b) RETURN ?e"#,
        )
        .unwrap();
    assert_eq!(edges.len(), 6);
    let soc_count = edges
        .rows()
        .iter()
        .filter(|r| matches!(&r[0], ResolvedValue::ScopedEdge { graph, .. } if graph.as_ref() == "social"))
        .count();
    let fin_count = edges
        .rows()
        .iter()
        .filter(|r| matches!(&r[0], ResolvedValue::ScopedEdge { graph, .. } if graph.as_ref() == "finance"))
        .count();
    assert_eq!(soc_count, 3);
    assert_eq!(fin_count, 3);
}

#[test]
fn test_independent_rpqs_joined_across_graphs() {
    let ws = sample_workspace();
    let res = ws
        .query(
            r#"MATCH
                 GRAPH social  { (Ada)=[ANY SHORTEST ?social_path :Knows+]=>(?mid) },
                 GRAPH finance { (?mid)=[ANY SHORTEST ?pay_path :Paid+]=>(BankX) }
               RETURN ?mid, ?mid@social.name AS ?name, ?social_path, ?pay_path,
                      STR(?pay_path, true) AS ?pay_str
               ORDER BY ?mid ASC"#,
        )
        .unwrap();

    // Alan and Grace are both reachable from Ada in social AND can reach BankX in finance!
    assert_eq!(res.len(), 2);
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Alan");
    assert_eq!(node_str(res.get(1, 0).unwrap()), "Grace");
    assert!(matches!(
        res.get(0, 2),
        Some(ResolvedValue::Path(p)) if p.graph.as_deref() == Some("social")
    ));
    assert!(matches!(
        res.get(0, 3),
        Some(ResolvedValue::Path(p)) if p.graph.as_deref() == Some("finance")
    ));
    assert!(matches!(
        res.get(1, 4),
        Some(ResolvedValue::String(s)) if s.contains("@finance :Paid")
    ));
}

#[test]
fn test_namespaced_graphs_aliases_and_param_graph_names() {
    let ws = GraphWorkspace::new();
    let social = sample_workspace().get("social").unwrap();
    let finance = sample_workspace().get("finance").unwrap();
    ws.attach("org/team/social", social).unwrap();
    ws.attach("org/team/finance", finance).unwrap();

    // Quoted namespaced graphs with aliases
    let res = ws
        .query(
            r#"USE "org/team/social" AS soc
               MATCH (?p :Person)-[:Knows]->(?f),
                     GRAPH "org/team/finance" AS fin { (?p)-[?tx :Paid]->(?f) }
               RETURN ?p@soc.name AS ?name, ?tx@fin.amount AS ?amt, STR(?tx) AS ?tx_str
               ORDER BY ?amt DESC"#,
        )
        .unwrap();
    assert_eq!(res.len(), 2);
    assert_eq!(res.get(0, 1), Some(&ResolvedValue::Int(900)));
    // Canonical graph name quoted in STR(?tx) output (not temporary alias `fin`!)
    assert!(matches!(
        res.get(0, 2),
        Some(ResolvedValue::String(s)) if s.ends_with("@\"org/team/finance\"")
    ));

    // Parameterized graph names ($src, $dst)
    let params = Params::new()
        .set("src", "org/team/social")
        .set("dst", "org/team/finance");
    let res_p = ws
        .query_with_params(
            r#"USE $src
               MATCH (?p :Person)-[:Knows]->(?f),
                     GRAPH $dst { (?p)-[?tx :Paid]->(?f) }
               RETURN ?p@$src.name AS ?name, ?tx@$dst.amount AS ?amt
               ORDER BY ?amt ASC"#,
            &params,
        )
        .unwrap();
    assert_eq!(res_p.len(), 2);
    assert_eq!(
        res_p.get(0, 0),
        Some(&ResolvedValue::String("Ada Lovelace".into()))
    );
    assert_eq!(res_p.get(0, 1), Some(&ResolvedValue::Int(250)));

    // Two distinct $g1/$g2 bound to the SAME graph work cleanly without deadlocking!
    let same_params = Params::new()
        .set("g1", "org/team/social")
        .set("g2", "org/team/social");
    let res_same = ws
        .query_with_params(
            "MATCH GRAPH $g1 { (?a)-[:Knows]->(?b) }, GRAPH $g2 { (?b)-[:Knows]->(?c) }
             RETURN ?a@$g1.name AS ?a_name, ?c@$g2.name AS ?c_name
             ORDER BY ?a_name ASC",
            &same_params,
        )
        .unwrap();
    assert_eq!(res_same.len(), 2);
    assert_eq!(
        res_same.get(0, 0),
        Some(&ResolvedValue::String("Ada Lovelace".into()))
    );
    assert_eq!(
        res_same.get(0, 1),
        Some(&ResolvedValue::String("Grace Hopper".into()))
    );
}

#[test]
fn test_multi_graph_bm25_score_describe_nested_optional_and_explain() {
    let ws = sample_workspace();
    // Create a BM25 index on social.bio
    ws.execute(r#"USE social CREATE BM25 INDEX "bio_bm25" WITH { property: "bio" }"#)
        .unwrap();

    // Score against social's BM25 index while joining with finance!
    let scored = ws
        .query(
            r#"MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p) }
               WHERE BM25_SCORE(?p@social, "bio_bm25", "analytical pioneer") > 0.0
               RETURN ?p, ?p@finance.tier AS ?tier"#,
        )
        .unwrap();
    assert_eq!(scored.len(), 1);
    assert_eq!(node_str(scored.get(0, 0).unwrap()), "Ada");
    assert_eq!(
        scored.get(0, 1),
        Some(&ResolvedValue::String("gold".into()))
    );

    // Qualified DESCRIBE standalone & pipeline
    let desc_ada = ws.query("DESCRIBE LABELS PROPERTIES Ada@finance").unwrap();
    assert_eq!(desc_ada.len(), 1);
    assert_eq!(
        desc_ada.get(0, 0),
        Some(&ResolvedValue::List(vec![ResolvedValue::String(
            "Customer".into()
        )]))
    );

    let desc_pipe = ws
        .query(
            r#"MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p) }
               ORDER BY ?p ASC
               DESCRIBE LABELS ?p@finance LIMIT 2"#,
        )
        .unwrap();
    assert_eq!(desc_pipe.len(), 2);
    assert_eq!(node_str(desc_pipe.get(0, 0).unwrap()), "Ada");
    assert_eq!(
        desc_pipe.get(0, 1),
        Some(&ResolvedValue::List(vec![ResolvedValue::String(
            "Customer".into()
        )]))
    );

    // Nested GRAPH inside OPTIONAL with single-graph inner WHERE
    let nested = ws
        .query(
            r#"MATCH GRAPH social {
                 (?a :Person)-[:Knows]->(?b :Person)
                 WHERE ?a.city == "London"
                 OPTIONAL {
                   GRAPH finance {
                     (?a)-[?tx :Paid]->(?b)
                     WHERE ?tx.amount > 500
                   }
                 }
               }
               RETURN ?a, ?b, ?tx@finance.amount AS ?amt
               ORDER BY ?a ASC"#,
        )
        .unwrap();
    // Ada->Alan (amount 250 <= 500 => amt=null), Alan->Grace (amount 900 > 500 => amt=900)
    assert_eq!(nested.len(), 2);
    assert_eq!(node_str(nested.get(0, 0).unwrap()), "Ada");
    assert_eq!(nested.get(0, 2), Some(&ResolvedValue::Null));
    assert_eq!(node_str(nested.get(1, 0).unwrap()), "Alan");
    assert_eq!(nested.get(1, 2), Some(&ResolvedValue::Int(900)));

    // EXPLAIN ANALYZE prints GraphScope nodes and row count
    let report = ws
        .explain(
            "MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p) } RETURN ?p, ?p@social.name",
            true,
        )
        .unwrap();
    let text = report.to_string();
    assert!(text.contains("GraphScope(social)"), "{text}");
    assert!(text.contains("GraphScope(finance)"), "{text}");
    assert_eq!(report.result_rows, Some(3));
}

#[test]
fn test_cross_graph_etl_updates_and_rollback_isolation() {
    let ws = sample_workspace();
    let prod = mem_db("prod.db");
    ws.attach("prod", Arc::clone(&prod)).unwrap();

    // 1. Copy gold customers from social + finance into prod
    let summary = ws
        .execute(
            r#"USE prod
               MATCH GRAPH social  { (?p :Person) },
                     GRAPH finance { (?p) WHERE ?p.tier == "gold" }
               LET ?name = COALESCE(?p@finance.name, ?p@social.name)
               INSERT (?p :VipCustomer {name: ?name, balance: ?p@finance.balance})"#,
        )
        .unwrap();
    assert_eq!(summary.nodes_created, 2); // Ada and Grace

    let vips = ws
        .query("USE prod MATCH (?v :VipCustomer) RETURN ?v, ?v.name, ?v.balance ORDER BY ?v ASC")
        .unwrap();
    assert_eq!(vips.len(), 2);
    assert_eq!(node_str(vips.get(0, 0).unwrap()), "Ada");
    assert_eq!(
        vips.get(0, 1),
        Some(&ResolvedValue::String("A. Lovelace".into()))
    );
    assert_eq!(vips.get(0, 2), Some(&ResolvedValue::Int(5000)));
    assert_eq!(node_str(vips.get(1, 0).unwrap()), "Grace");
    assert_eq!(vips.get(1, 2), Some(&ResolvedValue::Int(8000)));

    // 2. Update properties in `social` using values from `finance`
    ws.execute(
        r#"USE social
           MATCH (?p :Person), GRAPH finance { (?p) WHERE ?p.tier == "gold" }
           SET ?p.vip = true, ?p.balance_snapshot = ?p@finance.balance"#,
    )
    .unwrap();
    let soc_vips = ws
        .query("USE social MATCH (?p :Person) WHERE ?p.vip == true RETURN ?p, ?p.balance_snapshot ORDER BY ?p ASC")
        .unwrap();
    assert_eq!(soc_vips.len(), 2);
    assert_eq!(soc_vips.get(0, 1), Some(&ResolvedValue::Int(5000)));

    // 3. DELETE in `prod` only affects `prod` and never touches `social` or `finance`
    ws.execute(
        r#"USE prod
           MATCH GRAPH finance { (?p :Customer) WHERE ?p.balance == 5000 }
           DELETE ?p"#,
    )
    .unwrap();
    let vips_after = ws
        .query("USE prod MATCH (?v :VipCustomer) RETURN ?v")
        .unwrap();
    assert_eq!(vips_after.len(), 1);
    assert_eq!(node_str(vips_after.get(0, 0).unwrap()), "Grace");
    // Ada still exists intact in both social and finance!
    assert_eq!(
        ws.query("USE finance MATCH (?p) WHERE ?p == Ada RETURN ?p.balance")
            .unwrap()
            .get(0, 0),
        Some(&ResolvedValue::Int(5000))
    );

    // 4. Failed DELETE (node with incident edges in `social`) rolls back cleanly
    let err =
        ws.execute("USE social MATCH GRAPH finance { (?p) WHERE ?p.tier == \"gold\" } DELETE ?p");
    assert!(err.is_err());
    // All 4 persons still exist in social after rollback
    assert_eq!(
        ws.query("USE social MATCH (?p :Person) RETURN ?p")
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn test_call_subquery_single_graph_top_k_and_optional() {
    // Runs directly on a single `Database` (no GraphWorkspace!) with correlated per-node Top-K.
    let db = mem_db("single_call.db");
    db.execute(
        r#"INSERT
        (Ada   :Person {name: "Ada"}),
        (Alan  :Person {name: "Alan"}),
        (Linus :Person {name: "Linus"}),
        (M1    :Merchant {name: "M1"}),
        (M2    :Merchant {name: "M2"}),
        (M3    :Merchant {name: "M3"}),
        (Ada)-[:Paid {amount: 100}]->(M1),
        (Ada)-[:Paid {amount: 500}]->(M2),
        (Ada)-[:Paid {amount: 300}]->(M3),
        (Alan)-[:Paid {amount: 200}]->(M1),
        (Alan)-[:Paid {amount: 800}]->(M3)"#,
    )
    .unwrap();

    let mut resolver = tucodb::ValueResolver::new(db.catalog());
    let mut cell = |res: &tucodb::QueryResult, r: usize, c: usize| -> ResolvedValue {
        resolver
            .resolve(res.rows()[r].get(c).unwrap().clone())
            .unwrap()
    };

    // Inner CALL { ... } drops Linus (0 payments) and returns Top-2 payments for Ada & Alan.
    let top2 = db
        .query(
            r#"MATCH (?p :Person)
               CALL {
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?m)
                 ORDER BY ?tx.amount DESC
                 RETURN ?m AS ?top_m, ?tx.amount AS ?amt
                 LIMIT 2
               }
               ORDER BY ?p ASC, ?amt DESC
               RETURN ?p, ?p.name, ?top_m, ?amt"#,
        )
        .unwrap();
    assert_eq!(top2.len(), 4);
    assert_eq!(cell(&top2, 0, 1), ResolvedValue::String("Ada".into()));
    assert_eq!(node_str(&cell(&top2, 0, 2)), "M2");
    assert_eq!(cell(&top2, 0, 3), ResolvedValue::Int(500));
    assert_eq!(cell(&top2, 1, 1), ResolvedValue::String("Ada".into()));
    assert_eq!(node_str(&cell(&top2, 1, 2)), "M3");
    assert_eq!(cell(&top2, 1, 3), ResolvedValue::Int(300));
    assert_eq!(cell(&top2, 2, 1), ResolvedValue::String("Alan".into()));
    assert_eq!(node_str(&cell(&top2, 2, 2)), "M3");
    assert_eq!(cell(&top2, 2, 3), ResolvedValue::Int(800));
    assert_eq!(cell(&top2, 3, 1), ResolvedValue::String("Alan".into()));
    assert_eq!(node_str(&cell(&top2, 3, 2)), "M1");
    assert_eq!(cell(&top2, 3, 3), ResolvedValue::Int(200));

    // OPTIONAL CALL { ... } preserves Linus with Null exports!
    let opt = db
        .query(
            r#"MATCH (?p :Person)
               OPTIONAL CALL {
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?m)
                 ORDER BY ?tx.amount DESC
                 RETURN ?m AS ?top_m, ?tx.amount AS ?amt
                 LIMIT 1
               }
               ORDER BY ?p ASC
               RETURN ?p, ?top_m, ?amt"#,
        )
        .unwrap();
    assert_eq!(opt.len(), 3);
    assert_eq!(node_str(&cell(&opt, 0, 0)), "Ada");
    assert_eq!(cell(&opt, 0, 2), ResolvedValue::Int(500));
    assert_eq!(node_str(&cell(&opt, 1, 0)), "Alan");
    assert_eq!(cell(&opt, 1, 2), ResolvedValue::Int(800));
    assert_eq!(node_str(&cell(&opt, 2, 0)), "Linus");
    assert_eq!(cell(&opt, 2, 1), ResolvedValue::Null);
    assert_eq!(cell(&opt, 2, 2), ResolvedValue::Null);
}

#[test]
fn test_call_subquery_correlated_aggregation_across_graphs() {
    let ws = sample_workspace();

    // Example 4 from multi_graph_guide.md:
    // Outer scope stays single-graph `social` (so bare `?p.name` works!), while CALL computes
    // per-person COUNT/SUM inside `finance`, returning (0, null -> 0) even for Linus (absent from finance).
    let query = r#"USE social
        MATCH (?p :Person)
        CALL {
          USE finance
          WITH ?p
          MATCH (?p)-[?tx :Paid]->(?to)
          RETURN COUNT(?tx) AS ?n_tx, SUM(?tx.amount) AS ?total
        }
        ORDER BY ?p ASC
        RETURN ?p, ?p.name AS ?name, ?n_tx, COALESCE(?total, 0) AS ?total_paid"#;

    let res = ws.query(query).unwrap();
    assert_eq!(res.len(), 4);

    // Ada: 1 payment (250)
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Ada");
    assert_eq!(
        res.get(0, 1),
        Some(&ResolvedValue::String("Ada Lovelace".into()))
    );
    assert_eq!(res.get(0, 2), Some(&ResolvedValue::Int(1)));
    assert_eq!(res.get(0, 3), Some(&ResolvedValue::Int(250)));

    // Alan: 1 payment (900)
    assert_eq!(node_str(res.get(1, 0).unwrap()), "Alan");
    assert_eq!(res.get(1, 2), Some(&ResolvedValue::Int(1)));
    assert_eq!(res.get(1, 3), Some(&ResolvedValue::Int(900)));

    // Grace: 1 payment (400)
    assert_eq!(node_str(res.get(2, 0).unwrap()), "Grace");
    assert_eq!(res.get(2, 2), Some(&ResolvedValue::Int(1)));
    assert_eq!(res.get(2, 3), Some(&ResolvedValue::Int(400)));

    // Linus: absent from `finance`, global COUNT/SUM still emits 1 row (0, 0)
    assert_eq!(node_str(res.get(3, 0).unwrap()), "Linus");
    assert_eq!(
        res.get(3, 1),
        Some(&ResolvedValue::String("Linus Torvalds".into()))
    );
    assert_eq!(res.get(3, 2), Some(&ResolvedValue::Int(0)));
    assert_eq!(res.get(3, 3), Some(&ResolvedValue::Int(0)));

    let plan = ws.explain(query, false).unwrap().to_string();
    assert!(plan.contains("CorrelatedApply"), "plan:\n{plan}");
    assert!(plan.contains("GraphScope(social)"), "plan:\n{plan}");
    assert!(plan.contains("GraphScope(finance)"), "plan:\n{plan}");
}

#[test]
fn test_call_subquery_optional_drop_and_variable_isolation() {
    let ws = sample_workspace();

    // Inner CALL drops Linus (absent from finance), while outer `?to` is NOT clobbered by inner `?to`!
    let inner = ws
        .query(
            r#"USE social
               MATCH (?p :Person)-[:Knows]->(?to)
               CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?to)
                 RETURN ?to AS ?payee, ?tx.amount AS ?amt
               }
               ORDER BY ?p ASC
               RETURN ?p, ?to, ?payee, ?amt"#,
        )
        .unwrap();
    assert_eq!(inner.len(), 3);
    // Grace knows Linus in `social`, but paid BankX in `finance` — outer `?to` MUST stay Linus!
    assert_eq!(node_str(inner.get(2, 0).unwrap()), "Grace");
    assert_eq!(node_str(inner.get(2, 1).unwrap()), "Linus");
    assert_eq!(node_str(inner.get(2, 2).unwrap()), "BankX");
    assert_eq!(inner.get(2, 3), Some(&ResolvedValue::Int(400)));

    // OPTIONAL CALL across graphs keeps Linus with Null exports
    let opt = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               OPTIONAL CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?m)
                 ORDER BY ?tx.amount DESC
                 RETURN ?m AS ?top_payee, ?tx.amount AS ?top_amt
                 LIMIT 1
               }
               ORDER BY ?p ASC
               RETURN ?p, ?p.name, ?top_payee, ?top_amt"#,
        )
        .unwrap();
    assert_eq!(opt.len(), 4);
    assert_eq!(node_str(opt.get(3, 0).unwrap()), "Linus");
    assert_eq!(
        opt.get(3, 1),
        Some(&ResolvedValue::String("Linus Torvalds".into()))
    );
    assert_eq!(opt.get(3, 2), Some(&ResolvedValue::Null));
    assert_eq!(opt.get(3, 3), Some(&ResolvedValue::Null));
}

#[test]
fn test_call_subquery_bm25_search_enrichment_without_default_graph() {
    let ws = sample_workspace();
    ws.get("social")
        .unwrap()
        .execute(r#"CREATE BM25 INDEX "bio_bm25" WITH { property: "bio" }"#)
        .unwrap();
    // Test with NO default graph configured (like Example 5 in multi_graph_guide.md!)
    let ws_no_default = GraphWorkspace::new();
    ws_no_default
        .attach("social", ws.get("social").unwrap())
        .unwrap();
    ws_no_default
        .attach("finance", ws.get("finance").unwrap())
        .unwrap();

    let res = ws_no_default
        .query(
            r#"CALL {
                 USE social
                 CALL BM25_SEARCH("bio_bm25", "analytical pioneer", 10)
                 YIELD ?object AS ?p, ?score
                 RETURN ?p, ?score
               }
               OPTIONAL { GRAPH finance { (?p) } }
               RETURN ?p, ?score, ?p@social.name AS ?name, COALESCE(?p@finance.tier, "none") AS ?tier
               ORDER BY ?score DESC"#,
        )
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(node_str(res.get(0, 0).unwrap()), "Ada");
    assert!(matches!(res.get(0, 1), Some(ResolvedValue::Double(s)) if *s > 0.0));
    assert_eq!(
        res.get(0, 2),
        Some(&ResolvedValue::String("Ada Lovelace".into()))
    );
    assert_eq!(res.get(0, 3), Some(&ResolvedValue::String("gold".into())));
}

#[test]
fn test_call_subquery_union_nested_and_etl_write() {
    let ws = sample_workspace();

    // 1. CALL containing UNION across social & finance with WITH ?p
    let union_res = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE ?p == Grace
               CALL {
                 WITH ?p
                 USE social MATCH (?p)-[:Knows]->(?nbr) RETURN ?nbr
                 UNION
                 USE finance MATCH (?p)-[:Paid]->(?nbr) RETURN ?nbr
               }
               ORDER BY ?nbr ASC
               RETURN ?p, ?nbr"#,
        )
        .unwrap();
    let nbrs: Vec<&str> = (0..union_res.len())
        .map(|i| node_str(union_res.get(i, 1).unwrap()))
        .collect();
    assert_eq!(nbrs, vec!["BankX", "Linus"]);

    // 2. Nested CALL: social -> finance -> hr
    let nested = ws
        .query(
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
               ORDER BY ?p ASC
               RETURN ?p, ?p.name, ?payee, ?dept"#,
        )
        .unwrap();
    // Alan paid Grace (Employee in hr, dept="Systems"); Ada paid Alan (not in hr); Grace paid BankX (not in hr)
    assert_eq!(nested.len(), 1);
    assert_eq!(node_str(nested.get(0, 0).unwrap()), "Alan");
    assert_eq!(
        nested.get(0, 1),
        Some(&ResolvedValue::String("Alan Turing".into()))
    );
    assert_eq!(node_str(nested.get(0, 2).unwrap()), "Grace");
    assert_eq!(
        nested.get(0, 3),
        Some(&ResolvedValue::String("Systems".into()))
    );

    // 3. Cross-graph ETL write using correlated CALL subquery (writes to ambient `social`, NOT `finance`!)
    ws.execute(
        r#"MATCH (?p :Person)
           CALL {
             USE finance
             WITH ?p
             MATCH (?p)-[?tx :Paid]->(?to)
             RETURN SUM(?tx.amount) AS ?spent
           }
           SET ?p.total_spent = COALESCE(?spent, 0)"#,
    )
    .unwrap();

    let updated = ws
        .query("USE social MATCH (?p :Person) ORDER BY ?p ASC RETURN ?p, ?p.total_spent")
        .unwrap();
    assert_eq!(updated.len(), 4);
    assert_eq!(updated.get(0, 1), Some(&ResolvedValue::Int(250))); // Ada
    assert_eq!(updated.get(1, 1), Some(&ResolvedValue::Int(900))); // Alan
    assert_eq!(updated.get(2, 1), Some(&ResolvedValue::Int(400))); // Grace
    assert_eq!(updated.get(3, 1), Some(&ResolvedValue::Int(0))); // Linus
}

#[test]
fn test_optional_multi_graph_edge_cases() {
    let ws = sample_workspace();
    // Add a second :Knows edge from Ada in `social` so inner OPTIONAL yields 2+ rows for Ada.
    ws.get("social")
        .unwrap()
        .execute("MATCH (Ada), (Linus) INSERT (Ada)-[:Knows]->(Linus)")
        .unwrap();

    // 1. Bug #1 regression: compound OPTIONAL across two graphs (`hr` + `finance`).
    // Ada matches both `hr` (:Employee) and `finance` (:Paid).
    // Alan is NOT in `hr` (fails `hr`, so `finance.begin()` is never called for Alan!).
    // `finance.assign_nulls()` must NOT overwrite `?p = Alan` with stale `Ada`!
    let compound_opt = ws
        .query(
            r#"MATCH GRAPH social { (?p :Person) }
               OPTIONAL {
                 GRAPH hr { (?p :Employee) },
                 GRAPH finance { (?p)-[?tx :Paid]->(?m) }
               }
               ORDER BY ?p ASC
               RETURN ?p, ?m, ?tx@finance.amount AS ?amt"#,
        )
        .unwrap();
    assert_eq!(compound_opt.len(), 4);
    let rows: Vec<(&str, Option<&str>, Option<i64>)> = (0..compound_opt.len())
        .map(|i| {
            let p = node_str(compound_opt.get(i, 0).unwrap());
            let m = match compound_opt.get(i, 1).unwrap() {
                ResolvedValue::Null => None,
                other => Some(node_str(other)),
            };
            let amt = match compound_opt.get(i, 2).unwrap() {
                ResolvedValue::Int(v) => Some(*v),
                _ => None,
            };
            (p, m, amt)
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Ada", Some("Alan"), Some(250)),
            ("Alan", None, None),
            ("Grace", Some("BankX"), Some(400)),
            ("Linus", None, None),
        ]
    );

    // 2. Bug #2 regression: outer variable `?f` (Linus, absent from `finance`) used ONLY in an
    // inner OPTIONAL / NOT EXISTS inside `GRAPH finance { ... }`. Must NOT short-circuit `finance`!
    let missing_opt_input = ws
        .query(
            r#"USE social
               MATCH (?p :Person)-[:Knows]->(?f)
               WHERE ?p == Grace
               MATCH GRAPH finance {
                 (?p)-[?tx1 :Paid]->(?m1)
                 OPTIONAL { (?f)-[?tx2 :Paid]->(?m2) }
               }
               RETURN ?p, ?f, ?m1, ?m2"#,
        )
        .unwrap();
    assert_eq!(missing_opt_input.len(), 1);
    assert_eq!(node_str(missing_opt_input.get(0, 0).unwrap()), "Grace");
    assert_eq!(node_str(missing_opt_input.get(0, 1).unwrap()), "Linus");
    assert_eq!(node_str(missing_opt_input.get(0, 2).unwrap()), "BankX");
    assert_eq!(missing_opt_input.get(0, 3), Some(&ResolvedValue::Null));

    let missing_not_exists = ws
        .query(
            r#"USE social
               MATCH (?p :Person)-[:Knows]->(?f)
               WHERE ?p == Grace
               MATCH GRAPH finance {
                 (?p)-[:Paid]->(?m1)
                 WHERE NOT EXISTS { (?f)-[:Paid]->(?any) } AND ?f IS NOT NULL
               }
               RETURN ?p, ?f, ?m1"#,
        )
        .unwrap();
    assert_eq!(missing_not_exists.len(), 1);
    assert_eq!(node_str(missing_not_exists.get(0, 0).unwrap()), "Grace");
    assert_eq!(node_str(missing_not_exists.get(0, 1).unwrap()), "Linus");
    assert_eq!(node_str(missing_not_exists.get(0, 2).unwrap()), "BankX");

    // 3. Bug #3 regression: multi-row inner OPTIONAL inside `GRAPH social` where row 2+ of `?p`
    // evaluates a filter on `?p.city` (requires `?p` to remain local `Value::Node` inside the scope!).
    let multi_row_inner_opt = ws
        .query(
            r#"MATCH
                 GRAPH social {
                   (?p :Person)
                   OPTIONAL { (?p)-[:Knows]->(?f) WHERE ?p.city == "London" }
                 },
                 GRAPH finance { (?p :Customer) }
               ORDER BY ?p ASC, ?f ASC
               RETURN ?p, ?f"#,
        )
        .unwrap();
    // Ada (London) knows Alan AND Linus -> 2 rows; Alan (London) knows Grace -> 1 row;
    // Grace (New York) fails ?p.city == "London" -> 1 row with ?f = null!
    let pairs: Vec<(&str, Option<&str>)> = (0..multi_row_inner_opt.len())
        .map(|i| {
            let p = node_str(multi_row_inner_opt.get(i, 0).unwrap());
            let f = match multi_row_inner_opt.get(i, 1).unwrap() {
                ResolvedValue::Null => None,
                other => Some(node_str(other)),
            };
            (p, f)
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("Ada", Some("Alan")),
            ("Ada", Some("Linus")),
            ("Alan", Some("Grace")),
            ("Grace", None),
        ]
    );

    // 4. Bug #5 regression: OPTIONAL CALL exporting `?m` (null for Linus) followed by a dependent
    // OPTIONAL on `hr` using `?m`. Must NOT rebind `?m` freely when `?m` is null!
    let opt_call_chain = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               OPTIONAL CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p)-[:Paid]->(?m)
                 RETURN ?m
               }
               OPTIONAL {
                 GRAPH hr { (?m :Employee) }
               }
               ORDER BY ?p ASC
               RETURN ?p, ?m, ?m@hr.dept AS ?dept"#,
        )
        .unwrap();
    assert_eq!(opt_call_chain.len(), 4);
    // Ada -> Alan (not in hr) -> dept=null
    assert_eq!(node_str(opt_call_chain.get(0, 0).unwrap()), "Ada");
    assert_eq!(node_str(opt_call_chain.get(0, 1).unwrap()), "Alan");
    assert_eq!(opt_call_chain.get(0, 2), Some(&ResolvedValue::Null));
    // Alan -> Grace (Systems in hr)
    assert_eq!(node_str(opt_call_chain.get(1, 0).unwrap()), "Alan");
    assert_eq!(node_str(opt_call_chain.get(1, 1).unwrap()), "Grace");
    assert_eq!(
        opt_call_chain.get(1, 2),
        Some(&ResolvedValue::String("Systems".into()))
    );
    // Grace -> BankX (not in hr) -> dept=null
    assert_eq!(node_str(opt_call_chain.get(2, 0).unwrap()), "Grace");
    assert_eq!(node_str(opt_call_chain.get(2, 1).unwrap()), "BankX");
    assert_eq!(opt_call_chain.get(2, 2), Some(&ResolvedValue::Null));
    // Linus -> m=null -> dept=null (MUST NOT rebind ?m to Ada/Grace/Linus in hr!)
    assert_eq!(node_str(opt_call_chain.get(3, 0).unwrap()), "Linus");
    assert_eq!(opt_call_chain.get(3, 1), Some(&ResolvedValue::Null));
    assert_eq!(opt_call_chain.get(3, 2), Some(&ResolvedValue::Null));
}

#[test]
fn test_multi_graph_property_cache_order_by_tensor_and_query_eq() {
    let ws = sample_workspace();
    // Give Ada a second, larger payment in `finance` so ORDER BY ?tx.amount DESC LIMIT 1 matters!
    ws.get("finance")
        .unwrap()
        .execute("MATCH (Ada), (BankX) INSERT (Ada)-[:Paid {amount: 999}]->(BankX)")
        .unwrap();
    // Give Ada a tensor property in `finance` for TensorDistance inside CALL { USE finance ... }.
    ws.get("finance")
        .unwrap()
        .execute("MATCH (?p) WHERE ?p == Ada SET ?p.vec = TENSOR([1.0, 0.0], FLOAT32)")
        .unwrap();

    // 1. Bug #4 regression: two sibling GRAPH blocks filtering on the SAME property key `?p.name`
    // with DIFFERENT values in `social` ("Ada Lovelace") vs `hr` ("Ada Byron").
    let same_key = ws
        .query(
            r#"MATCH
                 GRAPH social { (?p :Person) WHERE ?p.name == "Ada Lovelace" },
                 GRAPH hr { (?p :Employee) WHERE ?p.name == "Ada Byron" }
               RETURN ?p, ?p@social.name AS ?sn, ?p@hr.name AS ?hn"#,
        )
        .unwrap();
    assert_eq!(same_key.len(), 1);
    assert_eq!(node_str(same_key.get(0, 0).unwrap()), "Ada");
    assert_eq!(
        same_key.get(0, 1),
        Some(&ResolvedValue::String("Ada Lovelace".into()))
    );
    assert_eq!(
        same_key.get(0, 2),
        Some(&ResolvedValue::String("Ada Byron".into()))
    );

    // 2. Bug #6 regression: ORDER BY ?tx.amount DESC LIMIT 1 inside CALL { USE finance ... }
    // (must sort by finance's ?tx.amount, NOT NULL!).
    let top_tx = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE ?p == Ada
               CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?m)
                 ORDER BY ?tx.amount DESC
                 RETURN ?m AS ?top_m, ?tx.amount AS ?top_amt
                 LIMIT 1
               }
               RETURN ?p, ?top_m, ?top_amt"#,
        )
        .unwrap();
    assert_eq!(top_tx.len(), 1);
    assert_eq!(node_str(top_tx.get(0, 1).unwrap()), "BankX");
    assert_eq!(top_tx.get(0, 2), Some(&ResolvedValue::Int(999)));

    // 3. Bug #7 regression: COSINE_SIMILARITY on a tensor property inside multi-graph CALL.
    let sim = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE ?p == Ada
               CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p :Customer)
                 RETURN COSINE_SIMILARITY(?p.vec, TENSOR([1.0, 0.0], FLOAT32)) AS ?score
               }
               RETURN ?p, ?score"#,
        )
        .unwrap();
    assert_eq!(sim.len(), 1);
    assert!(matches!(sim.get(0, 1), Some(ResolvedValue::Double(s)) if (*s - 1.0).abs() < 1e-5));

    // 4. Bug #9 regression: CorrelatedApply joining already-bound Int(250) with Double(250.0).
    let cross_num = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               WHERE ?p == Ada
               LET ?target = 250.0
               CALL {
                 USE finance
                 WITH ?p
                 MATCH (?p)-[?tx :Paid]->(?m)
                 RETURN ?tx.amount AS ?target, ?m AS ?payee
               }
               RETURN ?p, ?payee, ?target"#,
        )
        .unwrap();
    assert_eq!(cross_num.len(), 1);
    assert_eq!(node_str(cross_num.get(0, 1).unwrap()), "Alan");
}

#[test]
fn test_multi_graph_describe_outgoing_and_str_collections() {
    let ws = sample_workspace();

    // 1. Bug #8 regression: DESCRIBE OUTGOING in multi-graph must resolve neighbor NodeName and
    // ScopedEdge from `finance`, NOT `social`!
    let desc = ws
        .query(
            r#"MATCH GRAPH social { (?p :Person) }, GRAPH finance { (?p :Customer) }
               WHERE ?p == Grace
               DESCRIBE OUTGOING ?p@finance"#,
        )
        .unwrap();
    assert_eq!(desc.len(), 1);
    let ResolvedValue::List(outgoing) = desc.get(0, 1).unwrap() else {
        panic!("expected outgoing list, got {:?}", desc.get(0, 1));
    };
    assert_eq!(outgoing.len(), 1);
    let ResolvedValue::Dict(entry) = &outgoing[0] else {
        panic!("expected dict entry, got {:?}", outgoing[0]);
    };
    // Grace's outgoing edge in `finance` goes to `BankX` (which doesn't even exist in `social`!)
    assert_eq!(node_str(entry.get("to").unwrap()), "BankX");
    assert!(
        matches!(
            entry.get("edge"),
            Some(ResolvedValue::ScopedEdge { graph, .. }) if graph.as_ref() == "finance"
        ),
        "expected finance ScopedEdge, got {:?}",
        entry.get("edge")
    );

    // 2. Bug #10 regression: STR([?tx]) and STR({e: ?tx, p: ?pay_path}, true) must format
    // canonical `@finance` and resolve path nodes in `finance` rather than `@slot1` / `social`.
    let str_col = ws
        .query(
            r#"MATCH
                 GRAPH social { (?p :Person) WHERE ?p == Grace },
                 GRAPH finance { (?p)-[?tx :Paid]->(BankX), (?p)=[ANY SHORTEST ?pp :Paid+]=>(BankX) }
               RETURN STR([?tx]) AS ?list_s, STR({e: ?tx, p: ?pp}, true) AS ?dict_s"#,
        )
        .unwrap();
    assert_eq!(str_col.len(), 1);
    let ResolvedValue::String(list_s) = str_col.get(0, 0).unwrap() else {
        panic!("expected string, got {:?}", str_col.get(0, 0));
    };
    assert!(
        list_s.contains("@finance") && !list_s.contains("@slot"),
        "unexpected STR([?tx]): {list_s}"
    );
    let ResolvedValue::String(dict_s) = str_col.get(0, 1).unwrap() else {
        panic!("expected string, got {:?}", str_col.get(0, 1));
    };
    assert!(
        dict_s.contains("@finance") && dict_s.contains("(Grace)") && dict_s.contains("(BankX)"),
        "unexpected STR(dict, true): {dict_s}"
    );
}

#[test]
fn test_zero_ids_and_graph_id_zero_in_optional_and_bgp() {
    // Deliberately construct two separate `.db` files (BOTH have `catalog.graph_id == 0`) with
    // DIFFERENT entities occupying local `NodeId(0)` and `EdgeId(0)`:
    //   `social`:  NodeId(0) = ZeroSocial, NodeId(1) = Peer1, NodeId(2) = Peer2, NodeId(3) = Shared
    //              EdgeId(0) = (ZeroSocial)-[:Knows {tag: "soc_e0"}]->(Peer1)
    //   `finance`: NodeId(0) = Shared,     NodeId(1) = Vendor
    //              EdgeId(0) = (Shared)-[:Paid {amount: 777}]->(Vendor)
    let social = mem_db("zero_social.db");
    social
        .execute(
            r#"INSERT
            (ZeroSocial :Person {name: "ZeroSocial"}),
            (Peer1      :Person {name: "Peer1"}),
            (Peer2      :Person {name: "Peer2"}),
            (Shared     :Person {name: "Shared"}),
            (ZeroSocial)-[:Knows {tag: "soc_e0"}]->(Peer1),
            (Shared)-[:Knows {tag: "s1"}]->(Peer1),
            (Shared)-[:Knows {tag: "s2"}]->(Peer2),
            (Shared)-[:Likes]->(Peer1),
            (Shared)-[:Likes]->(Peer2)"#,
        )
        .unwrap();
    let finance = mem_db("zero_finance.db");
    finance
        .execute(
            r#"INSERT
            (Shared :Customer {name: "SharedFin"}),
            (Vendor :Merchant {name: "Vendor"}),
            (Shared)-[:Paid {amount: 777}]->(Vendor)"#,
        )
        .unwrap();

    // Sanity check: both databases have `graph_id == 0`, and `Shared` is NodeId(3) in social
    // vs NodeId(0) in finance, while ZeroSocial is NodeId(0) in social (absent from finance).
    assert_eq!(social.catalog().graph_id, 0);
    assert_eq!(finance.catalog().graph_id, 0);
    assert_eq!(
        social.catalog().get_node("ZeroSocial").unwrap().unwrap().id,
        0
    );
    assert_eq!(social.catalog().get_node("Shared").unwrap().unwrap().id, 3);
    assert_eq!(finance.catalog().get_node("Shared").unwrap().unwrap().id, 0);

    let ws = GraphWorkspace::new();
    ws.attach("social", social).unwrap();
    ws.attach("finance", finance).unwrap();
    ws.set_default("social").unwrap();

    // 1. Multi-edge BGP in `social` joined with `OPTIONAL` in `finance`:
    // On row 1 (`Shared`, NodeId(3) in social -> NodeId(0) in finance), `finance` MUST NOT
    // overwrite `social`'s live `BindingId` slot for `?a` with `0` (which is `ZeroSocial` in social!).
    let res = ws
        .query(
            r#"MATCH GRAPH social { (?a :Person)-[:Knows]->(?b), (?a)-[:Likes]->(?c) }
               OPTIONAL { GRAPH finance { (?a)-[?tx :Paid]->(?v) } }
               ORDER BY ?a ASC, ?b ASC, ?c ASC
               RETURN ?a, ?b, ?c, ?tx, ?tx@finance.amount AS ?amt"#,
        )
        .unwrap();
    // Only `Shared` has both :Knows and :Likes (2 x 2 = 4 combinations), every row joined to _e0@finance (777).
    assert_eq!(res.len(), 4);
    for i in 0..4 {
        assert_eq!(node_str(res.get(i, 0).unwrap()), "Shared");
        assert_eq!(
            res.get(i, 3),
            Some(&ResolvedValue::ScopedEdge {
                id: 0,
                graph: Arc::from("finance"),
            })
        );
        assert_eq!(res.get(i, 4), Some(&ResolvedValue::Int(777)));
    }

    // 2. Chained OPTIONAL where 1st OPTIONAL returns NULL (fill_zeros writes [0; 6] into binding_id)
    // and 2nd OPTIONAL probes a graph where NodeId(0) and EdgeId(0) exist and have outgoing edges!
    // NULL MUST NOT accidentally probe NodeId(0) (`Shared` in finance or `ZeroSocial` in social)!
    let null_vs_zero = ws
        .query(
            r#"USE social
               MATCH (?p :Person)
               OPTIONAL { (?p)-[?e0 :Knows]->(?friend) }
               OPTIONAL { GRAPH finance { (?p)-[?tx :Paid]->(?v) } }
               OPTIONAL { GRAPH finance { (?friend)-[?ftx :Paid]->(?fv) } }
               ORDER BY ?p ASC, ?friend ASC
               RETURN ?p, ?e0, ?friend, ?tx, ?ftx"#,
        )
        .unwrap();
    // Expected rows:
    //   Peer1:      e0=null, friend=null, tx=null, ftx=null  (MUST NOT match NodeId(0)!)
    //   Peer2:      e0=null, friend=null, tx=null, ftx=null  (MUST NOT match NodeId(0)!)
    //   Shared:     2 rows (Peer1, Peer2), tx=_e0@finance, ftx=null
    //   ZeroSocial: e0=_e0@social (NOT treated as null!), friend=Peer1, tx=null (ZeroSocial absent from finance!), ftx=null
    assert_eq!(null_vs_zero.len(), 5);
    assert_eq!(node_str(null_vs_zero.get(0, 0).unwrap()), "Peer1");
    assert_eq!(null_vs_zero.get(0, 1), Some(&ResolvedValue::Null));
    assert_eq!(null_vs_zero.get(0, 3), Some(&ResolvedValue::Null));
    assert_eq!(null_vs_zero.get(0, 4), Some(&ResolvedValue::Null));

    assert_eq!(node_str(null_vs_zero.get(1, 0).unwrap()), "Peer2");
    assert_eq!(null_vs_zero.get(1, 1), Some(&ResolvedValue::Null));
    assert_eq!(null_vs_zero.get(1, 3), Some(&ResolvedValue::Null));
    assert_eq!(null_vs_zero.get(1, 4), Some(&ResolvedValue::Null));

    // ZeroSocial (NodeId 0) has EdgeId 0 in `social` and NO match in `finance` (even though finance has NodeId 0 = Shared!)
    assert_eq!(node_str(null_vs_zero.get(4, 0).unwrap()), "ZeroSocial");
    assert_eq!(
        null_vs_zero.get(4, 1),
        Some(&ResolvedValue::ScopedEdge {
            id: 0,
            graph: Arc::from("social"),
        })
    );
    assert_eq!(node_str(null_vs_zero.get(4, 2).unwrap()), "Peer1");
    assert_eq!(null_vs_zero.get(4, 3), Some(&ResolvedValue::Null));
    assert_eq!(null_vs_zero.get(4, 4), Some(&ResolvedValue::Null));

    // 3. Direct `_e0` comparison across graphs: `_e0@social == _e0@finance` MUST be false even
    // though both have edge_id=0 and graph_id=0!
    let edge_zero_cmp = ws
        .query(
            r#"MATCH
                 GRAPH social { (?a)-[?es :Knows]->(?b) WHERE ?es == _e0 },
                 GRAPH finance { (?c)-[?ef :Paid]->(?d) WHERE ?ef == _e0 }
               RETURN ?es, ?ef, (?es == ?ef) AS ?same, (?es == _e0@social) AS ?is_soc, (?ef == _e0@finance) AS ?is_fin"#,
        )
        .unwrap();
    assert_eq!(edge_zero_cmp.len(), 1);
    assert_eq!(
        edge_zero_cmp.get(0, 0),
        Some(&ResolvedValue::ScopedEdge {
            id: 0,
            graph: Arc::from("social"),
        })
    );
    assert_eq!(
        edge_zero_cmp.get(0, 1),
        Some(&ResolvedValue::ScopedEdge {
            id: 0,
            graph: Arc::from("finance"),
        })
    );
    assert_eq!(edge_zero_cmp.get(0, 2), Some(&ResolvedValue::Bool(false)));
    assert_eq!(edge_zero_cmp.get(0, 3), Some(&ResolvedValue::Bool(true)));
    assert_eq!(edge_zero_cmp.get(0, 4), Some(&ResolvedValue::Bool(true)));
}

#[test]
fn test_reject_storing_nested_multi_graph_entities_in_properties() {
    let ws = sample_workspace();
    let prod = mem_db("prod_nested.db");
    ws.attach("prod", Arc::clone(&prod)).unwrap();

    // Storing a multi-graph NodeName inside a List must fail cleanly instead of degrading to String
    let err_list_node = ws.execute(
        r#"USE prod
           MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                 GRAPH finance { (?p :Customer) }
           INSERT (?p :Copy { refs: [?p] })"#,
    );
    assert!(
        err_list_node.is_err(),
        "expected storing [NodeName] to fail cleanly"
    );

    // Storing a multi-graph ScopedEdge inside a Dict must fail cleanly instead of stripping GraphSlot
    let err_dict_edge = ws.execute(
        r#"USE prod
           MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                 GRAPH finance { (?p)-[?tx :Paid]->(?m) }
           INSERT (?p :Copy { meta: { tx: ?tx } })"#,
    );
    assert!(
        err_dict_edge.is_err(),
        "expected storing {{tx: ScopedEdge}} to fail cleanly"
    );

    // Storing explicit STR(?p) / STR(?tx) inside collections succeeds as expected
    let ok = ws.execute(
        r#"USE prod
           MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                 GRAPH finance { (?p)-[?tx :Paid]->(?m) }
           INSERT (?p :Copy { refs: [STR(?p)], meta: { tx: STR(?tx) } })"#,
    );
    assert!(ok.is_ok(), "storing STR(...) in collections should succeed");

    // Unit-level check on Value::to_lookup_record: nested multi-graph entities return Ok(None)
    // rather than matching a stored [String("Ada")] or [Edge(0)]!
    let list_node = tucodb::Value::list(vec![tucodb::Value::NodeName(Arc::new(NodeName::string(
        "Ada",
    )))]);
    assert_eq!(list_node.to_lookup_record(|_| Ok(Some(42))).unwrap(), None);

    let dict_edge = tucodb::Value::dict(BTreeMap::from([(
        "e".to_string(),
        tucodb::Value::ScopedEdge(tucodb::GraphSlot(1), tucodb::EdgeId::new(0)),
    )]));
    assert_eq!(dict_edge.to_lookup_record(|_| Ok(Some(42))).unwrap(), None);
}

#[test]
fn test_multi_graph_delete_then_insert_same_node_var_errors() {
    let ws = sample_workspace();
    let prod_db = mem_db("prod_del_ins.db");
    ws.attach("prod", Arc::clone(&prod_db)).unwrap();

    // 1. Multi-graph DETACH DELETE ?p followed by INSERT (?p :Ghost) must error just like single-graph
    let err_var = ws
        .execute(
            r#"USE social
               MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                     GRAPH finance { (?p :Customer) }
               DETACH DELETE ?p
               INSERT (?p :Ghost)"#,
        )
        .unwrap_err();
    assert!(
        err_var
            .to_string()
            .contains("deleted earlier in this statement"),
        "unexpected error: {err_var}"
    );
    // Rollback preserved Ada in social
    assert_eq!(
        ws.query("USE social MATCH (?p :Person) WHERE ?p == Ada RETURN ?p")
            .unwrap()
            .len(),
        1
    );

    // 2. Named DETACH DELETE Ada followed by INSERT (?p :Ghost) where ?p is bound to Ada must also error
    let err_named = ws
        .execute(
            r#"USE social
               MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                     GRAPH finance { (?p :Customer) }
               DETACH DELETE Ada
               INSERT (?p :Ghost)"#,
        )
        .unwrap_err();
    assert!(
        err_named
            .to_string()
            .contains("deleted earlier in this statement"),
        "unexpected error: {err_named}"
    );

    // 3. Deleted node variable used as an INSERT edge endpoint must also error
    let err_edge = ws
        .execute(
            r#"USE social
               MATCH GRAPH social { (?p :Person) WHERE ?p == Ada },
                     GRAPH finance { (?p :Customer) }
               DETACH DELETE ?p
               INSERT (?p)-[:GHOST]->(Bob)"#,
        )
        .unwrap_err();
    assert!(
        err_edge
            .to_string()
            .contains("deleted earlier in this statement"),
        "unexpected error: {err_edge}"
    );

    // 4. Control: if ?p was NOT present in the target write graph (so DELETE deleted nothing),
    // INSERT (?p :Copied) creates it normally.
    ws.execute(
        r#"USE prod
           MATCH GRAPH finance { (?p :Customer) WHERE ?p == Ada }
           DETACH DELETE ?p
           INSERT (?p :Copied)"#,
    )
    .unwrap();
    assert_eq!(
        prod_db
            .query("MATCH (?p :Copied) WHERE ?p == Ada RETURN ?p")
            .unwrap()
            .len(),
        1
    );
}
