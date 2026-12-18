use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tucodb::{
    Database, DatabaseConfig, DatabaseError, DbFile, FileBackend, FileLockError, MemFs, OpenMode,
    Params, Tensor, Value, Vfs, VfsBackend,
};

#[test]
fn memory_vfs_crud_transactions_and_integrity() {
    let mem = MemFs::new();
    let cfg = DatabaseConfig::default()
        .with_buffer_pool_mb(4)
        .with_vfs(Vfs::Memory(mem.clone()));

    let db = Database::create_with_config("/graphs/demo", cfg).unwrap();

    // Auto-committed insert
    let summary = db
        .execute("INSERT (alice :Person {name: \"Alice\", age: 30}), (bob :Person {name: \"Bob\", age: 25}), (alice)-[:KNOWS]->(bob)")
        .unwrap();
    assert_eq!(summary.nodes_created, 2);
    assert_eq!(summary.edges_created, 1);

    // Explicit transaction rollback leaves committed state untouched
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (charlie :Person {name: \"Charlie\", age: 40})")
            .unwrap();
        let in_tx = tx.query("MATCH (?p :Person) RETURN ?p.name").unwrap();
        assert_eq!(in_tx.len(), 3);
        tx.rollback().unwrap();
    }

    let after_rb = db
        .query("MATCH (?p :Person) RETURN ?p.name ORDER BY ?p.name")
        .unwrap();
    assert_eq!(after_rb.len(), 2);
    assert_eq!(
        after_rb.rows()[0].get(0),
        Some(&Value::String(Arc::from("Alice")))
    );
    assert_eq!(
        after_rb.rows()[1].get(0),
        Some(&Value::String(Arc::from("Bob")))
    );

    // Explicit transaction commit persists
    {
        let mut tx = db.begin_write().unwrap();
        tx.execute("INSERT (carol :Person {name: \"Carol\", age: 35})")
            .unwrap();
        tx.commit().unwrap();
    }

    db.flush().unwrap();
    assert!(db.check_integrity().unwrap().is_empty());

    // Reopen existing directory on the same MemFs (exercises resolve_graph_paths_in)
    drop(db);
    let reopened = Database::open_with_config(
        "/graphs/demo",
        DatabaseConfig::default()
            .with_buffer_pool_mb(4)
            .with_vfs(Vfs::Memory(mem)),
    )
    .unwrap();
    let res = reopened
        .query("MATCH (?p :Person) RETURN count(?p)")
        .unwrap();
    assert_eq!(res.rows()[0].get(0), Some(&Value::Int(3)));
}

#[test]
fn memory_vfs_snapshot_export_and_reload_with_tensors_and_search_indexes() {
    let mem1 = MemFs::new();
    let cfg1 = DatabaseConfig::default()
        .with_buffer_pool_mb(4)
        .with_vfs(Vfs::Memory(mem1.clone()));

    {
        let db = Database::create_with_config("/search_db", cfg1).unwrap();
        let mut p1 = Params::new();
        p1.insert(
            "v1",
            Value::Tensor(Tensor::F32(Arc::from([1.0f32, 0.0, 0.0]))),
        );
        p1.insert(
            "v2",
            Value::Tensor(Tensor::F32(Arc::from([0.0f32, 1.0, 0.0]))),
        );

        db.execute_with_params(
            "INSERT (d1 :Doc {title: \"graph database engine\", emb: $v1}), (d2 :Doc {title: \"browser webassembly storage\", emb: $v2})",
            &p1,
        )
        .unwrap();

        db.execute(r#"CREATE TEXT INDEX "doc_title_txt" WITH { property: "title" }"#)
            .unwrap();
        db.execute(r#"CREATE BM25 INDEX "doc_title_bm25" WITH { property: "title" }"#)
            .unwrap();
        db.flush().unwrap();
        assert!(db.check_integrity().unwrap().is_empty());
    }

    // Export all files in `/search_db`: graph.db alone, tensors included.
    let snapshot = mem1.snapshot_dir("/search_db").unwrap();
    assert!(snapshot.iter().any(|(name, _)| name == "graph.db"));
    assert_eq!(snapshot.len(), 1);

    // Load snapshot into a brand-new MemFs at a different virtual directory
    let mem2 = MemFs::new();
    for (name, bytes) in snapshot {
        mem2.write_file(Path::new("/restored").join(name), bytes)
            .unwrap();
    }

    let db2 = Database::open_with_config(
        "/restored",
        DatabaseConfig::default()
            .with_buffer_pool_mb(4)
            .with_vfs(Vfs::Memory(mem2)),
    )
    .unwrap();
    assert!(db2.check_integrity().unwrap().is_empty());

    // Text index search works after snapshot reload
    let txt_res = db2
        .query(r#"CALL TEXT_SEARCH("doc_title_txt", "webassembly", "exact") YIELD ?object RETURN ?object.title"#)
        .unwrap();
    assert_eq!(txt_res.len(), 1);

    // Hybrid (BM25 + dense tensor) search works after snapshot reload
    let mut hp = Params::new();
    hp.insert(
        "qvec",
        Value::Tensor(Tensor::F32(Arc::from([0.9f32, 0.1, 0.0]))),
    );
    let hybrid_res = db2
        .query_with_params(
            r#"CALL HYBRID_SEARCH(
                sparse_index="doc_title_bm25", sparse_query="graph",
                dense_property="emb", dense_query=$qvec, dense_metric="cosine",
                limit=2
            ) YIELD ?object, ?score
            RETURN ?object.title, ?score"#,
            &hp,
        )
        .unwrap();
    assert_eq!(hybrid_res.len(), 2);
}

#[test]
fn memory_vfs_advisory_locking_enforces_single_writer_multi_reader() {
    let mem = MemFs::new();
    let make_cfg = |read_only: bool| {
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_read_only(read_only)
            .with_lock_file(true)
            .with_vfs(Vfs::Memory(mem.clone()))
    };

    // Exclusive writer holds lock
    let writer = Database::create_with_config("/locked.db", make_cfg(false)).unwrap();
    writer.execute("INSERT (n :Item {id: 1})").unwrap();

    assert!(matches!(
        Database::open_with_config("/locked.db", make_cfg(false)),
        Err(DatabaseError::DatabaseLocked(_))
    ));
    assert!(matches!(
        Database::open_with_config("/locked.db", make_cfg(true)),
        Err(DatabaseError::DatabaseLocked(_))
    ));

    drop(writer);

    // Multiple readers coexist and block a writer
    let r1 = Database::open_with_config("/locked.db", make_cfg(true)).unwrap();
    let r2 = Database::open_with_config("/locked.db", make_cfg(true)).unwrap();
    assert!(matches!(
        Database::open_with_config("/locked.db", make_cfg(false)),
        Err(DatabaseError::DatabaseLocked(_))
    ));
    assert_eq!(r1.query("MATCH (?n :Item) RETURN ?n.id").unwrap().len(), 1);
    assert_eq!(r2.query("MATCH (?n :Item) RETURN ?n.id").unwrap().len(), 1);

    drop(r1);
    drop(r2);

    // Writer succeeds once readers drop
    let writer2 = Database::open_with_config("/locked.db", make_cfg(false)).unwrap();
    writer2.execute("INSERT (n2 :Item {id: 2})").unwrap();
}

/// Custom `VfsBackend` delegating to `Vfs::Memory` while counting I/O calls, exercising
/// the pluggable `Vfs::Custom` / `FileBackend` extension point that OPFS will implement.
#[derive(Debug)]
struct CountingVfs {
    inner: Vfs,
    reads: Arc<AtomicU64>,
    writes: Arc<AtomicU64>,
    syncs: Arc<AtomicU64>,
}

#[derive(Debug)]
struct CountingFile {
    inner: DbFile,
    reads: Arc<AtomicU64>,
    writes: Arc<AtomicU64>,
    syncs: Arc<AtomicU64>,
}

impl FileBackend for CountingFile {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.read_exact_at(buf, offset)
    }

    fn write_all_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.inner.write_all_at(buf, offset)
    }

    fn write_all(&self, buf: &[u8]) -> io::Result<()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.inner.write_all(buf)
    }

    fn sync_data(&self) -> io::Result<()> {
        self.syncs.fetch_add(1, Ordering::Relaxed);
        self.inner.sync_data()
    }

    fn sync_all(&self) -> io::Result<()> {
        self.syncs.fetch_add(1, Ordering::Relaxed);
        self.inner.sync_all()
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }

    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }

    fn try_lock(&self, shared: bool) -> Result<(), FileLockError> {
        self.inner.try_lock(shared)
    }
}

impl VfsBackend for CountingVfs {
    fn open(&self, path: &Path, mode: OpenMode) -> io::Result<Box<dyn FileBackend>> {
        let inner = self.inner.open(path, mode)?;
        Ok(Box::new(CountingFile {
            inner,
            reads: Arc::clone(&self.reads),
            writes: Arc::clone(&self.writes),
            syncs: Arc::clone(&self.syncs),
        }))
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.inner.is_file(path)
    }

    fn file_len(&self, path: &Path) -> io::Result<u64> {
        self.inner.file_len(path)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.inner.read(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.inner.remove_file(path)
    }

    fn create_dir_all(&self, dir: &Path) -> io::Result<()> {
        self.inner.create_dir_all(dir)
    }

    fn read_dir_names(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        self.inner.read_dir_names(dir)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        self.syncs.fetch_add(1, Ordering::Relaxed);
        self.inner.sync_dir(dir)
    }
}

#[test]
fn custom_vfs_backend_end_to_end() {
    let reads = Arc::new(AtomicU64::new(0));
    let writes = Arc::new(AtomicU64::new(0));
    let syncs = Arc::new(AtomicU64::new(0));
    let backend = CountingVfs {
        inner: Vfs::memory(),
        reads: Arc::clone(&reads),
        writes: Arc::clone(&writes),
        syncs: Arc::clone(&syncs),
    };
    let vfs = Vfs::custom(backend);

    let db = Database::create_with_config(
        "/custom_graph",
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_vfs(vfs.clone()),
    )
    .unwrap();
    db.execute("INSERT (a :Node {v: 1}), (b :Node {v: 2}), (a)-[:LINK]->(b)")
        .unwrap();
    let explain = db
        .explain("MATCH (?a)-[:LINK]->(?b) RETURN ?a.v, ?b.v", true)
        .unwrap();
    assert_eq!(explain.result_rows, Some(1));
    assert!(db.check_integrity().unwrap().is_empty());

    assert!(writes.load(Ordering::Relaxed) > 0);
    assert!(syncs.load(Ordering::Relaxed) > 0);

    // Reopen via the same Custom Vfs and verify reads occur
    drop(db);
    let db2 = Database::open_with_config(
        "/custom_graph",
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_vfs(vfs),
    )
    .unwrap();
    let res = db2
        .query("MATCH (?a)-[:LINK]->(?b) RETURN ?a.v, ?b.v")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert!(reads.load(Ordering::Relaxed) > 0);
}

#[test]
fn interrupt_hook_cancels_query_stream_and_update() {
    use std::sync::atomic::AtomicBool;

    let mem = MemFs::new();
    let db = Database::create_with_config(
        "/cancel_db",
        DatabaseConfig::default()
            .with_buffer_pool_mb(2)
            .with_vfs(Vfs::Memory(mem)),
    )
    .unwrap();
    db.execute("INSERT (a :N {id: 1}), (b :N {id: 2})").unwrap();

    // Hook returning true interrupts a RowStream on first check
    let triggered = Arc::new(AtomicBool::new(true));
    let hook_flag = Arc::clone(&triggered);
    let mut stream = db
        .query_stream("MATCH (?n :N) RETURN ?n.id", &Params::new())
        .unwrap();
    stream.set_interrupt_hook(Some(Arc::new(move || hook_flag.load(Ordering::Relaxed))));
    assert!(matches!(
        stream.collect_all(),
        Err(DatabaseError::Interrupted)
    ));

    // Hook returning true also interrupts execute_with_cancel_and_hook
    let hook_flag2 = Arc::clone(&triggered);
    let res = db.execute_with_cancel_and_hook(
        "MATCH (?n :N) SET ?n.tag = \"x\"",
        &Params::new(),
        Arc::new(AtomicBool::new(false)),
        Some(Arc::new(move || hook_flag2.load(Ordering::Relaxed))),
    );
    assert!(matches!(res, Err(DatabaseError::Interrupted)));
}

#[test]
fn memory_vfs_bulk_import_from_str_with_tensors_and_integrity() {
    use tucodb::ImportConfig;

    let mem = MemFs::new();
    let qm = r#"
doc1 :Doc title:"graph database engine in webassembly" emb:tensor([1.0, 0.0, 0.0])
doc2 :Doc title:"browser opfs storage worker" emb:tensor([0.0, 1.0, 0.0])
doc1 :Doc emb:tensor([0.9, 0.1, 0.0])
doc1->doc2 :CITES weight:1.5
"#;

    let cfg = DatabaseConfig::default()
        .with_buffer_pool_mb(4)
        .with_vfs(Vfs::Memory(mem.clone()));

    let (db, summary) =
        Database::import_from_str(qm, "/imported_graph", ImportConfig::default(), cfg.clone())
            .unwrap();
    assert_eq!(summary.node_count, 2);
    assert_eq!(summary.edge_count, 1);
    assert_eq!(summary.parsing_errors, 0);
    assert!(db.check_integrity().unwrap().is_empty());

    let res = db
        .query("MATCH (?a :Doc)-[?e :CITES]->(?b :Doc) RETURN ?a.title, ?b.title, ?e.weight")
        .unwrap();
    assert_eq!(res.len(), 1);
    assert_eq!(
        res.rows()[0].get(0),
        Some(&Value::String(Arc::from(
            "graph database engine in webassembly"
        )))
    );
    assert_eq!(res.rows()[0].get(2), Some(&Value::Double(1.5)));

    drop(db);

    // Re-importing into the same non-empty virtual folder must be rejected
    let retry = Database::import_from_str(qm, "/imported_graph", ImportConfig::default(), cfg);
    assert!(matches!(
        retry,
        Err(DatabaseError::ImportTargetExists(_, _))
    ));
}
