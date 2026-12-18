//! Targeted benchmark suite for tuple ordering (`ORDER BY`) and fused `ORDER BY ... LIMIT K [OFFSET O]`
//! (`TopK`), covering both isolated operator microbenchmarks (zero I/O) and end-to-end MQL queries on
//! a persistent 100k-node / 300k-edge synthetic property graph.
//!
//! Run with:
//!   cargo bench --bench order_by_bench
//!
//! Options (pass after `--` when using `cargo bench`):
//!   --regen              Force regeneration of the synthetic 100k-node database
//!   --db <path>          Database directory (default: target/bench_data/order_by_100k)
//!   --filter <substr>    Run only benchmark cases whose name contains <substr>
//!   --micro-only         Run only isolated OrderBy/TopK operator microbenchmarks
//!   --e2e-only           Run only end-to-end MQL queries against the on-disk database
//!   --micro-rows <N>     Row count for isolated microbenchmarks (default: 100000)
//!   --iters <N>          Measured iterations per benchmark (default: 5)
//!   --warmup <N>         Warmup iterations per benchmark (default: 1)
//!   --pool-mb <MB>       Buffer pool size in MB (default: 256)
//!   --explain            Print full EXPLAIN plan for every end-to-end MQL query
//!   --save <path>        Save baseline metrics + output checksums to a TSV file
//!   --compare <path>     Compare median latency, page hits, and checksums against a saved TSV

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tucodb::query::context::ExecutionContext;
use tucodb::query::executor::binding::Binding;
use tucodb::query::executor::binding_iter::{BindingIter, OrderBy, TopK};
use tucodb::query::explain::PlanNode;
use tucodb::query::optimizer::Optimizer;
use tucodb::query::parser::parse_query_with_params;
use tucodb::query::var::{Var, VarManager, VarType};
use tucodb::{
    BufferPoolStats, BulkImporter, Database, DatabaseConfig, DateTime, GraphCatalog, ImportConfig,
    Params, Result, Value,
};

const NUM_NODES: usize = 100_000;
const MIN_EXPECTED_EDGES: u64 = 250_000;

struct CliConfig {
    db_dir: PathBuf,
    regen: bool,
    filter: Option<String>,
    micro_only: bool,
    e2e_only: bool,
    micro_rows: usize,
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
            db_dir: PathBuf::from("target/bench_data/order_by_100k"),
            regen: false,
            filter: None,
            micro_only: false,
            e2e_only: false,
            micro_rows: 100_000,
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
            "-h" | "--help" => {
                eprintln!(
                    "Usage: cargo bench --bench order_by_bench -- [OPTIONS]\n\
                     Options:\n\
                       --regen              Force regeneration of synthetic 100k-node database\n\
                       --db <path>          Database directory (default: target/bench_data/order_by_100k)\n\
                       --filter <substr>    Run only cases whose name contains <substr>\n\
                       --micro-only         Run only isolated OrderBy/TopK operator microbenchmarks\n\
                       --e2e-only           Run only end-to-end MQL queries\n\
                       --micro-rows <N>     Row count for microbenchmarks (default: 100000)\n\
                       --iters <N>          Measured iterations per case (default: 5)\n\
                       --warmup <N>         Warmup iterations per case (default: 1)\n\
                       --pool-mb <MB>       Buffer pool size in MB (default: 256)\n\
                       --explain            Print EXPLAIN plans for end-to-end queries\n\
                       --save <path>        Save metrics + checksums to TSV\n\
                       --compare <path>     Compare against saved TSV baseline"
                );
                std::process::exit(0);
            }
            "--regen" => cfg.regen = true,
            "--micro-only" => cfg.micro_only = true,
            "--e2e-only" => cfg.e2e_only = true,
            "--explain" => cfg.show_explain = true,
            "--db" => {
                i += 1;
                cfg.db_dir = PathBuf::from(args.get(i).expect("--db requires a path"));
            }
            "--filter" => {
                i += 1;
                cfg.filter = Some(args.get(i).expect("--filter requires a substring").clone());
            }
            "--micro-rows" => {
                i += 1;
                cfg.micro_rows = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--micro-rows expects an integer");
            }
            "--iters" => {
                i += 1;
                cfg.iters = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--iters expects an integer");
            }
            "--warmup" => {
                i += 1;
                cfg.warmup = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--warmup expects an integer");
            }
            "--pool-mb" => {
                i += 1;
                cfg.pool_mb = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .expect("--pool-mb expects an integer");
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
            other => {
                if !other.starts_with('-') && cfg.filter.is_none() {
                    cfg.filter = Some(other.to_string());
                }
            }
        }
        i += 1;
    }
    cfg.micro_rows = cfg.micro_rows.max(100);
    cfg.iters = cfg.iters.max(1);
    cfg
}

/// Deterministic SplitMix64 PRNG.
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
}

// ---------------------------------------------------------------------------
// Synthetic Streaming .qm Reader (for cached 100k-node / 300k-edge DB)
// ---------------------------------------------------------------------------

struct OrderByGraphReader {
    phase: u8,
    idx: usize,
    rng: Rng,
    buf: Vec<u8>,
    pos: usize,
}

impl OrderByGraphReader {
    fn new() -> Self {
        Self {
            phase: 0,
            idx: 0,
            rng: Rng::new(0x0ADE_B700_2026_1210),
            buf: Vec::with_capacity(64 * 1024),
            pos: 0,
        }
    }

    fn refill(&mut self) {
        self.buf.clear();
        self.pos = 0;

        const PREFIXES: &[&str] = &["US", "EU", "AP", "LA", "CA", "UK", "DE", "JP"];
        let mut line = String::with_capacity(256);

        while self.buf.len() < 48 * 1024 {
            line.clear();
            match self.phase {
                0 => {
                    if self.idx >= NUM_NODES {
                        self.phase = 1;
                        self.idx = 0;
                        continue;
                    }
                    let i = self.idx;
                    let score = (self.rng.next_u64() % 1_000_000) as i64 - 500_000;
                    let tier = (self.rng.next_u64() % 20) as i64;
                    let ratio = ((self.rng.next_u64() % 200_000) as f64 - 100_000.0) / 100.0;
                    let year = 2015 + (self.rng.next_usize(12));
                    let month = 1 + self.rng.next_usize(12);
                    let day = 1 + self.rng.next_usize(28);
                    let hour = self.rng.next_usize(24);
                    let min = self.rng.next_usize(60);
                    let sec = self.rng.next_usize(60);
                    let pfx = PREFIXES[self.rng.next_usize(PREFIXES.len())];
                    let suffix = self.rng.next_u64() % 999_999;

                    // Mix of short inline names and long shared-prefix codes
                    let _ = writeln!(
                        line,
                        "p{i} :Person score:{score} tier:{tier} ratio:{ratio:.2} \
                         created:datetime(\"{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z\") \
                         code:\"{pfx}-ORG-{suffix:06}\" name:\"u{n}\"",
                        n = self.rng.next_u64() % 999_999
                    );
                    self.buf.extend_from_slice(line.as_bytes());
                    self.idx += 1;
                }
                1 => {
                    if self.idx >= NUM_NODES {
                        self.phase = 2;
                        break;
                    }
                    let src = self.idx;
                    // 3 outgoing :KNOWS edges per node -> 300,000 edges
                    for _ in 0..3 {
                        let dst = self.rng.next_usize(NUM_NODES);
                        if dst != src {
                            let weight = (self.rng.next_u64() % 100_000) as i64;
                            line.clear();
                            let _ = writeln!(line, "p{src} -> p{dst} :KNOWS weight:{weight}");
                            self.buf.extend_from_slice(line.as_bytes());
                        }
                    }
                    self.idx += 1;
                }
                _ => break,
            }
        }
    }
}

impl Read for OrderByGraphReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            self.refill();
            if self.buf.is_empty() {
                return Ok(0);
            }
        }
        let n = (self.buf.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl BufRead for OrderByGraphReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.buf.len() {
            self.refill();
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
    }
}

fn ensure_database(cfg: &CliConfig) -> Result<Database> {
    let db_file = cfg.db_dir.join("graph.db");
    let needs_build = cfg.regen || !db_file.exists();

    if !needs_build {
        let db = Database::open_with_config(
            &cfg.db_dir,
            DatabaseConfig::default()
                .with_buffer_pool_mb(cfg.pool_mb)
                .with_read_only(true),
        )?;
        let st = db.stats()?;
        if st.node_count as usize >= NUM_NODES && st.edge_count >= MIN_EXPECTED_EDGES {
            println!(
                "Using cached DB at {} ({} nodes, {} edges, {} pages)",
                cfg.db_dir.display(),
                st.node_count,
                st.edge_count,
                st.page_count
            );
            return Ok(db);
        }
    }

    if cfg.db_dir.exists() {
        let _ = fs::remove_dir_all(&cfg.db_dir);
    }
    fs::create_dir_all(&cfg.db_dir)?;

    println!(
        "Generating synthetic ORDER BY dataset ({} nodes, ~300k edges) into {}...",
        NUM_NODES,
        cfg.db_dir.display()
    );
    let t0 = Instant::now();
    let mut reader = OrderByGraphReader::new();
    let mut importer = BulkImporter::new(ImportConfig::default())?;
    let summary = importer.import_from_reader(&mut reader, &cfg.db_dir)?;
    println!(
        "Imported {} nodes, {} edges ({} pages) in {:.2}s",
        summary.node_count,
        summary.edge_count,
        summary.total_pages,
        t0.elapsed().as_secs_f64()
    );

    Database::open_with_config(
        &cfg.db_dir,
        DatabaseConfig::default()
            .with_buffer_pool_mb(cfg.pool_mb)
            .with_read_only(true),
    )
}

// ---------------------------------------------------------------------------
// Layer A: Isolated Operator Microbenchmarks (Zero Disk / B+Tree Noise)
// ---------------------------------------------------------------------------

/// Zero-overhead pre-materialized `BindingIter` source so microbenchmarks measure
/// ONLY `OrderBy` / `TopK` execution time without B+Tree or expression overhead.
#[derive(Debug)]
struct VecBindingIter {
    rows: Arc<[Binding]>,
    cursor: usize,
}

impl VecBindingIter {
    fn new(rows: Arc<[Binding]>) -> Self {
        Self { rows, cursor: 0 }
    }
}

impl BindingIter for VecBindingIter {
    fn begin(&mut self, _ctx: &mut ExecutionContext) -> Result<()> {
        self.cursor = 0;
        Ok(())
    }

    fn next(&mut self, ctx: &mut ExecutionContext) -> Result<bool> {
        if self.cursor < self.rows.len() {
            ctx.binding = self.rows[self.cursor].clone();
            self.cursor += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn assign_nulls(&mut self, _ctx: &mut ExecutionContext) {}

    fn explain(&self) -> PlanNode {
        PlanNode::new("VecBindingIter")
    }
}

#[derive(Clone, Copy)]
enum MicroDatasetKind {
    IntRandom,
    IntSorted,
    IntReverse,
    DoubleRandom,
    DateTimeRandom,
    StringSharedPrefix,
    MultiKeyTies,
    Wide16VarsInt,
}

struct MicroCase {
    name: &'static str,
    targets: &'static str,
    dataset: MicroDatasetKind,
    criteria: &'static [(usize, bool)],
    /// `None` => full `OrderBy`; `Some((limit, offset))` => `TopK`
    top_k: Option<(usize, usize)>,
}

const MICRO_CASES: &[MicroCase] = &[
    MicroCase {
        name: "micro_orderby_int_rand",
        targets: "full sort, single Int ASC (radix / sort_unstable target)",
        dataset: MicroDatasetKind::IntRandom,
        criteria: &[(1, true)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_int_sorted",
        targets: "full sort, already-sorted Int ASC (adaptive sort check)",
        dataset: MicroDatasetKind::IntSorted,
        criteria: &[(1, true)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_double_rand",
        targets: "full sort, single Double DESC with negatives",
        dataset: MicroDatasetKind::DoubleRandom,
        criteria: &[(1, false)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_datetime_rand",
        targets: "full sort, single DateTime ASC",
        dataset: MicroDatasetKind::DateTimeRandom,
        criteria: &[(1, true)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_str_prefix",
        targets: "full sort, long strings with shared 8-byte prefix",
        dataset: MicroDatasetKind::StringSharedPrefix,
        criteria: &[(1, true)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_multikey_ties",
        targets: "full sort, 3 keys (Int[0..10] ASC, Str DESC, Dbl ASC)",
        dataset: MicroDatasetKind::MultiKeyTies,
        criteria: &[(1, true), (2, false), (3, true)],
        top_k: None,
    },
    MicroCase {
        name: "micro_orderby_wide_16vars",
        targets: "full sort, 16-var Binding (live-var arena / flat tuple target)",
        dataset: MicroDatasetKind::Wide16VarsInt,
        criteria: &[(1, false)],
        top_k: None,
    },
    MicroCase {
        name: "micro_topk_k1_int_rand",
        targets: "LIMIT 1 special case (zero-heap linear scan)",
        dataset: MicroDatasetKind::IntRandom,
        criteria: &[(1, false)],
        top_k: Some((1, 0)),
    },
    MicroCase {
        name: "micro_topk_k10_int_rand",
        targets: "LIMIT 10 random Int (compare-before-clone + in-place heap)",
        dataset: MicroDatasetKind::IntRandom,
        criteria: &[(1, false)],
        top_k: Some((10, 0)),
    },
    MicroCase {
        name: "micro_topk_k10_int_reverse",
        targets: "LIMIT 10 worst-case input (every row beats heap root)",
        dataset: MicroDatasetKind::IntReverse,
        criteria: &[(1, true)],
        top_k: Some((10, 0)),
    },
    MicroCase {
        name: "micro_topk_k100_str_prefix",
        targets: "LIMIT 100 long strings (avoid Arc clones on rejected rows)",
        dataset: MicroDatasetKind::StringSharedPrefix,
        criteria: &[(1, true)],
        top_k: Some((100, 0)),
    },
    MicroCase {
        name: "micro_topk_k10_off500_multi",
        targets: "LIMIT 10 OFFSET 500 multi-key (keep=510 heap)",
        dataset: MicroDatasetKind::MultiKeyTies,
        criteria: &[(1, true), (2, false), (3, true)],
        top_k: Some((10, 500)),
    },
    MicroCase {
        name: "micro_topk_k10_wide_16vars",
        targets: "LIMIT 10 wide 16-var Binding (massive clone elimination)",
        dataset: MicroDatasetKind::Wide16VarsInt,
        criteria: &[(1, false)],
        top_k: Some((10, 0)),
    },
    MicroCase {
        name: "micro_topk_large_k25pct",
        targets: "LIMIT N/4 (large-K regime: heap vs chunked Quickselect)",
        dataset: MicroDatasetKind::IntRandom,
        criteria: &[(1, true)],
        top_k: Some((25_000, 0)),
    },
];

fn build_micro_dataset(kind: MicroDatasetKind, n: usize) -> (Arc<[Binding]>, usize) {
    let mut rng = Rng::new(0xBEEF_F00D_1234_5678);
    let width = match kind {
        MicroDatasetKind::MultiKeyTies => 4,
        MicroDatasetKind::Wide16VarsInt => 16,
        _ => 2,
    };
    let mut rows = Vec::with_capacity(n);

    for i in 0..n {
        let mut b = Binding::new(width);
        b.set_by_id(0, Value::Int(i as i64));
        match kind {
            MicroDatasetKind::IntRandom => {
                let v = (rng.next_u64() % 10_000_000) as i64 - 5_000_000;
                b.set_by_id(1, Value::Int(v));
            }
            MicroDatasetKind::IntSorted => {
                b.set_by_id(1, Value::Int(i as i64));
            }
            MicroDatasetKind::IntReverse => {
                b.set_by_id(1, Value::Int((n - i) as i64));
            }
            MicroDatasetKind::DoubleRandom => {
                let v = ((rng.next_u64() % 2_000_000) as f64 - 1_000_000.0) / 137.0;
                b.set_by_id(1, Value::Double(v));
            }
            MicroDatasetKind::DateTimeRandom => {
                let year = 2000 + rng.next_usize(30) as i32;
                let month = 1 + rng.next_usize(12) as u8;
                let day = 1 + rng.next_usize(28) as u8;
                let hour = rng.next_usize(24) as u8;
                let min = rng.next_usize(60) as u8;
                let sec = rng.next_usize(60) as u8;
                let dt =
                    DateTime::new_datetime(year, month, day, hour, min, sec, 0, Some(0)).unwrap();
                b.set_by_id(1, Value::DateTime(dt));
            }
            MicroDatasetKind::StringSharedPrefix => {
                let s = format!("acct_00_{:08}", rng.next_u64() % 10_000_000);
                b.set_by_id(1, Value::string(s));
            }
            MicroDatasetKind::MultiKeyTies => {
                b.set_by_id(1, Value::Int((rng.next_u64() % 10) as i64));
                b.set_by_id(2, Value::string(format!("grp_{:04}", rng.next_u64() % 500)));
                let d = ((rng.next_u64() % 100_000) as f64) / 100.0;
                b.set_by_id(3, Value::Double(d));
            }
            MicroDatasetKind::Wide16VarsInt => {
                let v = (rng.next_u64() % 10_000_000) as i64;
                b.set_by_id(1, Value::Int(v));
                for col in 2..16 {
                    if col % 3 == 0 {
                        b.set_by_id(
                            col,
                            Value::string(format!("payload_col{}_{}", col, i % 1000)),
                        );
                    } else {
                        b.set_by_id(col, Value::Int((i * col) as i64));
                    }
                }
            }
        }
        rows.push(b);
    }

    (Arc::from(rows), width)
}

fn make_criteria(spec: &[(usize, bool)]) -> Vec<(Var, bool)> {
    spec.iter()
        .map(|&(id, asc)| (Var::new(id, format!("v{}", id), VarType::Value, 0), asc))
        .collect()
}

/// Computes an order-sensitive checksum over the sort-key columns of every emitted row.
/// (Only hashes the sort criteria values, so ties in unstable sorts still yield an identical hash!)
fn hash_criteria_values(hasher: &mut DefaultHasher, binding: &Binding, criteria: &[(Var, bool)]) {
    for (v, _) in criteria {
        binding.get(v).hash(hasher);
    }
}

struct CaseResult {
    name: &'static str,
    kind_tag: &'static str,
    rows: u64,
    min_ms: f64,
    median_ms: f64,
    mean_ms: f64,
    page_hits: u64,
    page_misses: u64,
    checksum: u64,
    targets: &'static str,
}

fn run_micro_case(
    catalog: Arc<GraphCatalog>,
    case: &MicroCase,
    cfg: &CliConfig,
) -> Result<CaseResult> {
    let (rows_arc, width) = build_micro_dataset(case.dataset, cfg.micro_rows);
    let criteria = make_criteria(case.criteria);
    let eff_top_k = case.top_k.map(|(lim, off)| {
        if case.name == "micro_topk_large_k25pct" {
            ((cfg.micro_rows / 4).max(1), off)
        } else {
            (lim, off)
        }
    });

    let run_once = || -> Result<(u64, u64)> {
        let child: Box<dyn BindingIter> = Box::new(VecBindingIter::new(Arc::clone(&rows_arc)));
        let mut iter: Box<dyn BindingIter> = match eff_top_k {
            None => Box::new(OrderBy::new(child, criteria.clone())),
            Some((lim, off)) => Box::new(TopK::new(child, criteria.clone(), off, lim)),
        };
        let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, width);
        iter.begin(&mut ctx)?;
        let mut count = 0u64;
        let mut hasher = DefaultHasher::new();
        while iter.next(&mut ctx)? {
            hash_criteria_values(&mut hasher, &ctx.binding, &criteria);
            count += 1;
        }
        Ok((count, hasher.finish()))
    };

    let mut expected = (0u64, 0u64);
    for _ in 0..cfg.warmup {
        expected = run_once()?;
    }

    let mut durations = Vec::with_capacity(cfg.iters);
    for i in 0..cfg.iters {
        let t0 = Instant::now();
        let res = run_once()?;
        durations.push(t0.elapsed());
        if cfg.warmup > 0 || i > 0 {
            assert_eq!(res, expected, "Non-deterministic output in {}", case.name);
        } else {
            expected = res;
        }
    }

    durations.sort();
    let min_ms = durations[0].as_secs_f64() * 1_000.0;
    let median_ms = durations[durations.len() / 2].as_secs_f64() * 1_000.0;
    let mean_ms = (durations.iter().copied().sum::<Duration>().as_secs_f64() * 1_000.0)
        / (durations.len() as f64);

    Ok(CaseResult {
        name: case.name,
        kind_tag: if eff_top_k.is_some() { "TopK" } else { "Order" },
        rows: expected.0,
        min_ms,
        median_ms,
        mean_ms,
        page_hits: 0,
        page_misses: 0,
        checksum: expected.1,
        targets: case.targets,
    })
}

// ---------------------------------------------------------------------------
// Layer B: End-to-End MQL Queries on Cached 100k-Node / 300k-Edge DB
// ---------------------------------------------------------------------------

struct E2eCase {
    name: &'static str,
    targets: &'static str,
    query: &'static str,
    /// Column indices (in RETURN projection) that represent the ORDER BY sort keys for checksum.
    key_cols: &'static [usize],
}

const E2E_CASES: &[E2eCase] = &[
    E2eCase {
        name: "e2e_orderby_int_full",
        targets: "100k full OrderBy Int DESC",
        query: "MATCH (?p :Person) ORDER BY ?p.score DESC RETURN ?p.score, ?p",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_int_k1",
        targets: "100k TopK Int DESC LIMIT 1",
        query: "MATCH (?p :Person) ORDER BY ?p.score DESC RETURN ?p.score, ?p LIMIT 1",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_int_k10",
        targets: "100k TopK Int DESC LIMIT 10 (compare-before-clone)",
        query: "MATCH (?p :Person) ORDER BY ?p.score DESC RETURN ?p.score, ?p LIMIT 10",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_int_k100",
        targets: "100k TopK Int ASC LIMIT 100 (index-ordered candidate)",
        query: "MATCH (?p :Person) ORDER BY ?p.score ASC RETURN ?p.score, ?p LIMIT 100",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_int_k10_off500",
        targets: "100k TopK Int DESC LIMIT 10 OFFSET 500 (pagination)",
        query: "MATCH (?p :Person) ORDER BY ?p.score DESC RETURN ?p.score, ?p LIMIT 10 OFFSET 500",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_datetime_k10",
        targets: "100k TopK DateTime ASC LIMIT 10",
        query: "MATCH (?p :Person) ORDER BY ?p.created ASC RETURN ?p.created, ?p LIMIT 10",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_topk_string_k20",
        targets: "100k TopK external String ASC LIMIT 20",
        query: "MATCH (?p :Person) ORDER BY ?p.code ASC RETURN ?p.code, ?p LIMIT 20",
        key_cols: &[0],
    },
    E2eCase {
        name: "e2e_orderby_multikey_full",
        targets: "100k full OrderBy 3 keys (tier, score, name)",
        query: "MATCH (?p :Person) ORDER BY ?p.tier ASC, ?p.score DESC, ?p.name ASC RETURN ?p.tier, ?p.score, ?p.name, ?p",
        key_cols: &[0, 1, 2],
    },
    E2eCase {
        name: "e2e_topk_multikey_k25",
        targets: "100k TopK 3 keys LIMIT 25",
        query: "MATCH (?p :Person) ORDER BY ?p.tier ASC, ?p.score DESC, ?p.name ASC RETURN ?p.tier, ?p.score, ?p.name, ?p LIMIT 25",
        key_cols: &[0, 1, 2],
    },
    E2eCase {
        name: "e2e_topk_join_wide_k20",
        targets: "join (~15k rows) + wide Binding + TopK LIMIT 20",
        query: "MATCH (?a :Person {tier: 0})-[?e :KNOWS]->(?b :Person) ORDER BY ?e.weight DESC, ?b.score ASC RETURN ?e.weight, ?b.score, ?a, ?b LIMIT 20",
        key_cols: &[0, 1],
    },
    E2eCase {
        name: "e2e_distinct_orderby_k20",
        targets: "DISTINCT + ORDER BY + LIMIT 20 (currently skips TopK)",
        query: "MATCH (?p :Person) ORDER BY ?p.tier ASC, ?p.score DESC RETURN DISTINCT ?p.tier, ?p.score LIMIT 20",
        key_cols: &[0, 1],
    },
];

fn plan_has_operator(node: &PlanNode, target: &str) -> bool {
    if node.name == target {
        return true;
    }
    node.children.iter().any(|c| plan_has_operator(c, target))
}

fn run_e2e_case(db: &Database, case: &E2eCase, cfg: &CliConfig) -> Result<CaseResult> {
    let params = Params::new();
    let mut var_mgr = VarManager::new();
    let op = parse_query_with_params(case.query, &mut var_mgr, db.catalog().clone(), &params)
        .map_err(tucodb::DatabaseError::ParseError)?;
    let mut optimizer = Optimizer::new(db.catalog().clone(), var_mgr);
    let plan = optimizer.optimize_with_params(&op, &params)?;
    let plan_tree = plan.explain();

    let kind_tag = if plan_has_operator(&plan_tree, "TopK") {
        "TopK"
    } else if plan_has_operator(&plan_tree, "OrderBy") {
        "Order"
    } else {
        "Elided"
    };

    if cfg.show_explain {
        println!("\n--- EXPLAIN {} ---", case.name);
        println!("{}", db.explain(case.query, false)?);
    }

    let exec_once = || -> Result<(u64, u64)> {
        let mut stream = db.query_stream(case.query, &params)?;
        let mut count = 0u64;
        let mut hasher = DefaultHasher::new();
        while let Some(row) = stream.next_row()? {
            for &col in case.key_cols {
                if let Some(val) = row.get(col) {
                    val.hash(&mut hasher);
                }
            }
            count += 1;
        }
        Ok((count, hasher.finish()))
    };

    let mut expected = (0u64, 0u64);
    for _ in 0..cfg.warmup {
        expected = exec_once()?;
    }

    let mut durations = Vec::with_capacity(cfg.iters);
    let mut total_hits = 0u64;
    let mut total_misses = 0u64;

    for i in 0..cfg.iters {
        let bp_before = db.buffer_pool_stats();
        let t0 = Instant::now();
        let res = exec_once()?;
        let dt = t0.elapsed();
        let bp_after = db.buffer_pool_stats();
        let delta = BufferPoolStats::delta(bp_after, bp_before);

        if cfg.warmup > 0 || i > 0 {
            assert_eq!(
                res, expected,
                "Output mismatch in {} on iter {}",
                case.name, i
            );
        } else {
            expected = res;
        }
        durations.push(dt);
        total_hits += delta.page_hits;
        total_misses += delta.page_misses;
    }

    durations.sort();
    let min_ms = durations[0].as_secs_f64() * 1_000.0;
    let median_ms = durations[durations.len() / 2].as_secs_f64() * 1_000.0;
    let mean_ms = (durations.iter().copied().sum::<Duration>().as_secs_f64() * 1_000.0)
        / (durations.len() as f64);

    Ok(CaseResult {
        name: case.name,
        kind_tag,
        rows: expected.0,
        min_ms,
        median_ms,
        mean_ms,
        page_hits: total_hits / (cfg.iters as u64),
        page_misses: total_misses / (cfg.iters as u64),
        checksum: expected.1,
        targets: case.targets,
    })
}

// ---------------------------------------------------------------------------
// Baseline TSV Persistence & Comparison
// ---------------------------------------------------------------------------

struct BaselineEntry {
    rows: u64,
    median_ms: f64,
    page_hits: u64,
    checksum: u64,
}

fn load_baseline(path: &Path) -> io::Result<HashMap<String, BaselineEntry>> {
    let content = fs::read_to_string(path)?;
    let mut map = HashMap::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 5 {
            let name = cols[0].to_string();
            let rows = cols[1].parse().unwrap_or(0);
            let median_ms = cols[2].parse().unwrap_or(0.0);
            let page_hits = cols[3].parse().unwrap_or(0);
            let checksum = u64::from_str_radix(cols[4], 16).unwrap_or(0);
            map.insert(
                name,
                BaselineEntry {
                    rows,
                    median_ms,
                    page_hits,
                    checksum,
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
    writeln!(f, "name\trows\tmedian_ms\tpage_hits\tchecksum\tkind")?;
    for r in results {
        writeln!(
            f,
            "{}\t{}\t{:.6}\t{}\t{:016x}\t{}",
            r.name, r.rows, r.median_ms, r.page_hits, r.checksum, r.kind_tag
        )?;
    }
    Ok(())
}

fn print_result(r: &CaseResult, baseline: Option<&HashMap<String, BaselineEntry>>) {
    let cmp_str = if let Some(base_map) = baseline {
        if let Some(base) = base_map.get(r.name) {
            let speedup = base.median_ms / r.median_ms.max(1e-9);
            let mut warn = String::new();
            if base.rows != r.rows {
                let _ = write!(warn, " [ROW MISMATCH: base={}]", base.rows);
            }
            if base.checksum != r.checksum {
                let _ = write!(warn, " [CHECKSUM MISMATCH!]");
            }
            if r.page_hits > 0 && base.page_hits > 0 {
                let hit_ratio = base.page_hits as f64 / r.page_hits as f64;
                format!(
                    " | {:6.2}x speed, {:5.2}x fewer hits{}",
                    speedup, hit_ratio, warn
                )
            } else {
                format!(" | {:6.2}x speed{}", speedup, warn)
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    println!(
        "{:<30} [{:<6}] rows={:<7} med={:8.3} ms (min={:8.3}, mean={:8.3}) hits={:<9} miss={:<5}{}",
        r.name,
        r.kind_tag,
        r.rows,
        r.median_ms,
        r.min_ms,
        r.mean_ms,
        r.page_hits,
        r.page_misses,
        cmp_str
    );
    println!("    targets: {}", r.targets);
}

fn matches_filter(cfg: &CliConfig, name: &str) -> bool {
    match &cfg.filter {
        Some(f) => name.contains(f.as_str()),
        None => true,
    }
}

fn main() -> Result<()> {
    let cfg = parse_args();
    let baseline = match &cfg.compare_path {
        Some(p) => Some(load_baseline(p)?),
        None => None,
    };

    let run_micro = !cfg.e2e_only;
    let run_e2e = !cfg.micro_only;

    // Open/generate cached DB (also provides a GraphCatalog for ExecutionContext in microbenchmarks)
    let db = ensure_database(&cfg)?;

    let mut results = Vec::new();

    if run_micro {
        let selected: Vec<&MicroCase> = MICRO_CASES
            .iter()
            .filter(|c| matches_filter(&cfg, c.name))
            .collect();
        if !selected.is_empty() {
            println!(
                "\n=== Layer A: Isolated OrderBy / TopK Microbenchmarks (N={}, warmup={}, iters={}) ===\n",
                cfg.micro_rows, cfg.warmup, cfg.iters
            );
            for case in selected {
                let r = run_micro_case(db.catalog().clone(), case, &cfg)?;
                print_result(&r, baseline.as_ref());
                results.push(r);
            }
        }
    }

    if run_e2e {
        let selected: Vec<&E2eCase> = E2E_CASES
            .iter()
            .filter(|c| matches_filter(&cfg, c.name))
            .collect();
        if !selected.is_empty() {
            println!(
                "\n=== Layer B: End-to-End MQL ORDER BY / LIMIT Queries (warmup={}, iters={}, pool={} MB) ===\n",
                cfg.warmup, cfg.iters, cfg.pool_mb
            );
            for case in selected {
                let r = run_e2e_case(&db, case, &cfg)?;
                print_result(&r, baseline.as_ref());
                results.push(r);
            }
        }
    }

    let micro_sum: f64 = results
        .iter()
        .filter(|r| r.name.starts_with("micro_"))
        .map(|r| r.median_ms)
        .sum();
    let e2e_sum: f64 = results
        .iter()
        .filter(|r| r.name.starts_with("e2e_"))
        .map(|r| r.median_ms)
        .sum();
    let total_sum = micro_sum + e2e_sum;

    println!(
        "\nTOTAL: median_sum = {:.3} ms (micro = {:.3} ms, e2e = {:.3} ms)",
        total_sum, micro_sum, e2e_sum
    );

    if let Some(ref base_map) = baseline {
        let base_total: f64 = results
            .iter()
            .filter_map(|r| base_map.get(r.name).map(|b| b.median_ms))
            .sum();
        if base_total > 0.0 {
            println!(
                "OVERALL SPEEDUP vs baseline: {:.2}x ({:.3} ms -> {:.3} ms)",
                base_total / total_sum.max(1e-9),
                base_total,
                total_sum
            );
        }
    }

    if let Some(ref save_path) = cfg.save_path {
        save_baseline(save_path, &results)?;
        println!("Saved baseline to {}", save_path.display());
    }

    Ok(())
}
