use std::sync::mpsc;
use std::time::Duration;

use tempfile::NamedTempFile;

use hupaludb::storage::buffer_manager::BufferManager;
use hupaludb::storage::page::PageId;

#[test]
fn test_buffer_manager_basic_io() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path();

    // Pool with 4 frames
    let bm = BufferManager::with_page_count(4).unwrap();
    let graph_id = bm.register_graph(path).unwrap();

    assert_eq!(bm.page_count(graph_id).unwrap(), 0);

    // Append 3 pages
    let p0 = bm.append_page(graph_id).unwrap();
    assert_eq!(p0.page_number(), 0);
    {
        let mut data = p0.write();
        data[0..4].copy_from_slice(&12345u32.to_le_bytes());
    }

    let p1 = bm.append_page(graph_id).unwrap();
    assert_eq!(p1.page_number(), 1);
    {
        let mut data = p1.write();
        data[0..4].copy_from_slice(&67890u32.to_le_bytes());
    }

    assert_eq!(bm.page_count(graph_id).unwrap(), 2);
    drop(p0);
    drop(p1);

    // Flush and verify on new buffer manager
    bm.flush_all().unwrap();
    drop(bm);

    let bm2 = BufferManager::with_page_count(4).unwrap();
    let gid2 = bm2.register_graph(path).unwrap();
    assert_eq!(bm2.page_count(gid2).unwrap(), 2);

    let p0_read = bm2.get_page(PageId::new(gid2, 0)).unwrap();
    {
        let data = p0_read.read();
        let val = u32::from_le_bytes(data[0..4].try_into().unwrap());
        assert_eq!(val, 12345);
    }

    let p1_read = bm2.get_page(PageId::new(gid2, 1)).unwrap();
    {
        let data = p1_read.read();
        let val = u32::from_le_bytes(data[0..4].try_into().unwrap());
        assert_eq!(val, 67890);
    }
}

#[test]
fn test_buffer_manager_clock_eviction() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path();

    // Small pool of only 2 frames!
    let bm = BufferManager::with_page_count(2).unwrap();
    let graph_id = bm.register_graph(path).unwrap();

    // Create 5 pages (forces eviction multiple times)
    for i in 0..5 {
        let p = bm.append_page(graph_id).unwrap();
        assert_eq!(p.page_number(), i as u32);
        let mut data = p.write();
        data[0..4].copy_from_slice(&(i as u32 * 100).to_le_bytes());
    }

    // Now re-read all 5 pages
    for i in 0..5 {
        let p = bm.get_page(PageId::new(graph_id, i as u32)).unwrap();
        let data = p.read();
        let val = u32::from_le_bytes(data[0..4].try_into().unwrap());
        assert_eq!(val, i as u32 * 100);
    }
}

/// Runs `f` on a new thread and fails if it does not finish within 10 seconds (a deadlock).
fn finishes_in_time<F: FnOnce() + Send + 'static>(what: &str, f: F) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        f();
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("deadlock: {what} did not finish"));
}

/// S6: a flush must not hold the pool's state lock while it waits for a page another thread
/// is writing; that thread asking for another page would then wait for the flush forever.
#[test]
fn test_flush_does_not_deadlock_with_page_writer() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(8).unwrap();
    let g = bm.register_graph(temp_file.path()).unwrap();
    drop(bm.append_page(g).unwrap());
    drop(bm.append_page(g).unwrap());
    bm.flush_all().unwrap();

    finishes_in_time("flush with a concurrent page writer", move || {
        let page0 = bm.get_page(PageId::new(g, 0)).unwrap();
        let mut data = page0.write();
        data[0] = 7;
        // The flush waits for page 0, which this thread is writing.
        let flusher = {
            let bm = bm.clone();
            std::thread::spawn(move || bm.flush_all().unwrap())
        };
        std::thread::sleep(Duration::from_millis(100));
        // Asking for another page while still writing page 0.
        let page1 = bm.get_page(PageId::new(g, 1)).unwrap();
        page1.write()[0] = 8;
        drop(data);
        flusher.join().unwrap();
        drop((page0, page1));
        bm.flush_all().unwrap();
        let on_disk = std::fs::read(temp_file.path()).unwrap();
        assert_eq!((on_disk[0], on_disk[4096]), (7, 8));
    });
}

/// S6: rollback must not hold the pool's state lock while it waits for a page another thread
/// holds; that thread asking for another page would then wait for the rollback forever.
#[test]
fn test_rollback_does_not_deadlock_with_page_reader() {
    let temp_file = NamedTempFile::new().unwrap();
    let bm = BufferManager::with_page_count(8).unwrap();
    let g = bm.register_graph(temp_file.path()).unwrap();
    for _ in 0..2 {
        drop(bm.append_page(g).unwrap());
    }
    bm.flush_all().unwrap();
    bm.begin_write_tx(g).unwrap();
    bm.get_page(PageId::new(g, 0)).unwrap().write()[0] = 9;

    finishes_in_time("rollback with a concurrent page reader", move || {
        let page0 = bm.get_page(PageId::new(g, 0)).unwrap();
        let data = page0.read();
        // Rollback re-reads page 0, so it waits for this read guard.
        let roller = {
            let bm = bm.clone();
            std::thread::spawn(move || bm.rollback_write_tx(g).unwrap())
        };
        std::thread::sleep(Duration::from_millis(100));
        drop(bm.get_page(PageId::new(g, 1)).unwrap());
        drop(data);
        roller.join().unwrap();
        // The rolled-back change is gone, in memory and on disk.
        assert_eq!(page0.read()[0], 0);
        drop(page0);
        bm.flush_all().unwrap();
        assert_eq!(std::fs::read(temp_file.path()).unwrap()[0], 0);
    });
}

/// S7: a failed `append_page` (every frame pinned) must not consume a page number. Before
/// the fix the count stayed bumped, so the next append skipped a page and left a hole in the
/// file that nothing owns.
#[test]
fn failed_append_does_not_consume_a_page_number() {
    let temp_file = NamedTempFile::new().unwrap();
    let path = temp_file.path();
    let bm = BufferManager::with_page_count(2).unwrap();
    let graph_id = bm.register_graph(path).unwrap();

    let p0 = bm.append_page(graph_id).unwrap();
    let p1 = bm.append_page(graph_id).unwrap();
    for _ in 0..3 {
        assert!(matches!(
            bm.append_page(graph_id),
            Err(hupaludb::error::DatabaseError::BufferPoolFull)
        ));
    }
    assert_eq!(bm.page_count(graph_id).unwrap(), 2);
    drop((p0, p1));

    let p2 = bm.append_page(graph_id).unwrap();
    assert_eq!(p2.page_number(), 2);
    drop(p2);
    bm.flush_graph(graph_id).unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), 3 * 4096);
}
