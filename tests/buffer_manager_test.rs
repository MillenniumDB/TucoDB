use tempfile::NamedTempFile;

use rust_db::storage::buffer_manager::BufferManager;
use rust_db::storage::page::PageId;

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
