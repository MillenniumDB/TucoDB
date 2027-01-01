//! Targeted benchmark suite for `Value` / `Binding` memory layout and operator throughput.
//!
//! Measures both memory-bound scalar/join/hash operators that benefit from a smaller `Value`
//! (`HashJoin`, `HashGroupBy`, `DistinctHash`, wide `Binding` copies) and compound-value
//! workloads (`List`, `Dict`, `String`, `Tensor`) that could regress if boxing adds overhead.
//!
//! Run with:
//!   cargo bench --bench value_layout_bench
//!   cargo bench --bench value_layout_bench -- --save baseline.tsv
//!   cargo bench --bench value_layout_bench -- --compare baseline.tsv

use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::fs;
use std::hint::black_box;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tucodb::catalog::ids::NodeId;
use tucodb::catalog::tensor::{DistanceMetric, Tensor, compute_metric};
use tucodb::query::context::ExecutionContext;
use tucodb::query::executor::binding::Binding;
use tucodb::query::executor::binding_iter::{
    BindingIter, DistinctHash, HashGroupBy, HashJoin, HashJoinKind, OrderBy, PhysicalAggregate,
};
use tucodb::query::explain::PlanNode;
use tucodb::query::expr::VarExpr;
use tucodb::query::logical::expr::AggregateKind;
use tucodb::query::var::{Var, VarType};
use tucodb::{Database, DatabaseConfig, GraphCatalog, Params, Result, Value};

struct CliConfig {
    db_file: PathBuf,
    iters: usize,
    warmup: usize,
    save_path: Option<PathBuf>,
    compare_path: Option<PathBuf>,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            db_file: PathBuf::from("target/bench_data/order_by_100k/graph.db"),
            iters: 7,
            warmup: 2,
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
            "--db" => {
                i += 1;
                cfg.db_file = PathBuf::from(args.get(i).expect("--db requires a path"));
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
            _ => {}
        }
        i += 1;
    }
    cfg.iters = cfg.iters.max(1);
    cfg
}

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
}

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

struct BenchResult {
    name: &'static str,
    rows: u64,
    min_ms: f64,
    median_ms: f64,
    mean_ms: f64,
}

fn measure<F>(name: &'static str, cfg: &CliConfig, mut f: F) -> BenchResult
where
    F: FnMut() -> u64,
{
    let mut rows = 0;
    for _ in 0..cfg.warmup {
        rows = black_box(f());
    }
    let mut samples = Vec::with_capacity(cfg.iters);
    for _ in 0..cfg.iters {
        let t0 = Instant::now();
        rows = black_box(f());
        samples.push(t0.elapsed());
    }
    samples.sort_unstable();
    let min_ms = samples[0].as_secs_f64() * 1_000.0;
    let median_ms = samples[samples.len() / 2].as_secs_f64() * 1_000.0;
    let mean_ms = (samples.iter().copied().sum::<Duration>().as_secs_f64() * 1_000.0)
        / (samples.len() as f64);
    BenchResult {
        name,
        rows,
        min_ms,
        median_ms,
        mean_ms,
    }
}

fn load_baseline(path: &Path) -> io::Result<HashMap<String, (u64, f64)>> {
    let text = fs::read_to_string(path)?;
    let mut map = HashMap::new();
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 3 {
            let rows = cols[1].parse().unwrap_or(0);
            let med = cols[2].parse().unwrap_or(0.0);
            map.insert(cols[0].to_string(), (rows, med));
        }
    }
    Ok(map)
}

fn save_baseline(path: &Path, results: &[BenchResult]) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::File::create(path)?;
    writeln!(f, "name\trows\tmedian_ms")?;
    for r in results {
        writeln!(f, "{}\t{}\t{:.6}", r.name, r.rows, r.median_ms)?;
    }
    Ok(())
}

fn print_result(r: &BenchResult, baseline: Option<&HashMap<String, (u64, f64)>>) {
    let cmp = if let Some(map) = baseline {
        if let Some(&(base_rows, base_ms)) = map.get(r.name) {
            let speedup = base_ms / r.median_ms.max(1e-9);
            let pct = (r.median_ms - base_ms) / base_ms * 100.0;
            let mismatch = if base_rows != r.rows {
                format!(" [ROW MISMATCH base={}]", base_rows)
            } else {
                String::new()
            };
            format!(" | {:5.2}x ({:+6.1}%){}", speedup, pct, mismatch)
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    println!(
        "{:<34} rows={:<8} med={:8.3} ms (min={:8.3}, mean={:8.3}){}",
        r.name, r.rows, r.median_ms, r.min_ms, r.mean_ms, cmp
    );
}

fn main() -> Result<()> {
    let cfg = parse_args();
    let baseline = match &cfg.compare_path {
        Some(p) => Some(load_baseline(p)?),
        None => None,
    };

    println!(
        "Type sizes: Value={} B, Option<Value>={} B, Tensor={} B, Binding={} B",
        std::mem::size_of::<Value>(),
        std::mem::size_of::<Option<Value>>(),
        std::mem::size_of::<Tensor>(),
        std::mem::size_of::<Binding>(),
    );

    let db = Database::open_with_config(
        &cfg.db_file,
        DatabaseConfig::default()
            .with_buffer_pool_mb(256)
            .with_read_only(true),
    )?;
    let catalog: Arc<GraphCatalog> = db.catalog().clone();

    let mut results = Vec::new();
    println!(
        "\n=== Microbenchmarks (warmup={}, iters={}) ===\n",
        cfg.warmup, cfg.iters
    );

    // 1. Wide Binding clone & drop (100k x 16 scalar values)
    {
        let n = 100_000usize;
        let mut src = Vec::with_capacity(n);
        for i in 0..n {
            let mut b = Binding::new(16);
            for col in 0..16 {
                let v = match col % 4 {
                    0 => Value::Node(NodeId::new((i * 16 + col) as u64)),
                    1 => Value::Int((i as i64) * 31 + col as i64),
                    2 => Value::Double((i as f64) * 0.25 + col as f64),
                    _ => Value::Bool((i + col) % 2 == 0),
                };
                b.set_by_id(col, v);
            }
            src.push(b);
        }
        let r = measure("micro_binding_clone_100k_16w", &cfg, || {
            let cloned: Vec<Binding> = src.clone();
            let len = cloned.len() as u64;
            drop(black_box(cloned));
            len
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 2. HashJoin: 30k build x 30k probe, 8-var Bindings (mix of Int, NodeId, Double)
    {
        let n = 30_000usize;
        let mut rng = Rng::new(0x1111_2222_3333_4444);
        let mut left_rows = Vec::with_capacity(n);
        let mut right_rows = Vec::with_capacity(n);
        for i in 0..n {
            let key = (rng.next_u64() % 15_000) as i64;
            let mut lb = Binding::new(10);
            lb.set_by_id(0, Value::Int(key));
            lb.set_by_id(1, Value::Node(NodeId::new(i as u64)));
            lb.set_by_id(2, Value::Int(i as i64));
            lb.set_by_id(3, Value::Double(i as f64 * 0.5));
            lb.set_by_id(4, Value::Int((i % 97) as i64));
            left_rows.push(lb);

            let rkey = (rng.next_u64() % 15_000) as i64;
            let mut rb = Binding::new(10);
            rb.set_by_id(5, Value::Int(rkey));
            rb.set_by_id(6, Value::Node(NodeId::new((n + i) as u64)));
            rb.set_by_id(7, Value::Int((i * 7) as i64));
            rb.set_by_id(8, Value::Double(i as f64 * 1.25));
            rb.set_by_id(9, Value::Bool(i % 2 == 0));
            right_rows.push(rb);
        }
        let left_arc: Arc<[Binding]> = Arc::from(left_rows);
        let right_arc: Arc<[Binding]> = Arc::from(right_rows);
        let lkey = Var::new(0, "lk", VarType::Value, 0);
        let rkey = Var::new(5, "rk", VarType::Value, 0);
        let rout: Vec<Var> = (5..10)
            .map(|id| Var::new(id, format!("v{id}"), VarType::Value, 0))
            .collect();

        let r = measure("micro_hash_join_30k_x_30k_10w", &cfg, || {
            let mut join = HashJoin::new(
                Box::new(VecBindingIter::new(Arc::clone(&left_arc))),
                Box::new(VecBindingIter::new(Arc::clone(&right_arc))),
                vec![lkey.clone()],
                vec![rkey.clone()],
                rout.clone(),
                HashJoinKind::Inner,
            );
            let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, 10);
            join.begin(&mut ctx).unwrap();
            let mut count = 0u64;
            while join.next(&mut ctx).unwrap() {
                count += 1;
            }
            count
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 3. HashGroupBy: 100k rows -> 10k groups (COUNT + SUM + MIN + MAX)
    {
        let n = 100_000usize;
        let mut rng = Rng::new(0x5555_6666_7777_8888);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let mut b = Binding::new(6);
            b.set_by_id(0, Value::Int((rng.next_u64() % 10_000) as i64));
            b.set_by_id(1, Value::Int((rng.next_u64() % 1_000_000) as i64));
            b.set_by_id(2, Value::Node(NodeId::new(i as u64)));
            rows.push(b);
        }
        let rows_arc: Arc<[Binding]> = Arc::from(rows);
        let gvar = Var::new(0, "g", VarType::Value, 0);
        let val_var = Var::new(1, "x", VarType::Value, 0);
        let c_out = Var::new(3, "c", VarType::Value, 0);
        let s_out = Var::new(4, "s", VarType::Value, 0);
        let m_out = Var::new(5, "m", VarType::Value, 0);

        let r = measure("micro_hash_groupby_100k_10kg", &cfg, || {
            let mut gb = HashGroupBy::new(
                Box::new(VecBindingIter::new(Arc::clone(&rows_arc))),
                vec![(Box::new(VarExpr::new(gvar.clone())), gvar.clone())],
                vec![
                    PhysicalAggregate {
                        kind: AggregateKind::Count,
                        expr: None,
                        distinct: false,
                        star_vars: vec![],
                        target_var: c_out.clone(),
                    },
                    PhysicalAggregate {
                        kind: AggregateKind::Sum,
                        expr: Some(Box::new(VarExpr::new(val_var.clone()))),
                        distinct: false,
                        star_vars: vec![],
                        target_var: s_out.clone(),
                    },
                    PhysicalAggregate {
                        kind: AggregateKind::Max,
                        expr: Some(Box::new(VarExpr::new(val_var.clone()))),
                        distinct: false,
                        star_vars: vec![],
                        target_var: m_out.clone(),
                    },
                ],
            );
            let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, 6);
            gb.begin(&mut ctx).unwrap();
            let mut count = 0u64;
            while gb.next(&mut ctx).unwrap() {
                count += 1;
            }
            count
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 4. DistinctHash: 100k rows x 4 columns (2 Int, 1 String, 1 Double)
    {
        let n = 100_000usize;
        let mut rng = Rng::new(0x9999_AAAA_BBBB_CCCC);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let mut b = Binding::new(4);
            b.set_by_id(0, Value::Int((rng.next_u64() % 50_000) as i64));
            b.set_by_id(1, Value::Int((i % 100) as i64));
            b.set_by_id(2, Value::string(format!("k_{:05}", i % 25_000)));
            b.set_by_id(3, Value::Double((i % 1000) as f64 * 0.1));
            rows.push(b);
        }
        let rows_arc: Arc<[Binding]> = Arc::from(rows);
        let vars: Vec<Var> = (0..4)
            .map(|id| Var::new(id, format!("v{id}"), VarType::Value, 0))
            .collect();

        let r = measure("micro_distinct_hash_100k_4c", &cfg, || {
            let mut dh = DistinctHash::new(
                Box::new(VecBindingIter::new(Arc::clone(&rows_arc))),
                vars.clone(),
            );
            let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, 4);
            dh.begin(&mut ctx).unwrap();
            let mut count = 0u64;
            while dh.next(&mut ctx).unwrap() {
                count += 1;
            }
            count
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 5. String HashSet insert/lookup (100k strings) — checks Value::String layout trade-off
    {
        let n = 100_000usize;
        let strs: Vec<Value> = (0..n)
            .map(|i| Value::string(format!("user_account_{:07}", i % 50_000)))
            .collect();
        let r = measure("micro_string_hashset_100k", &cfg, || {
            let mut set: HashSet<Value> = HashSet::with_capacity(50_000);
            for s in &strs {
                set.insert(s.clone());
            }
            set.len() as u64
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 6. List build + clone (50k small 4-element lists) — checks boxing overhead on Value::List
    {
        let n = 50_000usize;
        let r = measure("micro_list_build_clone_50k", &cfg, || {
            let mut lists: Vec<Value> = Vec::with_capacity(n);
            for i in 0..n {
                lists.push(Value::list(vec![
                    Value::Int(i as i64),
                    Value::Int((i + 1) as i64),
                    Value::Int((i + 2) as i64),
                    Value::Int((i + 3) as i64),
                ]));
            }
            let cloned = lists.clone();
            let len = cloned.len() as u64;
            drop(black_box(cloned));
            drop(black_box(lists));
            len
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 7. Dict build + clone (20k small 3-key dicts) — checks boxing overhead on Value::Dict
    {
        let n = 20_000usize;
        let r = measure("micro_dict_build_clone_20k", &cfg, || {
            let mut dicts: Vec<Value> = Vec::with_capacity(n);
            for i in 0..n {
                let mut m = BTreeMap::new();
                m.insert("a".to_string(), Value::Int(i as i64));
                m.insert("b".to_string(), Value::Double(i as f64));
                m.insert("c".to_string(), Value::Bool(i % 2 == 0));
                dicts.push(Value::dict(m));
            }
            let cloned = dicts.clone();
            let len = cloned.len() as u64;
            drop(black_box(cloned));
            drop(black_box(dicts));
            len
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 8. Tensor clone + dot product (100k clones + metric calls) — checks Value::Tensor layout
    {
        let n = 100_000usize;
        let t1 = Value::Tensor(Tensor::F32(Arc::from([
            0.1f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8,
        ])));
        let t2 = Value::Tensor(Tensor::F32(Arc::from([
            0.8f32, 0.7, 0.6, 0.5, 0.4, 0.3, 0.2, 0.1,
        ])));
        let r = measure("micro_tensor_clone_dot_100k", &cfg, || {
            let mut acc = 0.0f64;
            for _ in 0..n {
                let a = black_box(t1.clone());
                let b = black_box(t2.clone());
                if let (Some(ta), Some(tb)) = (a.as_tensor(), b.as_tensor())
                    && let Some(d) = compute_metric(
                        DistanceMetric::DotProduct,
                        ta.as_slice(),
                        0.0,
                        tb.as_slice(),
                        0.0,
                    )
                {
                    acc += d;
                }
            }
            black_box(acc) as u64
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    // 9. OrderBy 16-wide Binding A/B: full 16 vars vs 2 live vars (same-run clock-independent)
    {
        let n = 100_000usize;
        let mut rng = Rng::new(0xCAFE_1234_5678_9ABC);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let mut b = Binding::new(16);
            b.set_by_id(0, Value::Int(i as i64));
            b.set_by_id(1, Value::Int((rng.next_u64() % 10_000_000) as i64));
            for col in 2..16 {
                if col % 3 == 0 {
                    b.set_by_id(col, Value::string(format!("col{}_{}", col, i % 1000)));
                } else {
                    b.set_by_id(col, Value::Int((i * col) as i64));
                }
            }
            rows.push(b);
        }
        let rows_arc: Arc<[Binding]> = Arc::from(rows);
        let kvar = Var::new(1, "k", VarType::Value, 0);

        let r_full = measure("micro_orderby_16w_full", &cfg, || {
            let mut ob = OrderBy::new(
                Box::new(VecBindingIter::new(Arc::clone(&rows_arc))),
                vec![(kvar.clone(), false)],
            );
            let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, 16);
            ob.begin(&mut ctx).unwrap();
            let mut count = 0u64;
            while ob.next(&mut ctx).unwrap() {
                count += 1;
            }
            count
        });
        print_result(&r_full, baseline.as_ref());
        results.push(r_full);

        let r_live = measure("micro_orderby_16w_2live", &cfg, || {
            let mut ob = OrderBy::new(
                Box::new(VecBindingIter::new(Arc::clone(&rows_arc))),
                vec![(kvar.clone(), false)],
            )
            .with_live_vars(vec![0, 1]);
            let mut ctx = ExecutionContext::new(Arc::clone(&catalog), 0, 16);
            ob.begin(&mut ctx).unwrap();
            let mut count = 0u64;
            while ob.next(&mut ctx).unwrap() {
                count += 1;
            }
            count
        });
        print_result(&r_live, baseline.as_ref());
        results.push(r_live);
    }

    println!(
        "\n=== End-to-End MQL Queries on 100k-node DB (warmup={}, iters={}) ===\n",
        cfg.warmup, cfg.iters
    );

    let e2e_queries: &[(&'static str, &'static str)] = &[
        (
            "e2e_hash_join_props",
            "MATCH (?a :Person {tier: 0}), (?b :Person {tier: 1}) WHERE ?a.name == ?b.name RETURN ?a.score, ?b.score",
        ),
        (
            "e2e_groupby_high_card",
            "MATCH (?p :Person) GROUP BY ?p.name RETURN ?p.name, COUNT(*), AVG(?p.score)",
        ),
        (
            "e2e_groupby_collect",
            "MATCH (?p :Person) GROUP BY ?p.tier RETURN ?p.tier, COUNT(*), SUM(?p.score), COLLECT(?p.score)",
        ),
        (
            "e2e_distinct_4cols",
            "MATCH (?p :Person) RETURN DISTINCT ?p.tier, ?p.score, ?p.name, ?p.ratio",
        ),
        (
            "e2e_properties_dict_5k",
            "MATCH (?p :Person {tier: 0}) RETURN PROPERTIES(?p)",
        ),
        (
            "e2e_orderby_wide_join_2cols",
            "MATCH (?a :Person {tier: 0})-[?e1 :KNOWS]->(?b :Person)-[?e2 :KNOWS]->(?c :Person) ORDER BY ?c.score DESC RETURN ?c.score, ?c",
        ),
        (
            "e2e_topk_wide_join_2cols",
            "MATCH (?a :Person {tier: 0})-[?e1 :KNOWS]->(?b :Person)-[?e2 :KNOWS]->(?c :Person) ORDER BY ?c.score DESC RETURN ?c.score, ?c LIMIT 20",
        ),
        (
            "e2e_call_subquery_5k",
            "MATCH (?a :Person {tier: 0}) CALL { WITH ?a MATCH (?a)-[?e :KNOWS]->(?b :Person) RETURN ?b.score AS ?s } RETURN ?a, ?s",
        ),
    ];

    let params = Params::new();
    for &(name, q) in e2e_queries {
        let r = measure(name, &cfg, || {
            let mut stream = db.query_stream(q, &params).unwrap();
            let mut count = 0u64;
            while let Some(row) = stream.next_row().unwrap() {
                black_box(&row);
                count += 1;
            }
            count
        });
        print_result(&r, baseline.as_ref());
        results.push(r);
    }

    if let Some(ref save_path) = cfg.save_path {
        save_baseline(save_path, &results)?;
        println!("\nSaved baseline to {}", save_path.display());
    }

    Ok(())
}
