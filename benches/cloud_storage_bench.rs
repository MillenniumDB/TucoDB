//! Repeatable zero-dependency benchmark harness measuring the performance of Stage 1
//! cloud compute/storage separation changes:
//! 1. Shared vs. dedicated `BufferManager` concurrent multi-tenant read throughput
//! 2. Commit (`INSERT`) & `unload()` latency vs. shared `BufferManager` pool size
//! 3. Cross-tenant tail latency while one tenant hydrates from a slow remote `GraphStore`
//! 4. Write latency with `GraphStore` (`sync_on_write = true` vs `false` vs local-only)
//!
//! Usage:
//!   cargo bench --bench cloud_storage_bench

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tucodb::server::{ApiError, DatabaseManager, GraphStore, MultiDbOptions, PulledGraph};
use tucodb::{DatabaseConfig, Params};

#[derive(Debug, Default)]
struct BenchStore {
    objects: Mutex<HashMap<String, (Vec<u8>, u64)>>,
    pull_delay: Duration,
    push_delay: Duration,
}

impl BenchStore {
    fn new(pull_delay: Duration, push_delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            objects: Mutex::new(HashMap::new()),
            pull_delay,
            push_delay,
        })
    }
}

impl GraphStore for BenchStore {
    fn list_graphs(&self) -> Result<Vec<String>, ApiError> {
        Ok(self.objects.lock().unwrap().keys().cloned().collect())
    }

    fn exists(&self, name: &str) -> Result<bool, ApiError> {
        Ok(self.objects.lock().unwrap().contains_key(name))
    }

    fn pull_graph(
        &self,
        name: &str,
        local_dest: &Path,
        _read_only: bool,
    ) -> Result<Option<PulledGraph>, ApiError> {
        if !self.pull_delay.is_zero() {
            std::thread::sleep(self.pull_delay);
        }
        let obj = self.objects.lock().unwrap().get(name).cloned();
        let Some((bytes, generation)) = obj else {
            return Ok(None);
        };
        fs::write(local_dest, &bytes).map_err(|e| ApiError::internal(e.to_string()))?;
        Ok(Some(PulledGraph {
            generation: Some(generation.to_string()),
        }))
    }

    fn push_graph(
        &self,
        name: &str,
        local_src: &Path,
        _expected_generation: Option<&str>,
    ) -> Result<Option<String>, ApiError> {
        if !self.push_delay.is_zero() {
            std::thread::sleep(self.push_delay);
        }
        let bytes = fs::read(local_src).map_err(|e| ApiError::internal(e.to_string()))?;
        let mut g = self.objects.lock().unwrap();
        let next = g.get(name).map(|(_, v)| *v).unwrap_or(0) + 1;
        g.insert(name.to_string(), (bytes, next));
        Ok(Some(next.to_string()))
    }

    fn delete_graph(&self, name: &str) -> Result<(), ApiError> {
        self.objects.lock().unwrap().remove(name);
        Ok(())
    }
}

fn seed_graph(mgr: &DatabaseManager, name: &str, nodes: usize) {
    let db = mgr.create(name).unwrap();
    let mut tx = db.begin_write().unwrap();
    for i in 0..nodes {
        tx.execute(&format!(
            "INSERT (N{i} :Item {{idx: {i}, label: \"item_{i}\"}})"
        ))
        .unwrap();
        if i > 0 {
            tx.execute(&format!("INSERT (N{})-[:NEXT]->(N{i})", i - 1))
                .unwrap();
        }
    }
    tx.commit().unwrap();
}

fn fmt_us(d: Duration) -> String {
    let us = d.as_secs_f64() * 1_000_000.0;
    if us >= 1000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.1} us", us)
    }
}

fn percentile(sorted: &[Duration], pct: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// 1. Dedicated per-graph BufferManager vs Shared BufferManager under multi-thread hot reads.
fn bench_concurrent_reads() {
    println!("\n=== 1. Concurrent Multi-Tenant Hot Reads (8 graphs, 200 nodes each) ===");
    let num_graphs = 8usize;
    let queries_per_thread = 1_500usize;
    let mql = "MATCH (?a :Item)-[:NEXT]->(?b :Item) WHERE ?a.idx < 25 RETURN ?a.idx, ?b.idx";

    for shared in [false, true] {
        for threads in [1usize, 4, 8] {
            let dir = TempDir::new().unwrap();
            let opts = MultiDbOptions::default()
                .with_shared_buffer_pool(shared)
                .with_shared_buffer_pool_bytes(64 * 1024 * 1024)
                .with_create_default_graph(false);
            let db_cfg = DatabaseConfig::default().with_buffer_pool_mb(8);
            let mgr = Arc::new(
                DatabaseManager::multi_with_options(dir.path().to_path_buf(), db_cfg, opts)
                    .unwrap(),
            );
            for i in 0..num_graphs {
                seed_graph(&mgr, &format!("g{i}"), 200);
            }
            // Warm up all graphs
            for i in 0..num_graphs {
                let db = mgr.get(&format!("g{i}")).unwrap();
                let _ = db.query(mql).unwrap();
            }

            let barrier = Arc::new(Barrier::new(threads));
            let start = Instant::now();
            let mut handles = Vec::new();
            for t in 0..threads {
                let mgr = Arc::clone(&mgr);
                let barrier = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    let db_name = format!("g{}", t % num_graphs);
                    let params = Params::new();
                    barrier.wait();
                    let t0 = Instant::now();
                    for _ in 0..queries_per_thread {
                        let db = mgr.get(&db_name).unwrap();
                        let res = db.query_with_params(mql, &params).unwrap();
                        assert_eq!(res.len(), 25);
                    }
                    t0.elapsed()
                }));
            }
            let max_elapsed = handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .max()
                .unwrap();
            let _ = start;
            let total_q = (threads * queries_per_thread) as f64;
            let qps = total_q / max_elapsed.as_secs_f64();
            println!(
                "  mode={:<9} threads={:<2} total={:<8} throughput={:>9.0} q/s  avg={}",
                if shared { "shared" } else { "dedicated" },
                threads,
                fmt_us(max_elapsed),
                qps,
                fmt_us(max_elapsed / queries_per_thread as u32),
            );
        }
    }
}

/// 2. Commit (`INSERT`) and `unload()` scaling vs shared BufferManager pool size.
fn bench_pool_size_scaling() {
    println!("\n=== 2. Commit & Unload Latency vs Shared Buffer Pool Size ===");
    for pool_mb in [4usize, 64, 256, 1024] {
        let dir = TempDir::new().unwrap();
        let opts = MultiDbOptions::default()
            .with_shared_buffer_pool_bytes(pool_mb * 1024 * 1024)
            .with_create_default_graph(false);
        let mgr = DatabaseManager::multi_with_options(
            dir.path().to_path_buf(),
            DatabaseConfig::default(),
            opts,
        )
        .unwrap();

        // Populate 10 background graphs so page_map has realistic entries.
        for i in 0..10 {
            seed_graph(&mgr, &format!("bg{i}"), 100);
        }
        let target = mgr.create("target").unwrap();
        let mut commit_times = Vec::with_capacity(20);
        for i in 0..20 {
            let t0 = Instant::now();
            target
                .execute(&format!("INSERT (X{i} :Ping {{v: {i}}})"))
                .unwrap();
            commit_times.push(t0.elapsed());
        }
        drop(target);
        commit_times.sort();

        let t_unload = Instant::now();
        mgr.unload("target").unwrap();
        let unload_dur = t_unload.elapsed();

        println!(
            "  pool={:>4} MB ({:>7} frames) | commit p50={:<9} p99={:<9} | unload={}",
            pool_mb,
            (pool_mb * 1024 * 1024) / 4096,
            fmt_us(percentile(&commit_times, 0.50)),
            fmt_us(percentile(&commit_times, 0.99)),
            fmt_us(unload_dur),
        );
    }
}

/// 3. Hot tenant latency while a cold tenant hydrates from a simulated 50 ms GCS pull.
fn bench_hydration_stall() {
    println!("\n=== 3. Cross-Tenant Tail Latency During 50ms Remote Hydration ===");
    let store = BenchStore::new(Duration::from_millis(50), Duration::ZERO);
    let seed_dir = TempDir::new().unwrap();
    {
        let seed_mgr = DatabaseManager::multi_with_options(
            seed_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap();
        seed_graph(&seed_mgr, "hot", 100);
        seed_mgr.notify_write("hot").unwrap();
        for i in 0..4 {
            let name = format!("cold{i}");
            seed_graph(&seed_mgr, &name, 100);
            seed_mgr.notify_write(&name).unwrap();
        }
        seed_mgr.shutdown_all();
    }

    let pod_dir = TempDir::new().unwrap();
    let mgr = Arc::new(
        DatabaseManager::multi_with_options(
            pod_dir.path().to_path_buf(),
            DatabaseConfig::default(),
            MultiDbOptions::default()
                .with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>)
                .with_create_default_graph(false),
        )
        .unwrap(),
    );
    // Warm up "hot" tenant so it is already loaded in memory.
    let _ = mgr.get("hot").unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let hot_mgr = Arc::clone(&mgr);
    let hot_stop = Arc::clone(&stop);
    let hot_worker = std::thread::spawn(move || {
        let mut latencies = Vec::new();
        while !hot_stop.load(Ordering::Relaxed) {
            let t0 = Instant::now();
            let db = hot_mgr.get("hot").unwrap();
            let _ = db
                .query("MATCH (?n :Item) WHERE ?n.idx == 1 RETURN ?n.idx")
                .unwrap();
            latencies.push(t0.elapsed());
        }
        latencies
    });

    // Hydrate 4 cold tenants sequentially while hot tenant queries continuously.
    std::thread::sleep(Duration::from_millis(10));
    for i in 0..4 {
        let _ = mgr.get(&format!("cold{i}")).unwrap();
        std::thread::sleep(Duration::from_millis(15));
    }
    stop.store(true, Ordering::Relaxed);
    let mut lats = hot_worker.join().unwrap();
    lats.sort();
    println!(
        "  hot-tenant queries={} | p50={:<9} p95={:<9} p99={:<9} max={}",
        lats.len(),
        fmt_us(percentile(&lats, 0.50)),
        fmt_us(percentile(&lats, 0.95)),
        fmt_us(percentile(&lats, 0.99)),
        fmt_us(*lats.last().unwrap_or(&Duration::ZERO)),
    );
}

/// 4. Write + notify_write latency: local-only vs GraphStore sync_on_write(true) vs sync_on_write(false).
fn bench_write_sync_modes() {
    println!(
        "\n=== 4. Write Path Overhead (500-node graph, 20 sequential single-node INSERTs) ==="
    );

    for (label, use_store, sync_on_write) in [
        ("local_only (no store)", false, false),
        ("store + sync_on_write=true (0ms net)", true, true),
        ("store + sync_on_write=false + 1 sync", true, false),
    ] {
        let dir = TempDir::new().unwrap();
        let store = BenchStore::new(Duration::ZERO, Duration::ZERO);
        let mut opts = MultiDbOptions::default()
            .with_sync_on_write(sync_on_write)
            .with_create_default_graph(false);
        if use_store {
            opts = opts.with_graph_store(Arc::clone(&store) as Arc<dyn GraphStore>);
        }
        let mgr = DatabaseManager::multi_with_options(
            dir.path().to_path_buf(),
            DatabaseConfig::default(),
            opts,
        )
        .unwrap();
        seed_graph(&mgr, "w", 500);
        mgr.sync_graph("w").unwrap();

        let mut times = Vec::with_capacity(20);
        let total_t0 = Instant::now();
        for i in 0..20 {
            let t0 = Instant::now();
            let db = mgr.get("w").unwrap();
            db.execute(&format!("INSERT (W{i} :Extra {{v: {i}}})"))
                .unwrap();
            mgr.notify_write("w").unwrap();
            times.push(t0.elapsed());
        }
        if use_store && !sync_on_write {
            mgr.sync_graph("w").unwrap();
        }
        let total = total_t0.elapsed();
        times.sort();
        let file_kb = fs::metadata(mgr.get("w").unwrap().path())
            .map(|m| m.len() / 1024)
            .unwrap_or(0);
        println!(
            "  {:<38} db={:>4} KB | per-op p50={:<9} | total(20)={}",
            label,
            file_kb,
            fmt_us(percentile(&times, 0.50)),
            fmt_us(total),
        );
    }
}

fn main() {
    println!("TucoDB Stage 1 Cloud Compute/Storage Separation Benchmark");
    bench_concurrent_reads();
    bench_pool_size_scaling();
    bench_hydration_stall();
    bench_write_sync_modes();
}
