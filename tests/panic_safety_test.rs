//! A panic while a page write lock is held poisons that frame. These tests check that the
//! buffer manager neither aborts the process (panic in a destructor during unwinding) nor writes
//! the half-modified page to disk, and that rollback / re-reading repairs it.
//!
//! Kept in its own test binary: if a regression made a destructor panic during unwinding, the
//! whole process would abort and take other tests with it.

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};

use tempfile::{NamedTempFile, TempDir};

use tucodb::storage::buffer_manager::BufferManager;
use tucodb::storage::page::{PAGE_SIZE, PageId};
use tucodb::{Database, DatabaseConfig, DatabaseError, Value};

const GOOD: u8 = 0x11;
const TORN: u8 = 0x77;

/// Creates a buffer manager over a file whose page 0 is filled with `GOOD` and flushed.
fn setup() -> (NamedTempFile, std::sync::Arc<BufferManager>, PageId) {
    let file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(8).unwrap();
    let gid = bm.register_graph(file.path()).unwrap();
    let page = bm.append_page(gid).unwrap();
    page.write().fill(GOOD);
    let pid = page.page_id();
    drop(page);
    bm.flush_all().unwrap();
    (file, bm, pid)
}

/// Starts overwriting the page and panics halfway, while the write lock is held.
fn panic_while_writing(bm: &std::sync::Arc<BufferManager>, pid: PageId) {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let page = bm.get_page(pid).unwrap();
        let mut data = page.write();
        data[..PAGE_SIZE / 2].fill(TORN);
        panic!("simulated panic while holding a page write lock");
    }));
    assert!(res.is_err());
}

fn on_disk(file: &NamedTempFile, pid: PageId) -> Vec<u8> {
    let bytes = fs::read(file.path()).unwrap();
    let start = pid.page_number as usize * PAGE_SIZE;
    bytes[start..start + PAGE_SIZE].to_vec()
}

#[test]
fn torn_page_in_transaction_is_refused_then_restored_by_rollback() {
    let (file, bm, pid) = setup();
    bm.begin_write_tx(pid.graph_id).unwrap();
    panic_while_writing(&bm, pid);

    assert!(matches!(bm.get_page(pid), Err(DatabaseError::TornPage(_))));
    assert!(matches!(
        bm.commit_write_tx(pid.graph_id),
        Err(DatabaseError::TornPage(_))
    ));
    assert!(
        on_disk(&file, pid).iter().all(|&b| b == GOOD),
        "torn bytes reached disk"
    );

    bm.rollback_write_tx(pid.graph_id).unwrap();
    let page = bm.get_page(pid).unwrap();
    assert!(page.read().iter().all(|&b| b == GOOD));

    // The frame is fully usable again: write and commit normally.
    bm.begin_write_tx(pid.graph_id).unwrap();
    page.write().fill(0x22);
    drop(page);
    bm.commit_write_tx(pid.graph_id).unwrap();
    assert!(on_disk(&file, pid).iter().all(|&b| b == 0x22));
}

#[test]
fn torn_page_outside_transaction_is_never_written_and_reread_on_access() {
    let (file, bm, pid) = setup();
    panic_while_writing(&bm, pid);

    assert!(matches!(bm.flush_all(), Err(DatabaseError::TornPage(_))));
    assert!(
        on_disk(&file, pid).iter().all(|&b| b == GOOD),
        "torn bytes reached disk"
    );

    // Next access drops the torn in-memory change and re-reads the page.
    let page = bm.get_page(pid).unwrap();
    assert!(page.read().iter().all(|&b| b == GOOD));
    drop(page);
    bm.flush_all().unwrap();
}

#[test]
fn dropping_buffer_manager_with_torn_page_in_open_transaction_rolls_back() {
    let (file, bm, pid) = setup();
    bm.begin_write_tx(pid.graph_id).unwrap();
    panic_while_writing(&bm, pid);
    drop(bm); // Must not abort.
    assert!(on_disk(&file, pid).iter().all(|&b| b == GOOD));
}

/// The original abort: a panic unwinds through a `Database` write transaction while a page is
/// write-locked; the transaction's `Drop` rolls back during unwinding.
#[test]
fn database_survives_panic_unwinding_through_write_transaction() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("panic.db");
    let db = Database::create_with_config(&path, DatabaseConfig::default().with_buffer_pool_mb(4))
        .unwrap();
    db.execute(r#"INSERT (A :Person {name: "Alice"})"#).unwrap();
    let root = PageId::new(
        db.catalog().graph_id,
        db.catalog().node_name.root_page_id.page_number,
    );

    for attempt in 0..3 {
        let res = catch_unwind(AssertUnwindSafe(|| {
            let mut tx = db.begin_write().unwrap();
            tx.execute(&format!(r#"INSERT (G{attempt} :Ghost {{n: {attempt}}})"#))
                .unwrap();
            let page = db.buffer_manager().get_page(root).unwrap();
            let mut data = page.write();
            data[..64].fill(TORN);
            panic!("simulated engine panic mid-statement");
        }));
        assert!(res.is_err());

        // Rolled back; the database is fully usable.
        assert!(db.query("MATCH (?g :Ghost) RETURN ?g").unwrap().is_empty());
        let res = db.query("MATCH (?p :Person) RETURN ?p.name AS ?n").unwrap();
        assert_eq!(res.rows()[0].get(0), Some(&Value::from("Alice")));
    }
    db.execute(r#"INSERT (B :Person {name: "Bob"})"#).unwrap();
    drop(db);

    let db = Database::open(&path).unwrap();
    assert_eq!(db.stats().unwrap().node_count, 2);
    assert!(db.query("MATCH (?g :Ghost) RETURN ?g").unwrap().is_empty());
}
