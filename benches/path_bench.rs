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

use hupaludb::query::executor::binding_id_iter::paths::{
    AnyWalksBfsCheck, SingleLabelAnyWalksEnum,
};
use hupaludb::query::executor::{BindingIdIter, PathIndexProvider, RpqDfa};
use hupaludb::query::logical::path::PathExpr;
use hupaludb::query::logical::pattern::VarOr;
use hupaludb::query::var::{Var, VarType};
use hupaludb::{
    BulkImporter, Database, DatabaseConfig, ExecutionContext, GraphCatalog, ImportConfig, LabelId,
    NodeId, Result, Value,
};

const MAIN_NODES: usize = 150_000;
const DISCONN_NODES: usize = 50_000;
const DEFAULT_HUB_DEGREE: usize = 25_000;
const AVG_DEGREE: usize = 5;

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
            "--save" => cfg.save_path = Some(PathBuf::from(args.next().expect("--save needs path"))),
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
    if !regen && db_file.exists() {
        println!("Using existing benchmark database at {}", db_dir.display());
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

        w.flush()?;
    }
    println!("Generated .qm in {:.2}s. Running BulkImporter...", gen_start.elapsed().as_secs_f64());

    let import_start = Instant::now();
    let mut importer = BulkImporter::new(ImportConfig::default())?;
    let summary = importer.import_from_file(&qm_path, db_dir)?;
    let _ = fs::remove_file(&qm_path);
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
    let provider = PathIndexProvider::new(catalog.clone());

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
    ];

    println!("\n=== Part A: End-to-End MQL RPQ Queries (200k nodes, ~1.3M edges, pool={} MB) ===", cfg.pool_mb);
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

    if let Some(ref path) = cfg.save_path {
        let mut out = String::new();
        for (k, v) in &saved_rows {
            out.push_str(&format!("{k}\t{v:.4}\n"));
        }
        fs::write(path, out)?;
        println!("Saved E2E baseline to {}", path.display());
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

    println!("\n=== Part B: A/B Head-to-Head (Pre-Bundle-1+2 Baseline vs Bundle 1+2 Optimized) ===");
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
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_enum_endpoint_150k",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("n={o_cnt}")
        );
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
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_enum_with_path_150k",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("n={o_cnt}")
        );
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
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_check_hub_skew_far",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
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
        assert_eq!(b_hit as usize, o_hits, "Mismatch on ab_check_unreachable_50k");
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_check_unreachable_50k",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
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
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_check_multistate_unreachable_40k",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hit={o_hits}")
        );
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
        println!(
            "{:<40} {:>10.2}ms {:>10.2}ms {:>9.2}x {:>10}",
            "ab_check_1600_join_probes",
            b_med.as_secs_f64() * 1000.0,
            o_med.as_secs_f64() * 1000.0,
            b_med.as_secs_f64() / o_med.as_secs_f64().max(1e-9),
            format!("hits={o_hits}")
        );
    }

    Ok(())
}
