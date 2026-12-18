//! Benchmark suite for Regular Path Queries (RPQs), focusing on `ANY SHORTEST WALKS`
//! (both `Enum` and bidirectional `Check`) plus `ALL SHORTEST` and `ACYCLIC`, on a persistent
//! 200k-node / ~1.3M-edge synthetic property graph.
//!
//! Includes:
//! - Part A: End-to-end MQL queries (`Database::query`) with >100ms workloads.
//! - Part B: Apples-to-apples A/B head-to-head comparison against the pre-Bundle-1+2 baseline
//!   (SipHash, unsorted `neighbors()` probes, vertex-count-only bidirectional selection, 40-byte
//!   unpacked `ChainNode`, per-call allocations, and unconditional `node_exists`) on the exact
//!   same `GraphCatalog` B+Trees and buffer pool.
//!
//! Run with:
//!   cargo bench --bench path_bench
//!
//! Options (pass after `--` when using `cargo bench`):
//!   --regen            Force regeneration of the synthetic 200k-node database
//!   --db <path>        Database directory (default: target/bench_data/path_bench_200k)
//!   --filter <substr>  Run only benchmark cases whose name contains <substr>
//!   --skip <substr>    Skip benchmark cases whose name contains <substr>
//!   --iters <N>        Measured iterations per benchmark (default: 3)
//!   --warmup <N>       Warmup iterations per benchmark (default: 1)
//!   --pool-mb <MB>     Buffer pool size in MB (default: 256)
//!   --hub-degree <N>   Outgoing `:Knows` edges of hub `H0` when generating (default: 25000);
//!                      use a separate `--db` directory, an existing database is never rebuilt
//!                      unless `--regen` is passed
//!   --explain          Print EXPLAIN plans for end-to-end MQL queries
//!   --save <path>      Save E2E medians to a TSV file
//!   --compare <path>   Compare E2E medians against a saved TSV file

use std::collections::{HashMap, HashSet, VecDeque};
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tucodb::query::executor::binding_id_iter::paths::{
    AnyWalksBfsCheck, MsBfsKernel, RESTRICT_TRAILS, RestrictedBfsEnum, SingleLabelAnyWalksEnum,
};
use tucodb::query::executor::{BindingIdIter, PathIndexProvider, RpqDfa};
use tucodb::query::logical::path::{PathExpr, PathSelector};
use tucodb::query::logical::pattern::VarOr;
use tucodb::query::var::{Var, VarType};
use tucodb::{
    BulkImporter, Database, DatabaseConfig, ExecutionContext, GraphCatalog, ImportConfig, LabelId,
    NodeId, Result, Value,
};

const MAIN_NODES: usize = 150_000;
const DISCONN_NODES: usize = 50_000;
const DEFAULT_HUB_DEGREE: usize = 25_000;
const AVG_DEGREE: usize = 5;
const BENCH_SCHEMA_VERSION: &str = "2";
const WIDE_ALT_NODES: usize = 20_000;
const WIDE_ALT_LABELS: usize = 8;
const SMALL_COMP_NODES: usize = 256;

struct CliConfig {
    db_dir: PathBuf,
    regen: bool,
    filter: Option<String>,
    skip: Option<String>,
    iters: usize,
    warmup: usize,
    pool_mb: usize,
    hub_degree: usize,
    show_explain: bool,
    save_path: Option<PathBuf>,
    compare_path: Option<PathBuf>,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            db_dir: PathBuf::from("target/bench_data/path_bench_200k"),
            regen: false,
            filter: None,
            skip: None,
            iters: 3,
            warmup: 1,
            pool_mb: 256,
            hub_degree: DEFAULT_HUB_DEGREE,
            show_explain: false,
            save_path: None,
            compare_path: None,
        }
    }
}

fn parse_cli() -> CliConfig {
    let mut cfg = CliConfig::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--regen" => cfg.regen = true,
            "--explain" => cfg.show_explain = true,
            "--bench" => {}
            "--db" => cfg.db_dir = PathBuf::from(args.next().expect("--db requires a path")),
            "--filter" => cfg.filter = Some(args.next().expect("--filter requires a substring")),
            "--skip" => cfg.skip = Some(args.next().expect("--skip requires a substring")),
            "--iters" => {
                cfg.iters = args
                    .next()
                    .expect("--iters requires a number")
                    .parse()
                    .expect("invalid --iters")
            }
            "--warmup" => {
                cfg.warmup = args
                    .next()
                    .expect("--warmup requires a number")
                    .parse()
                    .expect("invalid --warmup")
            }
            "--hub-degree" => {
                cfg.hub_degree = args
                    .next()
                    .expect("--hub-degree requires a number")
                    .parse()
                    .expect("invalid --hub-degree")
            }
            "--pool-mb" => {
                cfg.pool_mb = args
                    .next()
                    .expect("--pool-mb requires a number")
                    .parse()
                    .expect("invalid --pool-mb")
            }
            "--save" => {
                cfg.save_path = Some(PathBuf::from(args.next().expect("--save needs path")))
            }
            "--compare" => {
                cfg.compare_path = Some(PathBuf::from(args.next().expect("--compare needs path")))
            }
            other if !other.starts_with("--") => {
                cfg.filter = Some(other.to_string());
            }
            other => panic!("Unknown flag: {other}"),
        }
    }
    cfg
}

/// Deterministic xorshift64* PRNG for reproducible synthetic graphs.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn usize_below(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

fn ensure_benchmark_db(db_dir: &Path, regen: bool, hub_degree: usize) -> Result<()> {
    let db_file = db_dir.join("graph.db");
    let version_file = db_dir.join("bench_version.txt");
    let version_ok = fs::read_to_string(&version_file)
        .map(|s| s.trim() == BENCH_SCHEMA_VERSION)
        .unwrap_or(false);
    if !regen && db_file.exists() && version_ok {
        println!(
            "Using existing benchmark database at {} (schema v{})",
            db_dir.display(),
            BENCH_SCHEMA_VERSION
        );
        return Ok(());
    }

    if db_dir.exists() {
        fs::remove_dir_all(db_dir)?;
    }
    fs::create_dir_all(db_dir)?;

    let qm_path = db_dir.join("path_bench_200k.qm");
    println!(
        "Generating synthetic 200k-node / ~1.3M-edge graph at {}...",
        qm_path.display()
    );
    let gen_start = Instant::now();
    {
        let file = File::create(&qm_path)?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        let mut rng = Rng(0xC0FF_EE12_3456_789A);

        // 1. Main component nodes N0..N149999
        for i in 0..MAIN_NODES {
            let extra = if i < 40 {
                " :ProbeSrc"
            } else if (10_000..10_040).contains(&i) {
                " :ProbeDst"
            } else {
                ""
            };
            writeln!(w, "N{i} :Person{extra}")?;
        }

        // 2. Disconnected 50k-node component U0..U49999 (for large unreachable Check benchmarks)
        for i in 0..DISCONN_NODES {
            writeln!(w, "U{i} :Isolated")?;
        }

        // 3. Super-hub H0 + narrow 7-hop chain to T_far (for work-balanced bidirectional Check)
        writeln!(w, "H0 :Hub")?;
        for hop in 1..=6 {
            writeln!(w, "B{hop} :Bridge")?;
        }
        writeln!(w, "T_far :Target")?;

        // 4. Super-hub outgoing fanout (25,000 edges into main component + 200 duplicate parallel edges)
        for i in 0..hub_degree {
            let target = (i * 5) % MAIN_NODES;
            writeln!(w, "H0->N{target} :Knows")?;
        }
        for i in 0..200 {
            writeln!(w, "H0->N{} :Knows", (i * 5) % MAIN_NODES)?;
        }

        // 5. Narrow 7-hop bridge from N75000 -> B1 -> B2 -> B3 -> B4 -> B5 -> B6 -> T_far
        //    Note H0 -> N75000 (1 hop from H0, because 15000 * 5 = 75000) -> total distance H0->T_far is 8 hops!
        //    Meanwhile H0's 2-hop neighborhood covers almost the entire 150k main component,
        //    whereas T_far's backward neighborhood has degree 1 for 6 hops!
        writeln!(w, "N75000->B1 :Knows")?;
        writeln!(w, "B1->B2 :Knows")?;
        writeln!(w, "B2->B3 :Knows")?;
        writeln!(w, "B3->B4 :Knows")?;
        writeln!(w, "B4->B5 :Knows")?;
        writeln!(w, "B5->B6 :Knows")?;
        writeln!(w, "B6->T_far :Knows")?;

        // 6. Main component random directed `:Knows` graph (avg degree 5 -> 750k edges)
        //    Plus backbone ring N0 -> N1 -> ... -> N149999 -> N0 so the entire 150k component is connected.
        for i in 0..MAIN_NODES {
            let next = (i + 1) % MAIN_NODES;
            writeln!(w, "N{i}->N{next} :Knows")?;
            for _ in 0..(AVG_DEGREE - 1) {
                let dst = rng.usize_below(MAIN_NODES);
                writeln!(w, "N{i}->N{dst} :Knows")?;
            }
        }

        // 7. Disconnected 50k component `:Knows` edges (200k edges, strongly connected internally)
        for i in 0..DISCONN_NODES {
            let next = (i + 1) % DISCONN_NODES;
            writeln!(w, "U{i}->U{next} :Knows")?;
            for _ in 0..3 {
                let dst = rng.usize_below(DISCONN_NODES);
                writeln!(w, "U{i}->U{dst} :Knows")?;
            }
        }

        // 8. Multi-label alternating edges `:A` and `:B` across N0..N99999 (~250k edges)
        //    and disconnected `:A`/`:B` across U0..U39999 (~80k edges)
        for i in 0..100_000 {
            let next = (i + 1) % 100_000;
            if i % 2 == 0 {
                writeln!(w, "N{i}->N{next} :A")?;
                let d1 = (rng.usize_below(50_000) * 2) + 1;
                writeln!(w, "N{i}->N{d1} :A")?;
            } else {
                writeln!(w, "N{i}->N{next} :B")?;
                let d1 = rng.usize_below(50_000) * 2;
                writeln!(w, "N{i}->N{d1} :B")?;
            }
        }
        for i in 0..40_000 {
            let next = (i + 1) % 40_000;
            if i % 2 == 0 {
                writeln!(w, "U{i}->U{next} :A")?;
                let d1 = (rng.usize_below(20_000) * 2) + 1;
                writeln!(w, "U{i}->U{d1} :A")?;
            } else {
                writeln!(w, "U{i}->U{next} :B")?;
                let d1 = rng.usize_below(20_000) * 2;
                writeln!(w, "U{i}->U{d1} :B")?;
            }
        }

        // 9. Wide-alternation subgraph (:L0..:L7 across N0..N19999, isolated from :Knows/:A/:B)
        for i in 0..WIDE_ALT_NODES {
            let next = (i + 1) % WIDE_ALT_NODES;
            let l_backbone = i % WIDE_ALT_LABELS;
            writeln!(w, "N{i}->N{next} :L{l_backbone}")?;
            let l_rand = rng.usize_below(WIDE_ALT_LABELS);
            let dst = rng.usize_below(WIDE_ALT_NODES);
            writeln!(w, "N{i}->N{dst} :L{l_rand}")?;
        }

        // 10. Hub-to-hub 1-hop subgraph (:HubEdge, isolated from :Knows/:A/:B):
        //     H_out has `hub_degree` outgoing :HubEdge edges, H_in has `hub_degree` incoming
        //     :HubEdge edges, plus 1 direct edge H_out -> H_in.
        writeln!(w, "H_out :HubOut")?;
        writeln!(w, "H_in :HubIn")?;
        for i in 0..hub_degree {
            let target = (i * 5) % MAIN_NODES;
            writeln!(w, "H_out->N{target} :HubEdge")?;
            writeln!(w, "N{target}->H_in :HubEdge")?;
        }
        writeln!(w, "H_out->H_in :HubEdge")?;

        // 11. Small strongly-connected 256-node component M0..M255 (:Small) for unfixed MS-BFS
        for i in 0..SMALL_COMP_NODES {
            writeln!(w, "M{i} :SmallNode")?;
        }
        for i in 0..SMALL_COMP_NODES {
            let next = (i + 1) % SMALL_COMP_NODES;
            writeln!(w, "M{i}->M{next} :Small")?;
            for _ in 0..3 {
                let dst = rng.usize_below(SMALL_COMP_NODES);
                writeln!(w, "M{i}->M{dst} :Small")?;
            }
        }

        w.flush()?;
    }
    println!(
        "Generated .qm in {:.2}s. Running BulkImporter...",
        gen_start.elapsed().as_secs_f64()
    );

    let import_start = Instant::now();
    let mut importer = BulkImporter::new(ImportConfig::default())?;
    let summary = importer.import_from_file(&qm_path, db_dir)?;
    let _ = fs::remove_file(&qm_path);
    fs::write(&version_file, BENCH_SCHEMA_VERSION)?;
    println!(
        "Imported {} nodes, {} edges in {:.2}s ({} pages).",
        summary.node_count,
        summary.edge_count,
        import_start.elapsed().as_secs_f64(),
        summary.total_pages
    );
    Ok(())
}

// =============================================================================
// Pre-Bundle-1+2 Baseline Implementations (SipHash, Unsorted FIFO, 40B ChainNode)
// =============================================================================

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct BaselineChainNode {
    node_id: u64,
    edge_id: u64,
    label_id: LabelId,
    inverse: bool,
    dfa_state: u32,
    parent: u32,
}

/// Exact pre-Bundle-1+2 `AnyWalksBfsEnum` algorithm:
/// SipHash `HashSet<(u64, u32)>`, `RpqDfa` transition loop, `next_edge()`, `node_exists`,
/// and 40-byte unpacked `BaselineChainNode` when `materialize_path == true`.
fn baseline_any_walks_enum(
    provider: &PathIndexProvider,
    dfa: &RpqDfa,
    start_id: u64,
    graph_id: u32,
    materialize_path: bool,
) -> Result<usize> {
    if !provider.node_exists(start_id)? {
        return Ok(0);
    }
    let mut visited: HashSet<(u64, u32)> = HashSet::new();
    let mut reached_final: HashSet<u64> = HashSet::new();
    let multiple_final = dfa.total_final_states > 1;
    let mut count = 0usize;

    visited.insert((start_id, dfa.start_state));
    if dfa.is_final_state[dfa.start_state as usize] {
        if multiple_final {
            reached_final.insert(start_id);
        }
        count += 1;
    }

    if materialize_path {
        let mut nodes: Vec<BaselineChainNode> = Vec::new();
        let mut open: VecDeque<u32> = VecDeque::new();
        nodes.push(BaselineChainNode {
            node_id: start_id,
            edge_id: 0,
            label_id: LabelId::new(0, graph_id),
            inverse: false,
            dfa_state: dfa.start_state,
            parent: u32::MAX,
        });
        open.push_back(0);

        while let Some(cur_idx) = open.pop_front() {
            let cur = nodes[cur_idx as usize];
            for t in &dfa.from_to_connections[cur.dfa_state as usize] {
                let mut iter = provider.neighbors(cur.node_id, t.label_id, t.inverse)?;
                while let Some((v, edge_id)) = iter.next_edge()? {
                    if visited.insert((v, t.to)) {
                        let next_idx = nodes.len() as u32;
                        nodes.push(BaselineChainNode {
                            node_id: v,
                            edge_id,
                            label_id: t.label_id,
                            inverse: t.inverse,
                            dfa_state: t.to,
                            parent: cur_idx,
                        });
                        open.push_back(next_idx);
                        if dfa.is_final_state[t.to as usize]
                            && (!multiple_final || reached_final.insert(v))
                        {
                            count += 1;
                        }
                    }
                }
            }
        }
    } else {
        let mut open: VecDeque<(u64, u32)> = VecDeque::new();
        open.push_back((start_id, dfa.start_state));

        while let Some((u, s)) = open.pop_front() {
            for t in &dfa.from_to_connections[s as usize] {
                let mut iter = provider.neighbors(u, t.label_id, t.inverse)?;
                while let Some((v, _)) = iter.next_edge()? {
                    if visited.insert((v, t.to)) {
                        open.push_back((v, t.to));
                        if dfa.is_final_state[t.to as usize]
                            && (!multiple_final || reached_final.insert(v))
                        {
                            count += 1;
                        }
                    }
                }
            }
        }
    }

    Ok(count)
}

/// Exact pre-Bundle-1+2 `AnyWalksBfsCheck` algorithm:
/// SipHash `HashMap<(u64, u32), u32>` allocated fresh per call, vertex-count-only
/// `fwd_frontier.len() <= bwd_frontier.len()`, unsorted `neighbors()`, `next_edge()`,
/// unconditional `node_exists(start)` & `node_exists(end)`, and 40-byte `BaselineChainNode`.
#[allow(clippy::map_entry)]
fn baseline_any_walks_check(
    provider: &PathIndexProvider,
    dfa: &RpqDfa,
    start_id: u64,
    end_id: u64,
    graph_id: u32,
) -> Result<bool> {
    if !provider.node_exists(start_id)? || !provider.node_exists(end_id)? {
        return Ok(false);
    }
    if start_id == end_id && dfa.is_final_state[dfa.start_state as usize] {
        return Ok(true);
    }

    let zero_label = LabelId::new(0, graph_id);
    let mut fwd: Vec<BaselineChainNode> = Vec::new();
    let mut bwd: Vec<BaselineChainNode> = Vec::new();
    let mut fwd_visited: HashMap<(u64, u32), u32> = HashMap::new();
    let mut bwd_visited: HashMap<(u64, u32), u32> = HashMap::new();
    let mut fwd_frontier: Vec<u32> = Vec::new();
    let mut bwd_frontier: Vec<u32> = Vec::new();

    fwd.push(BaselineChainNode {
        node_id: start_id,
        edge_id: 0,
        label_id: zero_label,
        inverse: false,
        dfa_state: dfa.start_state,
        parent: u32::MAX,
    });
    fwd_visited.insert((start_id, dfa.start_state), 0);
    fwd_frontier.push(0);

    for (s, &is_acc) in dfa.is_final_state.iter().enumerate() {
        if is_acc {
            let s = s as u32;
            let idx = bwd.len() as u32;
            bwd.push(BaselineChainNode {
                node_id: end_id,
                edge_id: 0,
                label_id: zero_label,
                inverse: false,
                dfa_state: s,
                parent: u32::MAX,
            });
            bwd_visited.insert((end_id, s), idx);
            bwd_frontier.push(idx);
        }
    }

    while !fwd_frontier.is_empty() && !bwd_frontier.is_empty() {
        if fwd_frontier.len() <= bwd_frontier.len() {
            let mut next_fwd = Vec::new();
            for u_idx in fwd_frontier {
                let e = fwd[u_idx as usize];
                for t in &dfa.from_to_connections[e.dfa_state as usize] {
                    let mut iter = provider.neighbors(e.node_id, t.label_id, t.inverse)?;
                    while let Some((v, edge_id)) = iter.next_edge()? {
                        let next_st = (v, t.to);
                        if bwd_visited.contains_key(&next_st) {
                            return Ok(true);
                        }
                        if !fwd_visited.contains_key(&next_st) {
                            let new_idx = fwd.len() as u32;
                            fwd.push(BaselineChainNode {
                                node_id: v,
                                edge_id,
                                label_id: t.label_id,
                                inverse: t.inverse,
                                dfa_state: t.to,
                                parent: u_idx,
                            });
                            fwd_visited.insert(next_st, new_idx);
                            next_fwd.push(new_idx);
                        }
                    }
                }
            }
            fwd_frontier = next_fwd;
        } else {
            let mut next_bwd = Vec::new();
            for u_idx in bwd_frontier {
                let e = bwd[u_idx as usize];
                for t in &dfa.reverse_connections[e.dfa_state as usize] {
                    let mut iter = provider.neighbors(e.node_id, t.label_id, t.inverse)?;
                    while let Some((v, edge_id)) = iter.next_edge()? {
                        let next_st = (v, t.to);
                        if fwd_visited.contains_key(&next_st) {
                            return Ok(true);
                        }
                        if !bwd_visited.contains_key(&next_st) {
                            let new_idx = bwd.len() as u32;
                            bwd.push(BaselineChainNode {
                                node_id: v,
                                edge_id,
                                label_id: t.label_id,
                                inverse: t.inverse,
                                dfa_state: t.to,
                                parent: u_idx,
                            });
                            bwd_visited.insert(next_st, new_idx);
                            next_bwd.push(new_idx);
                        }
                    }
                }
            }
            bwd_frontier = next_bwd;
        }
    }

    Ok(false)
}

fn measure_median<T, F: FnMut() -> Result<T>>(
    warmup: usize,
    iters: usize,
    mut f: F,
) -> Result<(Duration, Duration, Duration, T)> {
    let mut last = None;
    for _ in 0..warmup {
        last = Some(f()?);
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        last = Some(f()?);
        samples.push(t0.elapsed());
    }
    samples.sort();
    let min = samples[0];
    let med = samples[samples.len() / 2];
    let max = samples[samples.len() - 1];
    Ok((med, min, max, last.unwrap()))
}

fn resolve_node(catalog: &GraphCatalog, name: &str) -> NodeId {
    catalog
        .get_node(name)
        .unwrap()
        .unwrap_or_else(|| panic!("Node {name} not found"))
}

fn run_optimized_enum<const MATERIALIZE: bool>(
    catalog: &Arc<GraphCatalog>,
    dfa: &RpqDfa,
    start_id: NodeId,
) -> Result<usize> {
    let slc = dfa.single_label_closure().unwrap();
    let end_var = Var::new(0, "?t", VarType::Node, 0);
    let path_var = if MATERIALIZE {
        Some(Var::new(1, "?p", VarType::Path, 6))
    } else {
        None
    };
    let mut iter = SingleLabelAnyWalksEnum::<MATERIALIZE>::new(
        PathIndexProvider::new(catalog.clone()),
        slc,
        VarOr::Term(start_id),
        end_var,
        path_var,
        false,
        "bench".into(),
        None,
    );
    let mut ctx = ExecutionContext::new(catalog.clone(), 16, 2);
    iter.begin(&mut ctx)?;
    let mut count = 0usize;
    while iter.next(&mut ctx)? {
        count += 1;
    }
    Ok(count)
}

fn run_optimized_check_batch(
    catalog: &Arc<GraphCatalog>,
    dfa: &RpqDfa,
    pairs: &[(NodeId, NodeId)],
) -> Result<usize> {
    let start_var = Var::new(0, "?s", VarType::Node, 0);
    let end_var = Var::new(1, "?t", VarType::Node, 6);
    let path_var = Var::new(2, "?p", VarType::Path, 12);
    let mut iter = AnyWalksBfsCheck::new(
        PathIndexProvider::new(catalog.clone()),
        dfa.clone(),
        VarOr::Var(start_var.clone()),
        VarOr::Var(end_var.clone()),
        Some(path_var),
        false,
        "bench".into(),
        None,
    );
    let mut ctx = ExecutionContext::new(catalog.clone(), 20, 3);
    let mut hits = 0usize;
    for &(s, t) in pairs {
        ctx.binding_id
            .write_bytes::<6>(start_var.binding_id_pos, &s.to_6_bytes());
        ctx.binding_id
            .write_bytes::<6>(end_var.binding_id_pos, &t.to_6_bytes());
        iter.begin(&mut ctx)?;
        if iter.next(&mut ctx)? {
            hits += 1;
        }
    }
    Ok(hits)
}

fn main() -> Result<()> {
    let cfg = parse_cli();
    ensure_benchmark_db(&cfg.db_dir, cfg.regen, cfg.hub_degree)?;

    let db = Database::open_with_config(
        &cfg.db_dir,
        DatabaseConfig::default()
            .with_read_only(true)
            .with_buffer_pool_mb(cfg.pool_mb),
    )?;
    let catalog = db.catalog().clone();
    // Pre-Bundle-1+2 baseline provider MUST bypass CSR so Part B stays an honest B+Tree A/B.
    let provider = PathIndexProvider::without_csr(catalog.clone());

    let matches_filter = |name: &str| -> bool {
        let lname = name.to_lowercase();
        cfg.filter
            .as_ref()
            .is_none_or(|f| lname.contains(&f.to_lowercase()))
            && cfg
                .skip
                .as_ref()
                .is_none_or(|s| !lname.contains(&s.to_lowercase()))
    };

    // =========================================================================
    // Part A: End-to-End MQL RPQ Queries (>100ms workloads)
    // =========================================================================
    let e2e_queries: Vec<(&str, &str)> = vec![
        (
            "e2e_any_shortest_enum_endpoint_150k",
            "MATCH (N0)=[ANY SHORTEST :Knows+]=>(?t) RETURN COUNT(?t)",
        ),
        (
            "e2e_any_shortest_enum_path_150k",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_shortest_enum_multistate_100k",
            "MATCH (N0)=[ANY SHORTEST ?p (:A / :B)+]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_shortest_check_hub_to_far",
            "MATCH (H0)=[ANY SHORTEST ?p :Knows+]=>(T_far) RETURN STR(?p)",
        ),
        (
            "e2e_any_shortest_check_unreachable_50k",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_shortest_check_join_1600_probes",
            "MATCH (?a :ProbeSrc), (?b :ProbeDst), (?a)=[ANY SHORTEST ?p :Knows+]=>(?b) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_shortest_check_hub_to_far",
            "MATCH (H0)=[ALL SHORTEST ?p :Knows+]=>(T_far) RETURN COUNT(?p)",
        ),
        (
            "e2e_acyclic_check_self_abort",
            "MATCH (N0)=[ANY ACYCLIC ?p :Knows+]=>(N0) RETURN COUNT(?p)",
        ),
        // --- Coverage for selectors / restrictors not exercised above ---
        (
            "e2e_all_shortest_enum_endpoint_150k",
            "MATCH (N0)=[ALL SHORTEST WALKS :Knows+]=>(?t) RETURN COUNT(?t)",
        ),
        (
            "e2e_all_shortest_enum_path_150k",
            "MATCH (N0)=[ALL SHORTEST WALKS ?p :Knows+]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_shortest_3_walks_enum_150k",
            "MATCH (N0)=[SHORTEST 3 WALKS ?p :Knows+]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_shortest_2_groups_enum_multistate",
            "MATCH (N0)=[SHORTEST 2 GROUPS WALKS ?p (:A / :B)+]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_trails_enum_bounded_6",
            "MATCH (N0)=[ALL TRAILS ?p :Knows{1,6}]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_acyclic_enum_bounded_6",
            "MATCH (N0)=[ALL ACYCLIC ?p :Knows{1,6}]=>(?t) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_trails_check_far",
            "MATCH (N0)=[ANY TRAILS ?p :Knows+]=>(N10000) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_simple_check_bounded_6",
            "MATCH (N0)=[ALL SIMPLE ?p :Knows{1,6}]=>(N10000) RETURN COUNT(?p)",
        ),
        (
            "e2e_shortest_3_check_join_1600_probes",
            "MATCH (?a :ProbeSrc), (?b :ProbeDst), (?a)=[SHORTEST 3 WALKS ?p :Knows+]=>(?b) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_shortest_unfixed_multistate",
            "MATCH (?a)=[ANY SHORTEST WALKS :A / :B]=>(?b) RETURN COUNT(?b)",
        ),
        (
            "e2e_any_shortest_join_enum_40_starts",
            "MATCH (?a :ProbeSrc), (?a)=[ANY SHORTEST WALKS :Knows{1,4}]=>(?b) RETURN COUNT(?b)",
        ),
        // --- Proving benchmarks & guards for pending optimizations #6, #7, #8, #9, #10 ---
        // #8: Path materialization elision controls & correctness guards
        (
            "e2e_any_shortest_enum_path_notnull_150k",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(?t) WHERE ?p IS NOT NULL RETURN COUNT(?t)",
        ),
        (
            "e2e_any_shortest_enum_path_len_150k",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(?t) RETURN SUM(LEN(?p))",
        ),
        (
            "e2e_any_shortest_enum_path_str_b5",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows{1,5}]=>(?t) RETURN COUNT(STR(?p))",
        ),
        (
            "e2e_any_shortest_enum_path_distinct_b5",
            "MATCH (N0)=[ANY SHORTEST ?p :Knows{1,5}]=>(?t) RETURN COUNT(DISTINCT ?p)",
        ),
        (
            "e2e_optional_path_count_unreachable",
            "MATCH (?a :ProbeSrc) OPTIONAL { (?a)=[ANY SHORTEST ?p :Knows+]=>(U0) } RETURN COUNT(?p)",
        ),
        // #7: Backward co-reachability pruning for TRAILS / SIMPLE / ACYCLIC Check + overhead guard
        (
            "e2e_any_simple_check_unreachable_b7",
            "MATCH (N0)=[ANY SIMPLE ?p :Knows{1,7}]=>(U0) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_trails_check_unreachable_b7",
            "MATCH (N0)=[ALL TRAILS ?p :Knows{1,7}]=>(U0) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_simple_check_dead_target_b7",
            "MATCH (N0)=[ANY SIMPLE ?p :Knows{1,7}]=>(M0) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_acyclic_check_hub_to_b2",
            "MATCH (H0)=[ANY ACYCLIC ?p :Knows+]=>(B2) RETURN COUNT(?p)",
        ),
        (
            "e2e_all_shortest_acyclic_hub_to_b2",
            "MATCH (H0)=[ALL SHORTEST ACYCLIC ?p :Knows+]=>(B2) RETURN COUNT(?p)",
        ),
        (
            "e2e_any_trails_check_short_2hop_guard",
            "MATCH (N0)=[ANY TRAILS ?p :Knows+]=>(N2) RETURN COUNT(?p)",
        ),
        // #6: Multi-source BFS (MS-BFS) transitive closure workloads
        (
            "e2e_any_shortest_join_enum_40_closure",
            "MATCH (?a :ProbeSrc), (?a)=[ANY SHORTEST WALKS :Knows+]=>(?b) RETURN COUNT(?b)",
        ),
        (
            "e2e_any_shortest_unfixed_closure_256",
            "MATCH (?a)=[ANY SHORTEST WALKS :Small+]=>(?b) RETURN COUNT(?b)",
        ),
        // #9: Deeper restricted enum for PathNeighborIter pinned-leaf batching
        (
            "e2e_all_trails_enum_bounded_7",
            "MATCH (N0)=[ALL TRAILS ?p :Knows{1,7}]=>(?t) RETURN COUNT(?p)",
        ),
        // #10: Wide alternation & hub-to-hub 1-hop short-circuit
        (
            "e2e_wide_alt_8labels_enum_20k",
            "MATCH (N0)=[ANY SHORTEST (:L0 | :L1 | :L2 | :L3 | :L4 | :L5 | :L6 | :L7)+]=>(?t) RETURN COUNT(?t)",
        ),
        (
            "e2e_hub_to_hub_1hop_check",
            "MATCH (H_out)=[ANY SHORTEST ?p :HubEdge+]=>(H_in) RETURN COUNT(?p)",
        ),
    ];

    println!(
        "\n=== Part A: End-to-End MQL RPQ Queries (200k nodes, ~1.3M edges, pool={} MB) ===",
        cfg.pool_mb
    );
    println!(
        "{:<42} {:>10} {:>10} {:>10} {:>12}",
        "Benchmark", "Median", "Min", "Max", "Result"
    );
    println!("{}", "-".repeat(88));

    let mut saved_rows: Vec<(String, f64)> = Vec::new();
    let compare_map: HashMap<String, f64> = if let Some(ref p) = cfg.compare_path {
        fs::read_to_string(p)?
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                Some((parts.next()?.to_string(), parts.next()?.parse().ok()?))
            })
            .collect()
    } else {
        HashMap::new()
    };

    for (name, mql) in &e2e_queries {
        if !matches_filter(name) {
            continue;
        }
        if cfg.show_explain {
            println!("\n--- EXPLAIN {name} ---\n{}", db.explain(mql, false)?);
        }
        let (med, min, max, summary_val) = measure_median(cfg.warmup, cfg.iters, || {
            let res = db.query(mql)?;
            let display = res
                .rows()
                .first()
                .and_then(|r| r.get(0))
                .map(|v| match v {
                    Value::Int(i) => i.to_string(),
                    Value::String(s) => format!("len={}", s.len()),
                    other => format!("{other}"),
                })
                .unwrap_or_else(|| "0 rows".to_string());
            Ok(display)
        })?;
        let med_ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get(*name)
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / med_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<42} {:>8.2}ms {:>8.2}ms {:>8.2}ms {:>12}{cmp}",
            name,
            med_ms,
            min.as_secs_f64() * 1000.0,
            max.as_secs_f64() * 1000.0,
            summary_val
        );
        saved_rows.push((name.to_string(), med_ms));
    }

    // =========================================================================
    // Part B: Direct A/B Comparison — Pre-Bundle-1+2 Baseline vs Optimized
    // =========================================================================
    let dfa_knows = RpqDfa::compile(
        &PathExpr::Repeat {
            inner: Box::new(PathExpr::Label {
                label: "Knows".into(),
                inverse: false,
            }),
            min: 1,
            max: None,
        },
        &catalog,
    )
    .unwrap();
    let dfa_ab = RpqDfa::compile(
        &PathExpr::Repeat {
            inner: Box::new(PathExpr::Seq(vec![
                PathExpr::Label {
                    label: "A".into(),
                    inverse: false,
                },
                PathExpr::Label {
                    label: "B".into(),
                    inverse: false,
                },
            ])),
            min: 1,
            max: None,
        },
        &catalog,
    )
    .unwrap();

    let n0 = resolve_node(&catalog, "N0");
    let h0 = resolve_node(&catalog, "H0");
    let t_far = resolve_node(&catalog, "T_far");
    let u0 = resolve_node(&catalog, "U0");

    let mut probe_pairs = Vec::with_capacity(1600);
    for a in 0..40 {
        let sa = resolve_node(&catalog, &format!("N{a}"));
        for b in 10_000..10_040 {
            let tb = resolve_node(&catalog, &format!("N{b}"));
            probe_pairs.push((sa, tb));
        }
    }

    println!(
        "\n=== Part B: A/B Head-to-Head (Pre-Bundle-1+2 Baseline vs Bundle 1+2 Optimized) ==="
    );
    println!(
        "{:<40} {:>12} {:>12} {:>10} {:>10}",
        "Workload", "Baseline", "Optimized", "Speedup", "Check"
    );
    println!("{}", "-".repeat(88));

    // AB-1: Single-label Enum Endpoint-only (150k nodes, 750k edges)
    if matches_filter("ab_enum_endpoint_150k") {
        let (b_med, _, _, b_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            baseline_any_walks_enum(&provider, &dfa_knows, n0.id, catalog.graph_id, false)
        })?;
        let (o_med, _, _, o_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_enum::<false>(&catalog, &dfa_knows, n0)
        })?;
        assert_eq!(b_cnt, o_cnt, "Count mismatch on ab_enum_endpoint_150k");
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_enum_endpoint_150k")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_enum_endpoint_150k",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("n={o_cnt}")
        );
        saved_rows.push(("ab_enum_endpoint_150k".to_string(), o_ms));
    }

    // AB-2: Single-label Enum With Path (150k nodes, 750k edges)
    if matches_filter("ab_enum_with_path_150k") {
        let (b_med, _, _, b_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            baseline_any_walks_enum(&provider, &dfa_knows, n0.id, catalog.graph_id, true)
        })?;
        let (o_med, _, _, o_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_enum::<true>(&catalog, &dfa_knows, n0)
        })?;
        assert_eq!(b_cnt, o_cnt, "Count mismatch on ab_enum_with_path_150k");
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_enum_with_path_150k")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_enum_with_path_150k",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("n={o_cnt}")
        );
        saved_rows.push(("ab_enum_with_path_150k".to_string(), o_ms));
    }

    // AB-3: Skewed Hub H0 (25k edges) -> Narrow 7-hop Target T_far
    if matches_filter("ab_check_hub_skew_far") {
        let single_pair = [(h0, t_far)];
        let (b_med, _, _, b_hit) = measure_median(cfg.warmup, cfg.iters, || {
            baseline_any_walks_check(&provider, &dfa_knows, h0.id, t_far.id, catalog.graph_id)
        })?;
        let (o_med, _, _, o_hits) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_check_batch(&catalog, &dfa_knows, &single_pair)
        })?;
        assert_eq!(b_hit as usize, o_hits, "Mismatch on ab_check_hub_skew_far");
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_check_hub_skew_far")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_check_hub_skew_far",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
        saved_rows.push(("ab_check_hub_skew_far".to_string(), o_ms));
    }

    // AB-4: Large Unreachable Bidirectional Check (150k vs 50k disconnected component)
    if matches_filter("ab_check_unreachable_50k") {
        let single_pair = [(n0, u0)];
        let (b_med, _, _, b_hit) = measure_median(cfg.warmup, cfg.iters, || {
            baseline_any_walks_check(&provider, &dfa_knows, n0.id, u0.id, catalog.graph_id)
        })?;
        let (o_med, _, _, o_hits) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_check_batch(&catalog, &dfa_knows, &single_pair)
        })?;
        assert_eq!(
            b_hit as usize, o_hits,
            "Mismatch on ab_check_unreachable_50k"
        );
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_check_unreachable_50k")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_check_unreachable_50k",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
        saved_rows.push(("ab_check_unreachable_50k".to_string(), o_ms));
    }

    // AB-5: Multi-State DFA (:A/:B)+ Unreachable Bidirectional Check (100k vs 40k component)
    if matches_filter("ab_check_multistate_unreachable_40k") {
        let single_pair = [(n0, u0)];
        let (b_med, _, _, b_hit) = measure_median(cfg.warmup, cfg.iters, || {
            baseline_any_walks_check(&provider, &dfa_ab, n0.id, u0.id, catalog.graph_id)
        })?;
        let (o_med, _, _, o_hits) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_check_batch(&catalog, &dfa_ab, &single_pair)
        })?;
        assert_eq!(
            b_hit as usize, o_hits,
            "Mismatch on ab_check_multistate_unreachable_40k"
        );
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_check_multistate_unreachable_40k")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_check_multistate_unreachable_40k",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
        saved_rows.push(("ab_check_multistate_unreachable_40k".to_string(), o_ms));
    }

    // AB-6: 1,600 Multi-Probe Join Checks (buffer reuse + dirty-word clear + skip node_exists)
    if matches_filter("ab_check_1600_join_probes") {
        let (b_med, _, _, b_hits) = measure_median(cfg.warmup, cfg.iters, || {
            let mut hits = 0usize;
            for &(s, t) in &probe_pairs {
                if baseline_any_walks_check(&provider, &dfa_knows, s.id, t.id, catalog.graph_id)? {
                    hits += 1;
                }
            }
            Ok(hits)
        })?;
        let (o_med, _, _, o_hits) = measure_median(cfg.warmup, cfg.iters, || {
            run_optimized_check_batch(&catalog, &dfa_knows, &probe_pairs)
        })?;
        assert_eq!(b_hits, o_hits, "Mismatch on ab_check_1600_join_probes");
        let o_ms = o_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_check_1600_join_probes")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / o_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_check_1600_join_probes",
            b_med.as_secs_f64() * 1000.0,
            o_ms,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hits={o_hits}")
        );
        saved_rows.push(("ab_check_1600_join_probes".to_string(), o_ms));
    }

    // AB-7: 40-source transitive closure (40x SingleLabelAnyWalksEnum<false> vs 1x 64-wide MsBfsKernel)
    if matches_filter("ab_ms_bfs_40_closure") {
        let srcs: Vec<NodeId> = (0..40)
            .map(|a| resolve_node(&catalog, &format!("N{a}")))
            .collect();
        let src_ids: Vec<u64> = srcs.iter().map(|n| n.id).collect();
        let (s_med, _, _, s_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let mut total = 0usize;
            for &s in &srcs {
                total += run_optimized_enum::<false>(&catalog, &dfa_knows, s)?;
            }
            Ok(total)
        })?;
        let (m_med, _, _, m_cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let mut kernel =
                MsBfsKernel::new(PathIndexProvider::new(catalog.clone()), dfa_knows.clone());
            let ctx = ExecutionContext::new(catalog.clone(), 16, 2);
            kernel.start_batch(&src_ids)?;
            let mut total = 0usize;
            while kernel.next_pair(&ctx)?.is_some() {
                total += 1;
            }
            Ok(total)
        })?;
        assert_eq!(s_cnt, m_cnt, "Count mismatch on ab_ms_bfs_40_closure");
        let m_ms = m_med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_ms_bfs_40_closure")
            .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / m_ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}{cmp}",
            "ab_ms_bfs_40_closure",
            s_med.as_secs_f64() * 1000.0,
            m_ms,
            s_med.as_secs_f64() / m_med.as_secs_f64().max(1e-9),
            format!("n={m_cnt}")
        );
        saved_rows.push(("ab_ms_bfs_40_closure".to_string(), m_ms));
    }

    // AB-8..10: Cold B+Tree cursor benchmarks (PathNeighborIter, StartNodeIter, AllNodesIter)
    //           measuring Optimization #9 pinned-leaf batching directly (bypassing CSR).
    let knows_lid = catalog.get_label_id("Knows");
    if matches_filter("ab_bpt_neighbors_hub_25k") {
        let (med, _, _, cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let mut it = provider.neighbors(h0.id, knows_lid, false)?;
            let mut n = 0usize;
            while it.next_edge()?.is_some() {
                n += 1;
            }
            Ok(n)
        })?;
        let ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_bpt_neighbors_hub_25k")
            .map(|&old| format!("  (vs {:.2}ms => {:.2}x)", old, old / ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10} {:>10.2}ms {:>10} {:>10}{cmp}",
            "ab_bpt_neighbors_hub_25k",
            "-",
            ms,
            "-",
            format!("e={cnt}")
        );
        saved_rows.push(("ab_bpt_neighbors_hub_25k".to_string(), ms));
    }

    if matches_filter("ab_bpt_neighbors_trails_b7") {
        let dfa_b7 = RpqDfa::compile(
            &PathExpr::Repeat {
                inner: Box::new(PathExpr::Label {
                    label: "Knows".into(),
                    inverse: false,
                }),
                min: 1,
                max: Some(7),
            },
            &catalog,
        )
        .unwrap();
        let (med, _, _, cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let end_var = Var::new(0, "?t", VarType::Node, 0);
            let mut it = RestrictedBfsEnum::<RESTRICT_TRAILS>::new(
                PathIndexProvider::without_csr(catalog.clone()),
                dfa_b7.clone(),
                VarOr::Term(n0),
                end_var,
                None,
                false,
                PathSelector::All,
                "bench".into(),
                None,
            );
            let mut ctx = ExecutionContext::new(catalog.clone(), 16, 1);
            it.begin(&mut ctx)?;
            let mut n = 0usize;
            while it.next(&mut ctx)? {
                n += 1;
            }
            Ok(n)
        })?;
        let ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_bpt_neighbors_trails_b7")
            .map(|&old| format!("  (vs {:.2}ms => {:.2}x)", old, old / ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10} {:>10.2}ms {:>10} {:>10}{cmp}",
            "ab_bpt_neighbors_trails_b7",
            "-",
            ms,
            "-",
            format!("n={cnt}")
        );
        saved_rows.push(("ab_bpt_neighbors_trails_b7".to_string(), ms));
    }

    if matches_filter("ab_bpt_start_and_all_nodes") {
        let (med, _, _, cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let mut s_it = provider.start_nodes(knows_lid, false)?;
            let mut n = 0usize;
            while s_it.next_node()?.is_some() {
                n += 1;
            }
            let mut a_it = provider.all_nodes()?;
            while a_it.next_node()?.is_some() {
                n += 1;
            }
            Ok(n)
        })?;
        let ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_bpt_start_and_all_nodes")
            .map(|&old| format!("  (vs {:.2}ms => {:.2}x)", old, old / ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10} {:>10.2}ms {:>10} {:>10}{cmp}",
            "ab_bpt_start_and_all_nodes",
            "-",
            ms,
            "-",
            format!("n={cnt}")
        );
        saved_rows.push(("ab_bpt_start_and_all_nodes".to_string(), ms));
    }

    // AB-11 & AB-12: #10 proving benchmarks (cold B+Tree wide-alternation & hub-to-hub 1-hop)
    if matches_filter("ab_bpt_wide_alt_8labels") {
        let dfa_wide = RpqDfa::compile(
            &PathExpr::Repeat {
                inner: Box::new(PathExpr::Alt(
                    (0..WIDE_ALT_LABELS)
                        .map(|i| PathExpr::Label {
                            label: format!("L{i}"),
                            inverse: false,
                        })
                        .collect(),
                )),
                min: 1,
                max: None,
            },
            &catalog,
        )
        .unwrap();
        let (med, _, _, cnt) = measure_median(cfg.warmup, cfg.iters, || {
            let end_var = Var::new(0, "?t", VarType::Node, 0);
            let mut it = tucodb::query::executor::binding_id_iter::paths::AnyWalksBfsEnum::<
                false,
                false,
            >::new(
                PathIndexProvider::without_csr(catalog.clone()),
                dfa_wide.clone(),
                VarOr::Term(n0),
                end_var,
                None,
                false,
                "bench".into(),
                None,
            );
            let mut ctx = ExecutionContext::new(catalog.clone(), 16, 1);
            it.begin(&mut ctx)?;
            let mut n = 0usize;
            while it.next(&mut ctx)? {
                n += 1;
            }
            Ok(n)
        })?;
        let ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_bpt_wide_alt_8labels")
            .map(|&old| format!("  (vs {:.2}ms => {:.2}x)", old, old / ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10} {:>10.2}ms {:>10} {:>10}{cmp}",
            "ab_bpt_wide_alt_8labels",
            "-",
            ms,
            "-",
            format!("n={cnt}")
        );
        saved_rows.push(("ab_bpt_wide_alt_8labels".to_string(), ms));
    }

    if matches_filter("ab_bpt_hub_to_hub_1hop") {
        let h_out = resolve_node(&catalog, "H_out");
        let h_in = resolve_node(&catalog, "H_in");
        let dfa_hub = RpqDfa::compile(
            &PathExpr::Repeat {
                inner: Box::new(PathExpr::Label {
                    label: "HubEdge".into(),
                    inverse: false,
                }),
                min: 1,
                max: None,
            },
            &catalog,
        )
        .unwrap();
        let (med, _, _, hits) = measure_median(cfg.warmup, cfg.iters, || {
            let mut it = AnyWalksBfsCheck::new(
                PathIndexProvider::without_csr(catalog.clone()),
                dfa_hub.clone(),
                VarOr::Term(h_out),
                VarOr::Term(h_in),
                None,
                false,
                "bench".into(),
                None,
            );
            let mut ctx = ExecutionContext::new(catalog.clone(), 16, 1);
            it.begin(&mut ctx)?;
            Ok(usize::from(it.next(&mut ctx)?))
        })?;
        let ms = med.as_secs_f64() * 1000.0;
        let cmp = compare_map
            .get("ab_bpt_hub_to_hub_1hop")
            .map(|&old| format!("  (vs {:.2}ms => {:.2}x)", old, old / ms.max(0.001)))
            .unwrap_or_default();
        println!(
            "{:<40} {:>10} {:>10.2}ms {:>10} {:>10}{cmp}",
            "ab_bpt_hub_to_hub_1hop",
            "-",
            ms,
            "-",
            format!("hit={hits}")
        );
        saved_rows.push(("ab_bpt_hub_to_hub_1hop".to_string(), ms));
    }

    // =========================================================================
    // Part C: Lifecycle Benchmarks (Cold Open, Warm Steady-State, Write Invalidation)
    // =========================================================================
    let any_lc = [
        "lc_cold_open_check_hub_to_far",
        "lc_cold_open_enum_150k",
        "lc_warm_after_cold_enum_150k",
        "lc_write_invalidate_check",
    ]
    .iter()
    .any(|n| matches_filter(n));

    if any_lc {
        println!("\n=== Part C: Cold-Start, Warm-Cache & Write-Invalidation Lifecycle ===");
        println!(
            "{:<42} {:>10} {:>10} {:>10} {:>12}",
            "Benchmark", "Median", "Min", "Max", "Result"
        );
        println!("{}", "-".repeat(88));

        let print_lc = |name: &str,
                        med: Duration,
                        min: Duration,
                        max: Duration,
                        summary: &str,
                        saved: &mut Vec<(String, f64)>| {
            let med_ms = med.as_secs_f64() * 1000.0;
            let cmp = compare_map
                .get(name)
                .map(|&old| format!("  (vs {:.1}ms => {:.2}x)", old, old / med_ms.max(0.001)))
                .unwrap_or_default();
            println!(
                "{:<42} {:>8.2}ms {:>8.2}ms {:>8.2}ms {:>12}{cmp}",
                name,
                med_ms,
                min.as_secs_f64() * 1000.0,
                max.as_secs_f64() * 1000.0,
                summary
            );
            saved.push((name.to_string(), med_ms));
        };

        // LC-1: Cold first-query single Check on freshly opened Database (guards against eager CSR build)
        if matches_filter("lc_cold_open_check_hub_to_far") {
            let (med, min, max, res_str) = measure_median(0, cfg.iters, || {
                let fresh = Database::open_with_config(
                    &cfg.db_dir,
                    DatabaseConfig::default()
                        .with_read_only(true)
                        .with_buffer_pool_mb(cfg.pool_mb),
                )?;
                let res = fresh
                    .query("MATCH (H0)=[ANY SHORTEST ?p :Knows+]=>(T_far) RETURN COUNT(?p)")?;
                let cnt = res
                    .rows()
                    .first()
                    .and_then(|r| r.get(0))
                    .map(|v| format!("{v}"))
                    .unwrap_or_default();
                assert_eq!(cnt, "1");
                Ok(cnt)
            })?;
            print_lc(
                "lc_cold_open_check_hub_to_far",
                med,
                min,
                max,
                &res_str,
                &mut saved_rows,
            );
        }

        // LC-2 & LC-3: Cold first-query Enum vs Warm follow-up queries on the same fresh Database
        if matches_filter("lc_cold_open_enum_150k")
            || matches_filter("lc_warm_after_cold_enum_150k")
        {
            let mut cold_samples = Vec::with_capacity(cfg.iters);
            let mut warm_samples = Vec::with_capacity(cfg.iters);
            let mut last_cnt = String::new();
            for _ in 0..cfg.iters {
                let fresh = Database::open_with_config(
                    &cfg.db_dir,
                    DatabaseConfig::default()
                        .with_read_only(true)
                        .with_buffer_pool_mb(cfg.pool_mb),
                )?;
                let t0 = Instant::now();
                let res =
                    fresh.query("MATCH (N0)=[ANY SHORTEST :Knows+]=>(?t) RETURN COUNT(?t)")?;
                cold_samples.push(t0.elapsed());
                last_cnt = res
                    .rows()
                    .first()
                    .and_then(|r| r.get(0))
                    .map(|v| format!("{v}"))
                    .unwrap_or_default();
                assert_eq!(last_cnt, "150007");

                let t1 = Instant::now();
                let res2 =
                    fresh.query("MATCH (N0)=[ANY SHORTEST :Knows+]=>(?t) RETURN COUNT(?t)")?;
                warm_samples.push(t1.elapsed());
                let cnt2 = res2
                    .rows()
                    .first()
                    .and_then(|r| r.get(0))
                    .map(|v| format!("{v}"))
                    .unwrap_or_default();
                assert_eq!(cnt2, "150007");
            }
            cold_samples.sort();
            warm_samples.sort();
            if matches_filter("lc_cold_open_enum_150k") {
                print_lc(
                    "lc_cold_open_enum_150k",
                    cold_samples[cold_samples.len() / 2],
                    cold_samples[0],
                    cold_samples[cold_samples.len() - 1],
                    &last_cnt,
                    &mut saved_rows,
                );
            }
            if matches_filter("lc_warm_after_cold_enum_150k") {
                print_lc(
                    "lc_warm_after_cold_enum_150k",
                    warm_samples[warm_samples.len() / 2],
                    warm_samples[0],
                    warm_samples[warm_samples.len() - 1],
                    &last_cnt,
                    &mut saved_rows,
                );
            }
        }

        // LC-4: Write-invalidation round-trip on a temporary RW copy (INSERT bridge -> Check=1 -> rollback -> Check=0)
        if matches_filter("lc_write_invalidate_check") {
            let scratch_dir = cfg.db_dir.join("scratch_rw");
            if scratch_dir.exists() {
                fs::remove_dir_all(&scratch_dir)?;
            }
            fs::create_dir_all(&scratch_dir)?;
            fs::copy(cfg.db_dir.join("graph.db"), scratch_dir.join("graph.db"))?;

            let rw_db = Database::open_with_config(
                &scratch_dir,
                DatabaseConfig::default().with_buffer_pool_mb(cfg.pool_mb),
            )?;
            let check_q_valid = "MATCH (N0)=[ANY SHORTEST ?p :Knows+]=>(U0) RETURN COUNT(?p)";

            // Warm initial state (disconnected -> 0)
            let init_res = rw_db.query(check_q_valid)?;
            assert_eq!(init_res.rows()[0].get(0), Some(&Value::Int(0)));

            let (med, min, max, summary) = measure_median(cfg.warmup, cfg.iters, || {
                let mut tx = rw_db.begin_write()?;
                tx.execute("INSERT (N0)-[:Knows]->(U0)")?;
                // Query inside/after mutation must observe the new bridge edge immediately (1)
                let during_res = tx.query(check_q_valid)?;
                assert_eq!(
                    during_res.rows()[0].get(0),
                    Some(&Value::Int(1)),
                    "Post-INSERT RPQ failed to see newly inserted edge (stale cache!)"
                );
                // Rollback must invalidate any cached view built during the tx (back to 0)
                tx.rollback()?;
                let after_res = rw_db.query(check_q_valid)?;
                assert_eq!(
                    after_res.rows()[0].get(0),
                    Some(&Value::Int(0)),
                    "Post-rollback RPQ still saw rolled-back edge (stale cache!)"
                );
                Ok("0->1->0".to_string())
            })?;
            drop(rw_db);
            let _ = fs::remove_dir_all(&scratch_dir);
            print_lc(
                "lc_write_invalidate_check",
                med,
                min,
                max,
                &summary,
                &mut saved_rows,
            );
        }
        println!(
            "\nCSR cache footprint on shared DB: {} entries, {:.2} MiB",
            catalog.csr_cache.cached_count(),
            catalog.csr_cache.memory_bytes() as f64 / (1024.0 * 1024.0)
        );
    }

    if let Some(ref path) = cfg.save_path {
        let mut out = String::new();
        for (k, v) in &saved_rows {
            out.push_str(&format!("{k}\t{v:.4}\n"));
        }
        fs::write(path, out)?;
        println!(
            "\nSaved {} benchmark medians to {}",
            saved_rows.len(),
            path.display()
        );
    }

    Ok(())
}
