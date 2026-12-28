//! Repeatable zero-dependency benchmark harness for `tucodb` covering:
//! - B+Tree `seek()` (small-stride galloping/sibling-leaf vs. multi-leaf skips)
//! - Leapfrog Triejoin cyclic triangle queries
//! - Indexed `DateTime` & `String` range pushdown scans
//! - Okapi BM25 sparse top-K (`CALL BM25_SEARCH`)
//! - Exact dense vector top-K (`TensorTopKScan`)
//! - Concurrent sparse + dense hybrid search (`CALL HYBRID_SEARCH` with RRF)
//!
//! Usage:
//!   cargo bench --bench engine_bench
//!   cargo bench --bench engine_bench -- --scale 20000 --iters 20 --dim 64 --filter hybrid

use std::fmt::Write as _;
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tucodb::{
    BPlusTree, BufferManager, Database, DatabaseConfig, ImportConfig, Params, Record, Tensor, Value,
};

struct BenchConfig {
    scale: usize,
    iters: usize,
    dim: usize,
    filter: Option<String>,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            scale: 5_000,
            iters: 15,
            dim: 64,
            filter: None,
        }
    }
}

struct BenchStats {
    name: &'static str,
    detail: String,
    rows: usize,
    min: Duration,
    median: Duration,
    mean: Duration,
}

/// Fast deterministic SplitMix64 PRNG for reproducible synthetic datasets.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        // Uniform in [-1.0, 1.0)
        let u = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
        u * 2.0 - 1.0
    }
}

fn parse_args() -> BenchConfig {
    let mut cfg = BenchConfig::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bench" => {}
            "-h" | "--help" => {
                eprintln!(
                    "Usage: cargo bench --bench engine_bench -- [OPTIONS]\n\
                     Options:\n\
                       --scale <N>       Number of graph nodes / documents (default: 5000)\n\
                       --iters <K>       Timed iterations per benchmark (default: 15)\n\
                       --dim <D>         Tensor embedding dimension (default: 64)\n\
                       --filter <SUB>    Run only benchmarks whose name contains SUB\n\
                       -h, --help        Show this help message"
                );
                std::process::exit(0);
            }
            "--scale" => {
                i += 1;
                cfg.scale = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--scale expects a positive integer");
            }
            "--iters" => {
                i += 1;
                cfg.iters = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--iters expects a positive integer");
            }
            "--dim" => {
                i += 1;
                cfg.dim = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--dim expects a positive integer");
            }
            "--filter" => {
                i += 1;
                cfg.filter = args.get(i).cloned();
            }
            other => {
                // Allow positional filter for convenience (matching `cargo bench -- <filter>`)
                if !other.starts_with('-') && cfg.filter.is_none() {
                    cfg.filter = Some(other.to_string());
                }
            }
        }
        i += 1;
    }
    cfg.scale = cfg.scale.max(100);
    cfg.iters = cfg.iters.max(1);
    cfg.dim = cfg.dim.clamp(2, 4096);
    cfg
}

fn should_run(cfg: &BenchConfig, name: &str) -> bool {
    match &cfg.filter {
        Some(f) => name.contains(f.as_str()),
        None => true,
    }
}

fn run_bench<F>(name: &'static str, detail: impl Into<String>, iters: usize, mut f: F) -> BenchStats
where
    F: FnMut() -> usize,
{
    // Warmup runs to populate buffer pool and JIT/branch predictors
    let warmup = iters.min(3);
    let mut rows = 0usize;
    for _ in 0..warmup {
        rows = f();
    }

    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        rows = f();
        samples.push(t0.elapsed());
    }
    samples.sort_unstable();

    let total: Duration = samples.iter().copied().sum();
    let min = samples[0];
    let median = samples[samples.len() / 2];
    let mean = total / (samples.len() as u32);

    BenchStats {
        name,
        detail: detail.into(),
        rows,
        min,
        median,
        mean,
    }
}

fn make_bpt_record(key: u64) -> Record<16> {
    let mut buf = [0u8; 16];
    buf[0..8].copy_from_slice(&(key / 16).to_be_bytes());
    buf[8..16].copy_from_slice(&(key % 16).to_be_bytes());
    Record::new(buf)
}

fn bench_bpt_seek(cfg: &BenchConfig, results: &mut Vec<BenchStats>) {
    let run_small = should_run(cfg, "bpt_seek_small_stride");
    let run_large = should_run(cfg, "bpt_seek_large_stride");
    if !run_small && !run_large {
        return;
    }

    let n_records = (cfg.scale * 10).max(50_000) as u64;
    let dir = TempDir::new().unwrap();
    let file_path = dir.path().join("bpt_seek.db");
    let bm = BufferManager::with_page_count(1024).unwrap();
    let gid = bm.register_graph(&file_path).unwrap();
    let tree = BPlusTree::<16>::create(bm, gid).unwrap();
    for k in 0..n_records {
        tree.insert(&make_bpt_record(k * 2)).unwrap();
    }

    if run_small {
        let stats = run_bench(
            "bpt_seek_small_stride",
            format!("{} recs, stride 7", n_records),
            cfg.iters,
            || {
                let mut it = tree
                    .get_range(&Record::zero(), &Record::max_value())
                    .unwrap();
                let mut hits = 0usize;
                let mut k = 0u64;
                while k < n_records * 2 {
                    it.seek(&make_bpt_record(k)).unwrap();
                    if it.peek().unwrap().is_some() {
                        hits += 1;
                    }
                    k += 7;
                }
                hits
            },
        );
        results.push(stats);
    }

    if run_large {
        let stats = run_bench(
            "bpt_seek_large_stride",
            format!("{} recs, stride 2003", n_records),
            cfg.iters,
            || {
                let mut it = tree
                    .get_range(&Record::zero(), &Record::max_value())
                    .unwrap();
                let mut hits = 0usize;
                let mut k = 0u64;
                while k < n_records * 2 {
                    it.seek(&make_bpt_record(k)).unwrap();
                    if it.peek().unwrap().is_some() {
                        hits += 1;
                    }
                    k += 2003;
                }
                hits
            },
        );
        results.push(stats);
    }
}

fn build_synthetic_qm(scale: usize, dim: usize) -> String {
    const VOCAB: &[&str] = &[
        "graph",
        "database",
        "vector",
        "hybrid",
        "search",
        "bm25",
        "leapfrog",
        "triejoin",
        "bplus",
        "transaction",
        "journal",
        "storage",
        "index",
        "query",
        "optimizer",
        "latency",
        "ranking",
        "fusion",
        "sparse",
        "dense",
        "embedding",
        "cosine",
        "engine",
        "rust",
    ];
    const PREFIXES: &[&str] = &["US", "EU", "AP", "LA", "CA", "UK", "DE", "JP"];

    let mut rng = Rng::new(0x5EED_CAFE_BABE_1234);
    let mut qm = String::with_capacity(scale * (dim * 8 + 140));
    let mut vec_buf = String::with_capacity(dim * 8);

    // 1. Emit N nodes with labels, timestamps, string codes, text bodies, and f32 tensors
    for i in 0..scale {
        let year = 2020 + (i % 7);
        let month = 1 + ((i / 7) % 12);
        let day = 1 + ((i / 84) % 28);
        let pfx = PREFIXES[i % PREFIXES.len()];
        let long_code = if i % 2 == 0 {
            format!("{}-{:05}", pfx, i)
        } else {
            format!("{}-REGION-{:05}", pfx, i)
        };

        // 10-word synthetic document body
        let w0 = VOCAB[rng.next_usize(VOCAB.len())];
        let w1 = VOCAB[rng.next_usize(VOCAB.len())];
        let w2 = VOCAB[rng.next_usize(VOCAB.len())];
        let w3 = VOCAB[rng.next_usize(VOCAB.len())];
        let w4 = VOCAB[rng.next_usize(VOCAB.len())];
        let w5 = VOCAB[rng.next_usize(VOCAB.len())];
        let w6 = VOCAB[rng.next_usize(VOCAB.len())];
        let w7 = VOCAB[rng.next_usize(VOCAB.len())];

        vec_buf.clear();
        vec_buf.push('[');
        for d in 0..dim {
            if d > 0 {
                vec_buf.push(',');
            }
            let val = rng.next_f32();
            let _ = write!(vec_buf, "{:.3}", val);
        }
        vec_buf.push(']');

        let _ = writeln!(
            qm,
            "N{i} :Doc code:\"{long_code}\" created:date(\"{year:04}-{month:02}-{day:02}\") \
             score:{score} body:\"{w0} {w1} {w2} {w3} {w4} {w5} {w6} {w7}\" \
             emb:tensor({vec_buf})",
            score = (i % 1000) as i64,
        );
    }

    // 2. Emit clustered triangles + sparse random background edges for Leapfrog join benchmarks
    let clusters = scale / 5;
    for c in 0..clusters {
        let base = c * 5;
        let a = base;
        let b = base + 1;
        let c1 = base + 2;
        let c2 = base + 3;
        let c3 = base + 4;
        // 3 triangles per 5-node cluster (a->b->c1, a->c1; b->c1->c2, b->c2; c1->c2->c3, c1->c3)
        let _ = writeln!(qm, "N{a} -> N{b} :LINK weight:1");
        let _ = writeln!(qm, "N{b} -> N{c1} :LINK weight:2");
        let _ = writeln!(qm, "N{a} -> N{c1} :LINK weight:3");
        let _ = writeln!(qm, "N{c1} -> N{c2} :LINK weight:4");
        let _ = writeln!(qm, "N{b} -> N{c2} :LINK weight:5");
        let _ = writeln!(qm, "N{c2} -> N{c3} :LINK weight:6");
        let _ = writeln!(qm, "N{c1} -> N{c3} :LINK weight:7");
    }

    // Add background cross-cluster edges (2 per node)
    for i in 0..scale {
        let t1 = (i + 1 + rng.next_usize(scale.min(128))) % scale;
        let t2 = rng.next_usize(scale);
        if t1 != i {
            let _ = writeln!(qm, "N{i} -> N{t1} :LINK weight:8");
        }
        if t2 != i && t2 != t1 {
            let _ = writeln!(qm, "N{i} -> N{t2} :LINK weight:9");
        }
    }

    qm
}

fn bench_engine_queries(cfg: &BenchConfig, results: &mut Vec<BenchStats>) {
    let want_triangle = should_run(cfg, "leapfrog_triangle_count");
    let want_dt_range = should_run(cfg, "range_datetime_scan");
    let want_str_range = should_run(cfg, "range_string_prefix");
    let want_bm25 = should_run(cfg, "bm25_top10_search");
    let want_dense = should_run(cfg, "dense_vector_top10");
    let want_hybrid = should_run(cfg, "hybrid_search_rrf_top10");

    if !(want_triangle || want_dt_range || want_str_range || want_bm25 || want_dense || want_hybrid)
    {
        return;
    }

    let t_setup = Instant::now();
    let qm = build_synthetic_qm(cfg.scale, cfg.dim);
    let tmp = TempDir::new().unwrap();
    let db_dir = tmp.path().join("bench_graph");
    let mut cursor = Cursor::new(qm.as_bytes());
    let (db, summary) = Database::import_from_reader(
        &mut cursor,
        &db_dir,
        ImportConfig::default(),
        DatabaseConfig::default().with_buffer_pool_mb(128),
    )
    .unwrap();
    drop(qm);

    if want_bm25 || want_hybrid {
        db.execute(
            r#"CREATE BM25 INDEX "doc_bm25" WITH {
                property: "body",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc",
                stopwords: "en"
            }"#,
        )
        .unwrap();
    }
    if want_bm25 {
        // Block-compressed twin of doc_bm25 for backend A/B comparison.
        db.execute(
            r#"CREATE BM25 INDEX "doc_bm25_blocks" WITH {
                property: "body",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc",
                stopwords: "en",
                backend: "blocks"
            }"#,
        )
        .unwrap();
    }

    println!(
        "Setup: {} nodes, {} edges, {}d f32 tensors ({} pages) ready in {:.2}s",
        summary.node_count,
        summary.edge_count,
        cfg.dim,
        summary.total_pages,
        t_setup.elapsed().as_secs_f64()
    );

    // Build deterministic query vector for dense / hybrid benchmarks
    let mut rng = Rng::new(0x1234_5678_9ABC_DEF0);
    let q_vec: Vec<f32> = (0..cfg.dim).map(|_| rng.next_f32()).collect();
    let mut vec_params = Params::new();
    vec_params.insert("q", Value::Tensor(Tensor::F32(Arc::from(q_vec.as_slice()))));

    let mut q_vec_lit = String::with_capacity(cfg.dim * 8);
    q_vec_lit.push('[');
    for (i, v) in q_vec.iter().enumerate() {
        if i > 0 {
            q_vec_lit.push(',');
        }
        let _ = write!(q_vec_lit, "{:.4}", v);
    }
    q_vec_lit.push(']');

    if want_triangle {
        let q = "MATCH (?a :Doc)-[:LINK]->(?b :Doc), (?b)-[:LINK]->(?c :Doc), (?a)-[:LINK]->(?c) RETURN COUNT(*)";
        let stats = run_bench(
            "leapfrog_triangle_count",
            format!("{} nodes, {} edges", summary.node_count, summary.edge_count),
            cfg.iters,
            || {
                let res = db.query(q).unwrap();
                match res.rows()[0].get(0) {
                    Some(Value::Int(n)) => *n as usize,
                    _ => res.len(),
                }
            },
        );
        results.push(stats);
    }

    if want_dt_range {
        let q = r#"MATCH (?d :Doc) WHERE ?d.created >= date("2023-01-01") AND ?d.created < date("2024-01-01") RETURN ?d"#;
        let stats = run_bench(
            "range_datetime_scan",
            format!("{} nodes, 1-year window", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);
    }

    if want_str_range {
        let q = r#"MATCH (?d :Doc) WHERE ?d.code >= "US" AND ?d.code < "UT" RETURN ?d"#;
        let stats = run_bench(
            "range_string_prefix",
            format!("{} nodes, StrInl+StrExt 'US*'", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);
    }

    if want_bm25 {
        let q = r#"CALL BM25_SEARCH("doc_bm25", "graph vector hybrid search", 10) YIELD ?object, ?score RETURN ?object, ?score"#;
        let stats = run_bench(
            "bm25_top10_search",
            format!("{} docs, 4 terms, k=10", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);

        // Same top-k via the declarative expression; the optimizer rewrites it into the
        // same Bm25SearchScan, so this should track bm25_top10_search. Unlabeled MATCH keeps
        // the comparison fair: a :Doc label would add a full-corpus EntityFilter the CALL
        // above does not build.
        let q = r#"MATCH (?d) LET ?s = BM25_SCORE(?d, "doc_bm25", "graph vector hybrid search") ORDER BY ?s DESC RETURN ?d, ?s LIMIT 10"#;
        let stats = run_bench(
            "bm25_score_top10_rewrite",
            format!("{} docs, 4 terms, k=10", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);

        // Fixed-floor retrieval via the WHERE BM25_SCORE threshold rewrite.
        let q = r#"MATCH (?d :Doc) WHERE BM25_SCORE(?d, "doc_bm25", "graph vector hybrid search") > 1.0 RETURN ?d"#;
        let stats = run_bench(
            "bm25_threshold_search",
            format!("{} docs, 4 terms, floor=1.0", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);

        // Block-compressed backend: same top-k via CALL and via the declarative rewrite.
        let q = r#"CALL BM25_SEARCH("doc_bm25_blocks", "graph vector hybrid search", 10) YIELD ?object, ?score RETURN ?object, ?score"#;
        let stats = run_bench(
            "bm25_blocks_top10_search",
            format!("{} docs, 4 terms, k=10", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);

        let q = r#"MATCH (?d) LET ?s = BM25_SCORE(?d, "doc_bm25_blocks", "graph vector hybrid search") ORDER BY ?s DESC RETURN ?d, ?s LIMIT 10"#;
        let stats = run_bench(
            "bm25_blocks_score_top10",
            format!("{} docs, 4 terms, k=10", summary.node_count),
            cfg.iters,
            || db.query(q).unwrap().len(),
        );
        results.push(stats);

        // Index build speed: drop + recreate per iteration. Fewer iterations than the
        // query benches: this is a bulk operation, not a point query.
        let create = r#"CREATE BM25 INDEX "doc_bm25" WITH {
                property: "body",
                normalization: "nfkdCasefold",
                tokenization: "wsSplitPunc",
                stopwords: "en"
            }"#;
        let stats = run_bench(
            "bm25_build",
            format!("{} docs, drop+create", summary.node_count),
            cfg.iters.min(5),
            || {
                db.execute(r#"DROP BM25 INDEX "doc_bm25""#).unwrap();
                db.execute(create).unwrap();
                1
            },
        );
        results.push(stats);
    }

    if want_dense {
        let q = "MATCH (?d :Doc) LET ?dist = COSINE_DISTANCE($q, ?d.emb) ORDER BY ?dist ASC RETURN ?d, ?dist LIMIT 10";
        let stats = run_bench(
            "dense_vector_top10",
            format!("{} x {}d f32, cosine k=10", summary.node_count, cfg.dim),
            cfg.iters,
            || db.query_with_params(q, &vec_params).unwrap().len(),
        );
        results.push(stats);
    }

    if want_hybrid {
        let q = format!(
            r#"CALL HYBRID_SEARCH(
                sparse_index="doc_bm25", sparse_query="graph vector hybrid search",
                dense_property="emb", dense_query=tensor({q_vec_lit}), dense_metric="cosine",
                fusion="rrf",
                rrf_k=60,
                limit=10
            ) YIELD ?object, ?score RETURN ?object, ?score"#
        );
        let stats = run_bench(
            "hybrid_search_rrf_top10",
            format!(
                "{} docs, BM25 + {}d cosine RRF",
                summary.node_count, cfg.dim
            ),
            cfg.iters,
            || db.query(&q).unwrap().len(),
        );
        results.push(stats);
    }
}

fn format_ms(d: Duration) -> String {
    format!("{:8.3} ms", d.as_secs_f64() * 1000.0)
}

fn main() {
    let cfg = parse_args();
    println!(
        "tucodb engine_bench (scale={}, iters={}, dim={})",
        cfg.scale, cfg.iters, cfg.dim
    );

    let mut results = Vec::new();
    bench_bpt_seek(&cfg, &mut results);
    bench_engine_queries(&cfg, &mut results);

    if results.is_empty() {
        println!("No benchmarks matched filter {:?}.", cfg.filter);
        return;
    }

    println!();
    println!(
        "{:<25} {:<31} {:>8} {:>11} {:>11} {:>11} {:>10}",
        "Benchmark", "Workload", "Rows", "Min", "Median", "Mean", "QPS"
    );
    println!("{}", "-".repeat(113));
    for r in &results {
        let qps = if r.median.as_secs_f64() > 0.0 {
            1.0 / r.median.as_secs_f64()
        } else {
            0.0
        };
        println!(
            "{:<25} {:<31} {:>8} {:>11} {:>11} {:>11} {:>9.1}/s",
            r.name,
            r.detail,
            r.rows,
            format_ms(r.min),
            format_ms(r.median),
            format_ms(r.mean),
            qps
        );
    }
}
