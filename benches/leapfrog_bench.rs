//! Targeted benchmark suite for Leapfrog Triejoin on a >1M-edge synthetic property graph.
//!
//! Run with:
//!   cargo bench --bench leapfrog_bench
//!
//! Options (pass after `--` when using `cargo bench`):
//!   --regen            Force regeneration of the synthetic 1.2M-edge database
//!   --db <path>        Database directory (default: target/bench_data/leapfrog_1m)
//!   --filter <substr>  Run only benchmark cases whose name contains <substr>
//!   --iters <N>        Measured iterations per query (default: 5)
//!   --warmup <N>       Warmup iterations per query (default: 1)
//!   --pool-mb <MB>     Buffer pool size in MB (default: 256)
//!   --explain          Print full EXPLAIN plan for every benchmark query
//!   --save <path>      Save baseline metrics to a TSV file
//!   --compare <path>   Compare median latency and page hits against a saved TSV file

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tucodb::query::optimizer::Optimizer;
use tucodb::query::parser::parse_query_with_params;
use tucodb::query::var::VarManager;
use tucodb::{
    BufferPoolStats, BulkImporter, Database, DatabaseConfig, ImportConfig, Params, Result,
};

const NUM_NODES: usize = 50_000;
const MIN_EXPECTED_EDGES: u64 = 1_000_000;

struct BenchCase {
    name: &'static str,
    targets: &'static str,
    query: &'static str,
}

const BENCH_CASES: &[BenchCase] = &[
    BenchCase {
        name: "triangle_dense_link",
        targets: "open_level reuse, enum_vars, seek/gallop, var.clone",
        query: "MATCH (?a)-[:LINK]->(?b), (?b)-[:LINK]->(?c), (?a)-[:LINK]->(?c) RETURN ?a, ?b, ?c",
    },
    BenchCase {
        name: "clique4_link",
        targets: "deep 4-lvl + 6 enum_vars, open_level reuse, devirt",
        query: "MATCH (?a)-[:LINK]->(?b), (?a)-[:LINK]->(?c), (?a)-[:LINK]->(?d), (?b)-[:LINK]->(?c), (?b)-[:LINK]->(?d), (?c)-[:LINK]->(?d) RETURN ?a, ?b, ?c, ?d",
    },
    BenchCase {
        name: "triangle_skewed_rare_edge",
        targets: "cardinality var order (:MENTORS 2k vs :KNOWS 850k)",
        query: "MATCH (?a)-[:KNOWS]->(?b), (?b)-[:MENTORS]->(?c), (?a)-[:KNOWS]->(?c) RETURN ?a, ?b, ?c",
    },
    BenchCase {
        name: "selective_prop_triangle",
        targets: "cardinality var order ({tier:0} card=20 vs :Person 50k)",
        query: "MATCH (?a :Person)-[:KNOWS]->(?b), (?b)-[:KNOWS]->(?c), (?a)-[:KNOWS]->(?c), (?c {tier: 0}) RETURN ?a, ?b, ?c",
    },
    BenchCase {
        name: "selective_prop_lower_degree",
        targets: "cardinality var order ({code:42} card=1, deg 3 vs deg 4)",
        query: "MATCH (?a :Person)-[:KNOWS]->(?b), (?a)-[:LINK]->(?c), (?a)-[:FOLLOWS]->(?d), (?b)-[:KNOWS]->(?c), (?b {code: 42}) RETURN ?a, ?b, ?c, ?d",
    },
    BenchCase {
        name: "sparse_dense_intersect",
        targets: "sparsest-first leapfrog_next, cross-leaf seek (:Rare 50)",
        query: "MATCH (?a :Person)-[:KNOWS]->(?b), (?a :Rare) RETURN ?a, ?b",
    },
    BenchCase {
        name: "hub_anchored_triangle",
        targets: "m==2 fast path, same-leaf gallop, open_level reuse",
        query: "MATCH (n0)-[:KNOWS]->(?b), (?b)-[:KNOWS]->(?c), (n0)-[:KNOWS]->(?c) RETURN ?b, ?c",
    },
    BenchCase {
        name: "cartesian_hazard_bridge",
        targets: "connected var ordering (avoids |Active|x|Vip| Cartesian)",
        query: "MATCH (?a :Person), (?a :Active), (?a)-[:MENTORS]->(?b), (?b)-[:MENTORS]->(?c), (?c)-[:MENTORS]->(?d), (?d :Person), (?d :Vip) RETURN ?a, ?b, ?c, ?d",
    },
    BenchCase {
        name: "multigraph_parallel_edges",
        targets: "O(1) leaf next_level, enum_vars (5x parallel :MSG)",
        query: "MATCH (?a)-[:MSG]->(?b), (?a)-[:FOLLOWS]->(?b) RETURN ?a, ?b",
    },
    BenchCase {
        name: "multi_label_strided_intersect",
        targets: "pure 3-way seek, leaf search_index, BufferManager hits",
        query: "MATCH (?a :Person), (?a :Active), (?a :Vip) RETURN ?a",
    },
];

struct CliConfig {
    db_dir: PathBuf,
    regen: bool,
    filter: Option<String>,
    iters: usize,
    warmup: usize,
    pool_mb: usize,
    show_explain: bool,
    save_path: Option<PathBuf>,
    compare_path: Option<PathBuf>,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            db_dir: PathBuf::from("target/bench_data/leapfrog_1m"),
            regen: false,
            filter: None,
            iters: 5,
            warmup: 1,
            pool_mb: 256,
            show_explain: false,
            save_path: None,
            compare_path: None,
        }
    }
}

fn parse_args() -> CliConfig {
    let mut cfg = CliConfig::default();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--bench" => {}
            "--regen" => cfg.regen = true,
            "--explain" => cfg.show_explain = true,
            "--db" => {
                i += 1;
                cfg.db_dir = PathBuf::from(args.get(i).expect("--db requires a path"));
            }
            "--filter" => {
                i += 1;
                cfg.filter = Some(args.get(i).expect("--filter requires a substring").clone());
            }
            "--iters" => {
                i += 1;
                cfg.iters = args
                    .get(i)
                    .expect("--iters requires a number")
                    .parse()
                    .expect("invalid --iters value");
            }
            "--warmup" => {
                i += 1;
                cfg.warmup = args
                    .get(i)
                    .expect("--warmup requires a number")
                    .parse()
                    .expect("invalid --warmup value");
            }
            "--pool-mb" => {
                i += 1;
                cfg.pool_mb = args
                    .get(i)
                    .expect("--pool-mb requires a number")
                    .parse()
                    .expect("invalid --pool-mb value");
            }
            "--save" => {
                i += 1;
                cfg.save_path = Some(PathBuf::from(args.get(i).expect("--save requires a path")));
            }
            "--compare" => {
                i += 1;
                cfg.compare_path = Some(PathBuf::from(
                    args.get(i).expect("--compare requires a path"),
                ));
            }
            "-h" | "--help" => {
                println!(
                    "Usage: cargo bench --bench leapfrog_bench -- [OPTIONS]\n\
                     \nOptions:\n\
                     \x20 --regen            Regenerate the synthetic 1.2M-edge graph\n\
                     \x20 --db <dir>         Database directory (default: target/bench_data/leapfrog_1m)\n\
                     \x20 --filter <substr>  Run only cases matching <substr>\n\
                     \x20 --iters <N>        Measured iterations per query (default: 5)\n\
                     \x20 --warmup <N>       Warmup iterations per query (default: 1)\n\
                     \x20 --pool-mb <MB>     Buffer pool size in MB (default: 256)\n\
                     \x20 --explain          Print EXPLAIN plan for each query\n\
                     \x20 --save <file>      Save TSV baseline metrics\n\
                     \x20 --compare <file>   Compare against saved TSV baseline"
                );
                std::process::exit(0);
            }
            other => {
                eprintln!("Unknown argument: {} (use --help)", other);
                std::process::exit(1);
            }
        }
        i += 1;
    }
    cfg
}

/// Deterministic xorshift64* PRNG for reproducible synthetic graph generation.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    #[inline]
    fn gen_range(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GenPhase {
    Nodes,
    KnowsBase,
    KnowsHubs,
    LinkClusters,
    LinkRandom,
    FollowsAndMsgPairs,
    FollowsRandom,
    Mentors,
    Done,
}

/// Zero-temp-file streaming `BufRead` generator that emits a deterministic ~1.21M-edge `.qm` graph.
struct SyntheticGraphReader {
    buf: Vec<u8>,
    pos: usize,
    phase: GenPhase,
    cursor: usize,
    rng: Rng,
}

impl SyntheticGraphReader {
    const CHUNK_TARGET: usize = 512 * 1024;

    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(Self::CHUNK_TARGET + 4096),
            pos: 0,
            phase: GenPhase::Nodes,
            cursor: 0,
            rng: Rng::new(0x5EED_CAFE_BABE_1337),
        }
    }

    fn refill(&mut self) {
        self.buf.clear();
        self.pos = 0;

        while self.buf.len() < Self::CHUNK_TARGET && self.phase != GenPhase::Done {
            match self.phase {
                GenPhase::Nodes => {
                    let i = self.cursor;
                    if i >= NUM_NODES {
                        self.phase = GenPhase::KnowsBase;
                        self.cursor = 0;
                        continue;
                    }
                    let tier = if i < 20 {
                        0
                    } else if i < 200 {
                        1
                    } else if i < 5_000 {
                        2
                    } else {
                        3
                    };
                    let _ = write!(self.buf, "n{} :Person", i);
                    if i.is_multiple_of(20) {
                        self.buf.extend_from_slice(b" :Active");
                    }
                    if i.is_multiple_of(100) {
                        self.buf.extend_from_slice(b" :Vip");
                    }
                    if i.is_multiple_of(1000) {
                        self.buf.extend_from_slice(b" :Rare");
                    }
                    let _ = write!(self.buf, " tier:{}", tier);
                    if i < 5_000 {
                        let _ = write!(self.buf, " code:{}", i);
                    }
                    self.buf.push(b'\n');
                    self.cursor += 1;
                }

                // ~800,000 :KNOWS edges (6 local DAG strides + 10 random per node)
                GenPhase::KnowsBase => {
                    let u = self.cursor;
                    if u >= NUM_NODES {
                        self.phase = GenPhase::KnowsHubs;
                        self.cursor = 0;
                        continue;
                    }
                    const STRIDES: [usize; 6] = [1, 2, 3, 5, 8, 13];
                    for d in STRIDES {
                        let v = u + d;
                        if v < NUM_NODES {
                            let _ = writeln!(self.buf, "n{} -> n{} :KNOWS", u, v);
                        }
                    }
                    for _ in 0..10 {
                        let mut v = self.rng.gen_range(NUM_NODES);
                        if v == u {
                            v = (v + 17) % NUM_NODES;
                        }
                        let _ = writeln!(self.buf, "n{} -> n{} :KNOWS", u, v);
                    }
                    self.cursor += 1;
                }

                // 50,000 hub :KNOWS edges (20 hubs n0..n19 x 2,500 neighbors each)
                GenPhase::KnowsHubs => {
                    const NUM_HUBS: usize = 20;
                    const HUB_DEG: usize = 2_500;
                    let h = self.cursor;
                    if h >= NUM_HUBS {
                        self.phase = GenPhase::LinkClusters;
                        self.cursor = 0;
                        continue;
                    }
                    // 1,000 dense nearby targets (20..1020) + 1,500 strided across whole graph
                    for k in 0..1_000 {
                        let v = 20 + k;
                        let _ = writeln!(self.buf, "n{} -> n{} :KNOWS", h, v);
                    }
                    for k in 1_000..HUB_DEG {
                        let v = 1_020 + ((k - 1_000) * 31 + h * 7) % (NUM_NODES - 1_020);
                        let _ = writeln!(self.buf, "n{} -> n{} :KNOWS", h, v);
                    }
                    self.cursor += 1;
                }

                // 81,600 clustered :LINK edges (800 clusters of 18 nodes, 2/3 edge density)
                GenPhase::LinkClusters => {
                    const NUM_CLUSTERS: usize = 800;
                    const CLUSTER_SIZE: usize = 18;
                    let c = self.cursor;
                    if c >= NUM_CLUSTERS {
                        self.phase = GenPhase::LinkRandom;
                        self.cursor = 0;
                        continue;
                    }
                    let base = c * CLUSTER_SIZE;
                    for i in 0..CLUSTER_SIZE {
                        for j in (i + 1)..CLUSTER_SIZE {
                            if (i + j) % 3 != 0 {
                                let _ = writeln!(self.buf, "n{} -> n{} :LINK", base + i, base + j);
                            }
                        }
                    }
                    self.cursor += 1;
                }

                // 170,000 random :LINK edges across entire 50k node space
                GenPhase::LinkRandom => {
                    const TOTAL_RANDOM_LINK: usize = 170_000;
                    let idx = self.cursor;
                    if idx >= TOTAL_RANDOM_LINK {
                        self.phase = GenPhase::FollowsAndMsgPairs;
                        self.cursor = 0;
                        continue;
                    }
                    let u = idx % NUM_NODES;
                    let mut v = self.rng.gen_range(NUM_NODES);
                    if v == u {
                        v = (v + 1) % NUM_NODES;
                    }
                    let _ = writeln!(self.buf, "n{} -> n{} :LINK", u, v);
                    self.cursor += 1;
                }

                // 10,000 pairs with 1 :FOLLOWS edge + 5 parallel :MSG edges (60,000 edges)
                GenPhase::FollowsAndMsgPairs => {
                    const NUM_PAIRS: usize = 10_000;
                    let k = self.cursor;
                    if k >= NUM_PAIRS {
                        self.phase = GenPhase::FollowsRandom;
                        self.cursor = 0;
                        continue;
                    }
                    let u = k * 5;
                    let v = (u + 7) % NUM_NODES;
                    let _ = writeln!(self.buf, "n{} -> n{} :FOLLOWS", u, v);
                    for _ in 0..5 {
                        let _ = writeln!(self.buf, "n{} -> n{} :MSG", u, v);
                    }
                    self.cursor += 1;
                }

                // 50,000 additional :FOLLOWS edges (1 per node)
                GenPhase::FollowsRandom => {
                    let u = self.cursor;
                    if u >= NUM_NODES {
                        self.phase = GenPhase::Mentors;
                        self.cursor = 0;
                        continue;
                    }
                    let mut v = self.rng.gen_range(NUM_NODES);
                    if v == u {
                        v = (v + 11) % NUM_NODES;
                    }
                    let _ = writeln!(self.buf, "n{} -> n{} :FOLLOWS", u, v);
                    self.cursor += 1;
                }

                // 2,000 rare :MENTORS edges:
                // - 100 3-hop paths (:Active -> mid1 -> mid2 -> :Vip) = 300 edges
                // - 200 edges closing :KNOWS triangles
                // - 1,500 scattered random edges
                GenPhase::Mentors => {
                    let k = self.cursor;
                    if k < 100 {
                        let a = k * 400; // % 20 == 0 (:Active)
                        let b = (a + 137) % NUM_NODES;
                        let c = (a + 271) % NUM_NODES;
                        let d = ((k * 5) % 500) * 100; // % 100 == 0 (:Vip)
                        let _ = writeln!(self.buf, "n{} -> n{} :MENTORS", a, b);
                        let _ = writeln!(self.buf, "n{} -> n{} :MENTORS", b, c);
                        let _ = writeln!(self.buf, "n{} -> n{} :MENTORS", c, d);
                        self.cursor += 1;
                    } else if k < 300 {
                        let idx = k - 100;
                        // b -> c with stride 2; node (b - 1) has local :KNOWS edges +1 (to b) and +3 (to c)
                        let b = idx * 200 + 1;
                        let c = b + 2;
                        let _ = writeln!(self.buf, "n{} -> n{} :MENTORS", b, c);
                        self.cursor += 1;
                    } else if k < 1_800 {
                        let u = self.rng.gen_range(NUM_NODES);
                        let mut v = self.rng.gen_range(NUM_NODES);
                        if v == u {
                            v = (v + 1) % NUM_NODES;
                        }
                        let _ = writeln!(self.buf, "n{} -> n{} :MENTORS", u, v);
                        self.cursor += 1;
                    } else {
                        self.phase = GenPhase::Done;
                    }
                }

                GenPhase::Done => break,
            }
        }
    }
}

impl Read for SyntheticGraphReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let avail = self.fill_buf()?;
        let n = avail.len().min(out.len());
        out[..n].copy_from_slice(&avail[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for SyntheticGraphReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.buf.len() && self.phase != GenPhase::Done {
            self.refill();
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
    }
}

fn ensure_database(cfg: &CliConfig) -> Result<Database> {
    let db_config = DatabaseConfig::default()
        .with_buffer_pool_mb(cfg.pool_mb)
        .with_read_only(true)
        .with_lock_file(false);

    let db_file = cfg.db_dir.join("graph.db");
    if !cfg.regen && db_file.exists() {
        let db = Database::open_with_config(&cfg.db_dir, db_config.clone())?;
        let stats = db.stats()?;
        if stats.edge_count >= MIN_EXPECTED_EDGES {
            println!(
                "Reusing cached benchmark DB at {} ({} nodes, {} edges, {} pages / {:.1} MB)",
                cfg.db_dir.display(),
                stats.node_count,
                stats.edge_count,
                stats.page_count,
                (stats.page_count as f64 * 4.0) / 1024.0
            );
            return Ok(db);
        }
        drop(db);
    }

    if cfg.db_dir.exists() {
        fs::remove_dir_all(&cfg.db_dir)?;
    }
    fs::create_dir_all(&cfg.db_dir)?;

    println!(
        "Generating & bulk-importing >1M-edge synthetic graph into {} ...",
        cfg.db_dir.display()
    );
    let t0 = Instant::now();
    let mut reader = SyntheticGraphReader::new();
    let mut importer = BulkImporter::new(ImportConfig::default())?;
    let summary = importer.import_from_reader(&mut reader, &cfg.db_dir)?;
    let elapsed = t0.elapsed().as_secs_f64();

    assert!(
        summary.edge_count >= MIN_EXPECTED_EDGES,
        "Expected >= {} edges, got {}",
        MIN_EXPECTED_EDGES,
        summary.edge_count
    );
    assert_eq!(
        summary.parsing_errors, 0,
        "Synthetic graph had {} parse errors",
        summary.parsing_errors
    );

    println!(
        "Built benchmark DB in {:.2}s: {} nodes, {} edges, {} labels, {} node props, {} pages ({:.1} MB)",
        elapsed,
        summary.node_count,
        summary.edge_count,
        summary.node_label_count,
        summary.node_key_count,
        summary.total_pages,
        (summary.total_pages as f64 * 4.0) / 1024.0
    );

    Database::open_with_config(&cfg.db_dir, db_config)
}

struct CaseResult {
    name: &'static str,
    used_leapfrog: bool,
    var_order: String,
    rows: u64,
    opt_ms: f64,
    min_ms: f64,
    median_ms: f64,
    page_hits: u64,
    page_misses: u64,
}

fn extract_leapfrog_vars(explain_str: &str) -> (bool, String) {
    for line in explain_str.lines() {
        if let Some(idx) = line.find("LeapfrogJoin") {
            let rest = &line[idx..];
            if let Some(vs) = rest.find("vars=[") {
                let after = &rest[vs + 6..];
                if let Some(end) = after.find(']') {
                    return (true, after[..end].to_string());
                }
            }
            return (true, "?".to_string());
        }
    }
    (false, "NON-LEAPFROG".to_string())
}

fn run_case(db: &Database, case: &BenchCase, cfg: &CliConfig) -> Result<CaseResult> {
    let params = Params::new();
    let catalog = db.catalog().clone();

    let t_opt = Instant::now();
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_params(case.query, &mut var_mgr, catalog.clone(), &params)
        .map_err(tucodb::DatabaseError::ParseError)?;
    let mut optimizer = Optimizer::new(catalog, var_mgr);
    let mut plan = optimizer.optimize_with_params(&op, &params)?;
    let mut ctx = optimizer.create_context();
    let opt_ms = t_opt.elapsed().as_secs_f64() * 1_000.0;

    let explain_str = plan.explain().format_tree(None);
    let (used_leapfrog, var_order) = extract_leapfrog_vars(&explain_str);

    if cfg.show_explain {
        println!("\n--- EXPLAIN {} ---", case.name);
        println!("Query: {}", case.query);
        println!("{}", explain_str);
    }

    // Warmup iterations (populates buffer pool pages)
    let mut expected_rows = 0u64;
    for w in 0..cfg.warmup {
        plan.begin(&mut ctx)?;
        let mut count = 0u64;
        while plan.next(&mut ctx)? {
            count += 1;
        }
        if w == 0 {
            expected_rows = count;
        }
    }

    // Measured iterations
    let mut durations: Vec<Duration> = Vec::with_capacity(cfg.iters);
    let mut total_hits = 0u64;
    let mut total_misses = 0u64;

    for iter_idx in 0..cfg.iters {
        let bp_before = db.buffer_pool_stats();
        let t0 = Instant::now();
        plan.begin(&mut ctx)?;
        let mut count = 0u64;
        while plan.next(&mut ctx)? {
            count += 1;
        }
        let dt = t0.elapsed();
        let bp_after = db.buffer_pool_stats();
        let delta = BufferPoolStats::delta(bp_after, bp_before);

        if cfg.warmup > 0 {
            assert_eq!(
                count, expected_rows,
                "Row count mismatch in {} on iter {}",
                case.name, iter_idx
            );
        } else if iter_idx == 0 {
            expected_rows = count;
        } else {
            assert_eq!(count, expected_rows);
        }

        durations.push(dt);
        total_hits += delta.page_hits;
        total_misses += delta.page_misses;
    }

    durations.sort();
    let min_ms = durations[0].as_secs_f64() * 1_000.0;
    let median_ms = durations[durations.len() / 2].as_secs_f64() * 1_000.0;

    Ok(CaseResult {
        name: case.name,
        used_leapfrog,
        var_order,
        rows: expected_rows,
        opt_ms,
        min_ms,
        median_ms,
        page_hits: total_hits / (cfg.iters as u64),
        page_misses: total_misses / (cfg.iters as u64),
    })
}

struct BaselineEntry {
    rows: u64,
    median_ms: f64,
    page_hits: u64,
}

fn load_baseline(path: &Path) -> io::Result<HashMap<String, BaselineEntry>> {
    let content = fs::read_to_string(path)?;
    let mut map = HashMap::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 4 {
            let name = cols[0].to_string();
            let rows = cols[1].parse().unwrap_or(0);
            let median_ms = cols[2].parse().unwrap_or(0.0);
            let page_hits = cols[3].parse().unwrap_or(0);
            map.insert(
                name,
                BaselineEntry {
                    rows,
                    median_ms,
                    page_hits,
                },
            );
        }
    }
    Ok(map)
}

fn save_baseline(path: &Path, results: &[CaseResult]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::File::create(path)?;
    writeln!(f, "name\trows\tmedian_ms\tpage_hits\tvar_order")?;
    for r in results {
        writeln!(
            f,
            "{}\t{}\t{:.6}\t{}\t{}",
            r.name, r.rows, r.median_ms, r.page_hits, r.var_order
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let cfg = parse_args();
    let db = ensure_database(&cfg)?;

    let baseline = match &cfg.compare_path {
        Some(p) => Some(load_baseline(p)?),
        None => None,
    };

    let selected: Vec<&BenchCase> = BENCH_CASES
        .iter()
        .filter(|c| match &cfg.filter {
            Some(f) => c.name.contains(f.as_str()),
            None => true,
        })
        .collect();

    println!(
        "\nRunning {} Leapfrog benchmark cases (warmup={}, iters={}, pool={} MB)...\n",
        selected.len(),
        cfg.warmup,
        cfg.iters,
        cfg.pool_mb
    );

    let mut results = Vec::with_capacity(selected.len());
    for case in &selected {
        let res = run_case(&db, case, &cfg)?;
        let lf_tag = if res.used_leapfrog { "LF" } else { "NO-LF!" };
        let cmp_str = if let Some(ref base_map) = baseline {
            if let Some(base) = base_map.get(res.name) {
                let speedup = base.median_ms / res.median_ms.max(1e-9);
                let row_warn = if base.rows != res.rows {
                    format!(" [ROW MISMATCH: base={}]", base.rows)
                } else {
                    String::new()
                };
                let hit_ratio = if res.page_hits > 0 {
                    base.page_hits as f64 / res.page_hits as f64
                } else {
                    0.0
                };
                format!(
                    " | {:6.2}x speed, {:5.2}x fewer hits{}",
                    speedup, hit_ratio, row_warn
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        println!(
            "{:<30} [{:<6}] rows={:<9} med={:8.3} ms (min={:8.3} ms, opt={:5.2} ms) hits={:<10} miss={:<6}{}",
            res.name,
            lf_tag,
            res.rows,
            res.median_ms,
            res.min_ms,
            res.opt_ms,
            res.page_hits,
            res.page_misses,
            cmp_str
        );
        println!("    vars=[{}] | targets: {}", res.var_order, case.targets);
        results.push(res);
    }

    let total_median_ms: f64 = results.iter().map(|r| r.median_ms).sum();
    let total_hits: u64 = results.iter().map(|r| r.page_hits).sum();
    println!(
        "\nTOTAL: median_sum = {:.3} ms, page_hits/iter = {}",
        total_median_ms, total_hits
    );

    if let Some(ref base_map) = baseline {
        let base_sum: f64 = results
            .iter()
            .filter_map(|r| base_map.get(r.name).map(|b| b.median_ms))
            .sum();
        if base_sum > 0.0 {
            println!(
                "OVERALL SPEEDUP vs baseline: {:.2}x ({:.3} ms -> {:.3} ms)",
                base_sum / total_median_ms.max(1e-9),
                base_sum,
                total_median_ms
            );
        }
    }

    if let Some(ref save_path) = cfg.save_path {
        save_baseline(save_path, &results)?;
        println!("Saved baseline to {}", save_path.display());
    }

    Ok(())
}
