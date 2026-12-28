use std::fs;
use std::path::Path;

use tempfile::TempDir;

use tucodb::storage::journal::journal_path_for;
use tucodb::{
    Database, DatabaseConfig, DatabaseError, GraphCatalog, IndexKind, IndexTarget,
    SecondaryIndexMeta, Value,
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

#[test]
fn test_page_allocator_reuses_freed_and_continuation_pages() {
    let tmp = TempDir::new().unwrap();
    let db = Database::create_with_config(
        tmp.path().join("alloc.db"),
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();

    // 1. Register enough secondary indexes to spill onto continuation pages
    for i in 0..35 {
        db.register_secondary_index(
            SecondaryIndexMeta::new(
                format!("idx_{:02}", i),
                IndexKind::Bm25,
                IndexTarget::NodeProperty,
                "body",
            )
            .with_config(vec![0x55; 128]),
        )
        .unwrap();
    }
    let pages_after_spill = db.stats().unwrap().page_count;

    // 2. Repeatedly save_stats() — continuation pages must be reused in place (no leaks!)
    for _ in 0..10 {
        db.catalog().save_stats().unwrap();
    }
    assert_eq!(
        db.stats().unwrap().page_count,
        pages_after_spill,
        "Repeated catalog saves must reuse existing continuation pages without growing file"
    );

    // 3. Unregister all indexes so old continuation pages are returned to OFFSET_GC_PAGE free list
    for i in 0..35 {
        db.unregister_secondary_index(&format!("idx_{:02}", i))
            .unwrap();
    }
    let free_after_unreg = db
        .catalog()
        .page_allocator
        .free_page_count(&db.catalog().catalog_root)
        .unwrap();
    assert!(
        free_after_unreg >= 1,
        "Expected freed continuation pages on OFFSET_GC_PAGE free list"
    );

    // 4. Subsequent B+Tree / string allocations reuse freed pages before growing file
    let pages_before_inserts = db.stats().unwrap().page_count;
    let mut tx = db.begin_write().unwrap();
    for i in 0..10 {
        tx.execute(&format!(
            "INSERT (N{} :Doc {{body: \"{}\"}})",
            i,
            "X".repeat(600)
        ))
        .unwrap();
    }
    tx.commit().unwrap();

    let free_after_reuse = db
        .catalog()
        .page_allocator
        .free_page_count(&db.catalog().catalog_root)
        .unwrap();
    assert!(
        free_after_reuse < free_after_unreg,
        "Expected external string / B+Tree allocations to consume freed pages"
    );
    assert!(db.stats().unwrap().page_count <= pages_before_inserts + 2);
}

#[test]
fn test_transaction_commit_explicit_rollback_and_drop_rollback() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("tx_test.db");

    // 1. Seed initial committed data
    {
        let db = Database::create_with_config(
            &db_path,
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        db.execute("INSERT (N1 :Person {name: \"Alice\", age: 30})")
            .unwrap();
        assert!(
            !journal_path_for(&db_path).exists(),
            "Journal must be deleted after commit"
        );
    }

    // 2. Test explicit rollback + read-your-own-writes
    {
        let db =
            Database::open_with_config(&db_path, DatabaseConfig::default().with_buffer_pool_mb(4))
                .unwrap();
        let initial_pages = db.stats().unwrap().page_count;

        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (N2 :Person {name: \"Bob_Long_External_Name_12345\", age: 40})")
            .unwrap();
        tx.execute("MATCH (?p :Person {name: \"Alice\"}) SET ?p.age = 99")
            .unwrap();

        // Read-your-own-writes inside the open transaction
        let in_tx = tx
            .query("MATCH (?p :Person) ORDER BY ?p.age ASC RETURN ?p.name AS ?name, ?p.age AS ?age")
            .unwrap();
        assert_eq!(in_tx.len(), 2);
        assert_eq!(in_tx.rows()[0].get_by_name("age"), Some(&Value::Int(40)));
        assert_eq!(in_tx.rows()[1].get_by_name("age"), Some(&Value::Int(99)));

        // Explicit rollback
        tx.rollback().unwrap();
        assert!(!journal_path_for(&db_path).exists());

        // Verify disk + memory restored completely
        assert_eq!(db.stats().unwrap().node_count, 1);
        assert_eq!(db.stats().unwrap().page_count, initial_pages);
        let after_rb = db
            .query("MATCH (?p :Person) RETURN ?p.name AS ?name, ?p.age AS ?age")
            .unwrap();
        assert_eq!(after_rb.len(), 1);
        assert_eq!(
            after_rb.rows()[0].get_by_name("name"),
            Some(&Value::from("Alice"))
        );
        assert_eq!(after_rb.rows()[0].get_by_name("age"), Some(&Value::Int(30)));
        check_all_14_trees(db.catalog());

        // 3. Test implicit RAII rollback when WriteTransaction is dropped without commit
        {
            let mut tx2 = db.begin_write().unwrap();
            tx2.execute("INSERT (N3 :Person {name: \"Charlie\", age: 50}), (N1)-[:Knows]->(N3)")
                .unwrap();
            assert_eq!(tx2.query("MATCH (?p :Person) RETURN ?p").unwrap().len(), 2);
            // drop(tx2) without calling commit()
        }

        assert!(!journal_path_for(&db_path).exists());
        assert_eq!(db.stats().unwrap().node_count, 1);
        assert_eq!(db.stats().unwrap().edge_count, 0);
        check_all_14_trees(db.catalog());
    }

    // 4. Reopen and verify committed state persisted cleanly
    let db = Database::open_with_config(&db_path, DatabaseConfig::default().with_buffer_pool_mb(4))
        .unwrap();
    assert_eq!(db.stats().unwrap().node_count, 1);
    let res = db
        .query("MATCH (?p :Person) RETURN ?p.age AS ?age")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::Int(30)));
    check_all_14_trees(db.catalog());
}

#[test]
fn test_rollback_under_buffer_pool_eviction_pressure() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("steal_evict.db");

    // Tiny 24-page (96 KB) buffer pool so a multi-node transaction forces dirty evictions mid-tx!
    let cfg = DatabaseConfig::default().with_buffer_pool_bytes(24 * 4096);
    let db = Database::create_with_config(&db_path, cfg).unwrap();
    db.execute("INSERT (Seed :Person {name: \"SeedNode\", age: 1})")
        .unwrap();

    let pages_before = db.stats().unwrap().page_count;
    let evictions_before = db.buffer_pool_stats().evictions;

    {
        let mut tx = db.begin_write().unwrap();
        for i in 0..80 {
            tx.execute(&format!(
                "INSERT (N{} :Person {{name: \"Person_{}_LongStringPayload\", age: {}}}), (Seed)-[:Link]->(N{})",
                i, i, i, i
            ))
            .unwrap();
        }
        // Confirm dirty frames were actually evicted to .db during the active transaction
        assert!(
            db.buffer_pool_stats().evictions > evictions_before,
            "Expected Clock evictions under tiny buffer pool"
        );
        tx.rollback().unwrap();
    }

    // Rollback must undo even the evicted dirty pages and truncate appended pages!
    assert_eq!(db.stats().unwrap().node_count, 1);
    assert_eq!(db.stats().unwrap().edge_count, 0);
    assert_eq!(db.stats().unwrap().page_count, pages_before);
    let res = db
        .query("MATCH (?p :Person) RETURN ?p.name AS ?name")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(res.rows()[0].get(0), Some(&Value::from("SeedNode")));
    check_all_14_trees(db.catalog());
}

#[test]
fn test_crash_recovery_replays_journal_on_reopen_and_blocks_read_only() {
    let dir = TempDir::new().unwrap();
    let live_path = dir.path().join("live.db");
    let crashed_path = dir.path().join("crashed.db");

    // 1. Create and commit baseline database (disable OS lock on live handle so Windows allows
    //    fs::copy to snapshot the file mid-transaction to simulate a power-loss crash).
    let db = Database::create_with_config(
        &live_path,
        DatabaseConfig::default()
            .with_buffer_pool_mb(4)
            .with_lock_file(false),
    )
    .unwrap();
    db.execute("INSERT (N1 :Person {name: \"Alice\", age: 30}), (N2 :Person {name: \"Bob\", age: 25}), (N1)-[:Knows]->(N2)")
        .unwrap();

    // 2. Start a write tx, mutate heavily, force dirty pages out to live.db (simulating STEAL / crash
    //    right before journal deletion), then copy live.db + live.db-journal to crashed.db!
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute("MATCH (?p :Person {name: \"Alice\"}) SET ?p.age = 999")
            .unwrap();
        tx.execute("INSERT (N3 :Person {name: \"UncommittedGhost\", age: 100})")
            .unwrap();
        tx.execute("MATCH (?p :Person {name: \"Bob\"}) DETACH DELETE ?p")
            .unwrap();
        tx.catalog().save_stats().unwrap();

        // Flush dirty pages to live.db while keeping live.db-journal intact!
        db.buffer_manager()
            .flush_graph(db.catalog().graph_id)
            .unwrap();

        let live_journal = journal_path_for(&live_path);
        assert!(live_journal.exists(), "Active journal must exist on disk");

        // Snapshot both files to simulate a sudden process crash / power loss
        fs::copy(&live_path, &crashed_path).unwrap();
        fs::copy(&live_journal, journal_path_for(&crashed_path)).unwrap();

        tx.rollback().unwrap();
    }
    drop(db);

    // 3. Opening crashed.db in read-only mode must refuse while an unrecovered journal exists
    let ro_attempt = Database::open_with_config(
        &crashed_path,
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_read_only(true),
    );
    assert!(
        matches!(ro_attempt, Err(DatabaseError::CorruptedDatabase(_, _))),
        "Read-only open must fail cleanly when unrecovered journal exists"
    );
    assert!(journal_path_for(&crashed_path).exists());

    // 4. Opening crashed.db in read-write mode automatically recovers pre-crash state!
    let recovered = Database::open_with_config(
        &crashed_path,
        DatabaseConfig::default().with_buffer_pool_mb(4),
    )
    .unwrap();
    assert!(
        !journal_path_for(&crashed_path).exists(),
        "Journal must be removed after recovery"
    );

    let stats = recovered.stats().unwrap();
    assert_eq!(stats.node_count, 2);
    assert_eq!(stats.edge_count, 1);

    let rows = recovered
        .query("MATCH (?p :Person) ORDER BY ?p.age ASC RETURN ?p.name AS ?name, ?p.age AS ?age")
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.rows()[0].get_by_name("name"),
        Some(&Value::from("Bob"))
    );
    assert_eq!(rows.rows()[0].get_by_name("age"), Some(&Value::Int(25)));
    assert_eq!(
        rows.rows()[1].get_by_name("name"),
        Some(&Value::from("Alice"))
    );
    assert_eq!(rows.rows()[1].get_by_name("age"), Some(&Value::Int(30)));
    check_all_14_trees(recovered.catalog());
}

#[test]
fn test_corrupted_truncated_journal_is_ignored_safely() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("trunc_j.db");

    {
        let db = Database::create_with_config(
            &db_path,
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap();
        db.execute("INSERT (N1 :Person {name: \"Safe\"})").unwrap();
    }

    // Write a truncated/garbage journal header (simulates crash before header sync)
    let j_path = journal_path_for(Path::new(&db_path));
    fs::write(&j_path, b"RDBJRNL1_TRUNCATED").unwrap();

    let db = Database::open_with_config(&db_path, DatabaseConfig::default().with_buffer_pool_mb(4))
        .unwrap();
    assert!(!j_path.exists());
    assert_eq!(db.stats().unwrap().node_count, 1);
    check_all_14_trees(db.catalog());
}

#[test]
fn test_owned_write_transaction_commit_rollback_and_reentrancy_guard() {
    let dir = TempDir::new().unwrap();
    let db = std::sync::Arc::new(
        Database::create_with_config(
            dir.path().join("owned_tx"),
            DatabaseConfig::default().with_buffer_pool_mb(4),
        )
        .unwrap(),
    );

    // 1. Owned tx commit + read-your-own-writes + same-thread reentrancy guard
    {
        let mut tx = db.begin_write_owned().unwrap();
        tx.execute("INSERT (N1 :Person {name: \"Alice\"})").unwrap();

        // Calling db.query / db.execute / db.begin_write_owned on the same thread must fail
        // cleanly instead of deadlocking.
        assert!(db.query("MATCH (?n) RETURN ?n").is_err());
        assert!(db.execute("INSERT (N_BAD :Person)").is_err());
        assert!(db.begin_write_owned().is_err());

        // Reading via the transaction handle sees uncommitted writes
        let rows = tx.query("MATCH (?p :Person) RETURN ?p.name").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.rows()[0].get(0), Some(&Value::from("Alice")));

        tx.commit().unwrap();
    }

    // 2. Dropping an uncommitted owned transaction rolls back automatically
    {
        let mut tx = db.begin_write_owned().unwrap();
        tx.execute("INSERT (N2 :Person {name: \"Ghost\"})").unwrap();
        assert_eq!(tx.query("MATCH (?p :Person) RETURN ?p").unwrap().len(), 2);
        // drop without commit
    }

    let final_rows = db.query("MATCH (?p :Person) RETURN ?p.name").unwrap();
    assert_eq!(final_rows.len(), 1);
    assert_eq!(final_rows.rows()[0].get(0), Some(&Value::from("Alice")));
    check_all_14_trees(db.catalog());
}

/// Evictions that sync the journal also write back a batch of other dirty frames mid-transaction.
/// Rollback must still restore every one of them, and a commit must persist them.
#[test]
fn test_batched_write_back_rollback_and_commit() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("write_back.db");
    let snapshot = |db: &Database| {
        let res = db
            .query("MATCH (?p :Person) RETURN ?p.name AS ?name, ?p.age AS ?age ORDER BY ?name")
            .unwrap();
        (0..res.len())
            .map(|i| format!("{:?}", res.rows()[i]))
            .collect::<Vec<_>>()
    };

    {
        let cfg = DatabaseConfig::default().with_buffer_pool_bytes(32 * 4096);
        let db = Database::create_with_config(&db_path, cfg).unwrap();
        let mut tx = db.begin_write().unwrap();
        for i in 0..2000 {
            tx.execute(&format!(
                "INSERT (N{i} :Person {{name: \"Person_{i}_payload_to_fill_pages\", age: {}}})",
                i % 50
            ))
            .unwrap();
        }
        tx.commit().unwrap();
        let before = snapshot(&db);
        let pages_before = db.stats().unwrap().page_count;

        let stats_before = db.buffer_pool_stats();
        {
            let mut tx = db.begin_write().unwrap();
            tx.execute("MATCH (?p :Person) WHERE ?p.age < 25 DELETE ?p")
                .unwrap();
            tx.execute("MATCH (?p :Person) SET ?p.age = ?p.age + 1000, ?p :Touched")
                .unwrap();
            // Dirty frames (evicted ones and their write-back batch) reached .db mid-transaction.
            let s = db.buffer_pool_stats();
            assert!(s.evictions > stats_before.evictions);
            assert!(s.dirty_flushes > stats_before.dirty_flushes);
            tx.rollback().unwrap();
        }
        assert_eq!(snapshot(&db), before);
        assert_eq!(db.stats().unwrap().page_count, pages_before);
        check_all_14_trees(db.catalog());

        db.execute("MATCH (?p :Person) WHERE ?p.age < 25 DELETE ?p")
            .unwrap();
        db.execute("MATCH (?p :Person) SET ?p.age = ?p.age + 1000")
            .unwrap();
    }

    let db = Database::open(&db_path).unwrap();
    let after = snapshot(&db);
    assert_eq!(after.len(), 1000);
    assert_eq!(db.stats().unwrap().node_count, 1000);
    assert!(
        db.query("MATCH (?p :Person) WHERE ?p.age < 1025 RETURN ?p")
            .unwrap()
            .is_empty()
    );
    check_all_14_trees(db.catalog());
}
