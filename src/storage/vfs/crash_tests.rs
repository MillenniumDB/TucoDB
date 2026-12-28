//! Crash-consistency tests on the simulated file system (`docs/dev/crash_simulator_plan.md` §4).
//!
//! A scenario is a database created by setup steps (made durable before the run), then a
//! list of steps. The harness first runs the steps without a crash; this oracle records a
//! dump of the graph after each step. It then crashes the scenario at every mutating file
//! operation (or a sample of them), builds each kind of crash image, reopens, and checks:
//!
//! 1. **Open:** the database opens and no journal is left behind.
//! 2. **Atomic and durable:** the graph equals the state after the last step that returned
//!    `Ok`, or after the step in flight when the crash happened.
//! 3. **Intact:** the stored counts match the graph (a first structural check).
//! 4. **Idempotent:** crashing again during that recovery, then reopening, gives the same
//!    graph, and so does reopening a second time.
//!
//! Error injection (one failed operation, the process keeps going) checks that a step's
//! result tells the truth: after `Err` the step's effects are absent, after `Ok` present,
//! in memory and after reopening.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use crate::catalog::stats::{IndexKind, IndexTarget, SecondaryIndexMeta};
use crate::catalog::value::Value;
use crate::db::{Database, DatabaseConfig};
use crate::error::Result;
use crate::storage::journal::journal_path_for;
use crate::storage::vfs::Vfs;
use crate::storage::vfs::sim::{CrashPolicy, SimFs};

const DB_PATH: &str = "/g/graph.db";

/// One step of a scenario.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    /// An auto-commit statement.
    Exec(String),
    /// Statements in one explicit transaction, committed.
    Tx(Vec<String>),
    /// Statements in one explicit transaction, rolled back (no effect).
    RolledBack(Vec<String>),
    /// `Database::flush`.
    Flush,
    /// `Database::register_secondary_index` (a property index, which opening never loads).
    RegisterIndex(String),
    /// `Database::unregister_secondary_index`.
    UnregisterIndex(String),
}

impl Step {
    fn run(&self, db: &Database) -> Result<()> {
        match self {
            Step::Exec(q) => db.execute(q).map(|_| ()),
            Step::Tx(qs) => {
                let mut tx = db.begin_write()?;
                for q in qs {
                    tx.execute(q)?;
                }
                tx.commit()
            }
            Step::RolledBack(qs) => {
                let mut tx = db.begin_write()?;
                for q in qs {
                    tx.execute(q)?;
                }
                tx.rollback()
            }
            Step::Flush => db.flush(),
            Step::RegisterIndex(name) => db
                .register_secondary_index(SecondaryIndexMeta::new(
                    name.as_str(),
                    IndexKind::PropertyBTree,
                    IndexTarget::NodeProperty,
                    "v",
                ))
                .map(|_| ()),
            Step::UnregisterIndex(name) => db.unregister_secondary_index(name).map(|_| ()),
        }
    }
}

pub(crate) fn exec(q: impl Into<String>) -> Step {
    Step::Exec(q.into())
}

pub(crate) struct Scenario {
    pub name: &'static str,
    /// Buffer pool size; a tiny pool forces dirty pages out mid-transaction (STEAL).
    pub pool_bytes: usize,
    pub setup: Vec<Step>,
    pub steps: Vec<Step>,
}

impl Scenario {
    fn config(&self, fs: &Arc<SimFs>) -> DatabaseConfig {
        DatabaseConfig {
            vfs: Vfs::Sim(fs.clone()),
            buffer_pool_bytes: self.pool_bytes,
            ..DatabaseConfig::default()
        }
    }

    fn open(&self, fs: &Arc<SimFs>) -> Result<Database> {
        Database::open_with_config(DB_PATH, self.config(fs))
    }

    /// A file system holding the database after the setup steps, all of it durable.
    fn prepared_fs(&self) -> Arc<SimFs> {
        let fs = SimFs::new();
        let db = Database::create_with_config(DB_PATH, self.config(&fs)).unwrap();
        for step in &self.setup {
            step.run(&db)
                .unwrap_or_else(|e| panic!("{}: setup {step:?}: {e}", self.name));
        }
        drop(db);
        fs.make_durable();
        fs
    }
}

/// A deterministic, ID-free dump of the graph: sorted lines for nodes and edges.
pub(crate) fn dump(db: &Database) -> String {
    let catalog = db.catalog();
    let mut lines = Vec::new();
    let nodes = db.query("MATCH (?n) RETURN ?n").expect("node scan");
    for row in nodes.rows() {
        let Value::Node(id) = row.values()[0] else {
            panic!("not a node: {row:?}")
        };
        let mut labels = catalog.get_node_labels(id).unwrap();
        labels.sort();
        lines.push(format!(
            "N {:?} {labels:?} {:?}",
            catalog.get_node_name(id).unwrap(),
            catalog.get_node_properties(id).unwrap()
        ));
    }
    let edges = db
        .query("MATCH (?a)-[?e]->(?b) RETURN ?a, ?e, ?b")
        .expect("edge scan");
    for row in edges.rows() {
        let v = row.values();
        let (Value::Node(a), Value::Edge(e), Value::Node(b)) = (&v[0], &v[1], &v[2]) else {
            panic!("not an edge row: {row:?}")
        };
        lines.push(format!(
            "E {:?} -[{:?} {:?}]-> {:?}",
            catalog.get_node_name(*a).unwrap(),
            catalog.get_edge_label(*e).unwrap(),
            catalog.get_edge_properties(*e).unwrap(),
            catalog.get_node_name(*b).unwrap(),
        ));
    }
    for meta in db.secondary_indexes() {
        lines.push(format!(
            "I {} {:?} {:?} {}",
            meta.name, meta.kind, meta.target, meta.key_or_label
        ));
    }
    lines.sort();
    let mut out = String::new();
    for l in lines {
        let _ = writeln!(out, "{l}");
    }
    out
}

/// Structural checks a reopened database must pass: [`Database::check_integrity`] (plan §5),
/// plus the stored counts against what queries see.
pub(crate) fn check_integrity(db: &Database) -> std::result::Result<(), String> {
    let problems = db.check_integrity().map_err(|e| e.to_string())?;
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let stats = db.stats().map_err(|e| e.to_string())?;
    let catalog = db.catalog();
    let nodes = db
        .query("MATCH (?n) RETURN ?n")
        .map_err(|e| e.to_string())?;
    let edges = db
        .query("MATCH (?a)-[?e]->(?b) RETURN ?e")
        .map_err(|e| e.to_string())?;
    let (mut labels, mut node_keys, mut edge_keys) = (0u64, 0u64, 0u64);
    for row in nodes.rows() {
        let Value::Node(id) = row.values()[0] else {
            unreachable!()
        };
        labels += catalog
            .get_node_labels(id)
            .map_err(|e| e.to_string())?
            .len() as u64;
        node_keys += catalog
            .get_node_properties(id)
            .map_err(|e| e.to_string())?
            .len() as u64;
    }
    for row in edges.rows() {
        let Value::Edge(id) = row.values()[0] else {
            unreachable!()
        };
        edge_keys += catalog
            .get_edge_properties(id)
            .map_err(|e| e.to_string())?
            .len() as u64;
    }
    let found = (
        nodes.len() as u64,
        edges.len() as u64,
        labels,
        node_keys,
        edge_keys,
    );
    let stored = (
        stats.node_count,
        stats.edge_count,
        stats.node_label_count,
        stats.node_key_count,
        stats.edge_key_count,
    );
    if found != stored {
        return Err(format!(
            "stats (nodes, edges, node labels, node keys, edge keys) are {stored:?}, scans find {found:?}"
        ));
    }
    Ok(())
}

/// Outcome of running the steps on a file system that may crash or fail.
struct Run {
    /// Steps that returned `Ok`, in order, before the run stopped. After a crash the process
    /// is dead, so a step returning `Ok` after the crash point was never acknowledged.
    acked: usize,
    /// Whether the run stopped because of an error (crash or injected failure).
    stopped_by_error: bool,
}

fn run_steps(sc: &Scenario, fs: &Arc<SimFs>, stop_on_error: bool) -> (Run, Option<Database>) {
    let db = match sc.open(fs) {
        Ok(db) => db,
        Err(_) => {
            return (
                Run {
                    acked: 0,
                    stopped_by_error: true,
                },
                None,
            );
        }
    };
    let mut acked = 0;
    for step in &sc.steps {
        let res = step.run(&db);
        if fs.is_crashed() {
            return (
                Run {
                    acked,
                    stopped_by_error: true,
                },
                Some(db),
            );
        }
        if res.is_err() {
            if stop_on_error || fs.is_crashed() {
                return (
                    Run {
                        acked,
                        stopped_by_error: true,
                    },
                    Some(db),
                );
            }
            continue;
        }
        acked += 1;
    }
    (
        Run {
            acked,
            stopped_by_error: false,
        },
        Some(db),
    )
}

/// Reopens `image` and checks invariants 1 and 3; returns the dump.
fn reopen_and_check(sc: &Scenario, image: &Arc<SimFs>, ctx: &str) -> String {
    let db = sc
        .open(image)
        .unwrap_or_else(|e| panic!("{}: {ctx}: reopen failed: {e}", sc.name));
    let journal = journal_path_for(Path::new(DB_PATH));
    assert!(
        !image.exists(&journal),
        "{}: {ctx}: a journal is left after recovery",
        sc.name
    );
    if let Err(e) = check_integrity(&db) {
        panic!("{}: {ctx}: integrity: {e}", sc.name);
    }
    dump(&db)
}

fn describe_states(states: &[String], idx: &[usize]) -> String {
    idx.iter()
        .map(|&i| format!("--- state {i} ---\n{}", states[i]))
        .collect()
}

/// Settings for [`crash_test`].
pub(crate) struct CrashOptions {
    /// Most crash points to try (evenly spaced over all of them).
    pub max_points: usize,
    /// Most nested crash points (inside recovery) to try per crash point.
    pub max_nested: usize,
}

impl Default for CrashOptions {
    fn default() -> Self {
        let scale = std::env::var("CRASH_SIM_ITERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1);
        Self {
            max_points: 40 * scale,
            max_nested: 2 * scale,
        }
    }
}

fn sample(n: u64, max: usize) -> Vec<u64> {
    if n as usize <= max {
        return (1..=n).collect();
    }
    let mut pts: Vec<u64> = (0..max).map(|i| 1 + (i as u64 * n) / max as u64).collect();
    pts.push(n);
    pts.dedup();
    pts
}

/// The oracle: the dump after setup and after each step, from a crash-free run. Also
/// returns the number of mutating file operations the steps perform.
fn oracle(sc: &Scenario) -> (Vec<String>, u64) {
    let fs = sc.prepared_fs();
    let base = fs.ops();
    let db = sc.open(&fs).unwrap();
    let mut states = vec![dump(&db)];
    for step in &sc.steps {
        step.run(&db)
            .unwrap_or_else(|e| panic!("{}: crash-free run: {step:?}: {e}", sc.name));
        states.push(dump(&db));
    }
    drop(db);
    let _ = base;
    // Count the operations on a run without dumps: with a tiny pool, the dump queries
    // themselves evict (and write back) dirty pages.
    let n = {
        let fs2 = sc.prepared_fs();
        let base = fs2.ops();
        let (run, db) = run_steps(sc, &fs2, true);
        assert!(!run.stopped_by_error, "{}: crash-free run failed", sc.name);
        drop(db);
        fs2.ops() - base
    };
    // The crash-free run itself must survive power loss right after its last step.
    for policy in [CrashPolicy::DropAll, CrashPolicy::KeepAll] {
        let got = reopen_and_check(
            sc,
            &fs.crash_image(policy),
            &format!("no crash, {policy:?}"),
        );
        assert_eq!(
            got,
            states[sc.steps.len()],
            "{}: no crash, {policy:?}: committed state lost",
            sc.name
        );
    }
    (states, n)
}

/// Runs the crash loop of plan §4 over `sc`.
pub(crate) fn crash_test(sc: &Scenario, opts: &CrashOptions) {
    let (states, total_ops) = oracle(sc);
    assert!(total_ops > 0, "{}: the steps did no I/O", sc.name);

    for n in sample(total_ops, opts.max_points) {
        let fs = sc.prepared_fs();
        fs.set_crash_at(Some(fs.ops() + n));
        let (run, db) = run_steps(sc, &fs, true);
        drop(db); // Unwinding through a dead file system must not panic.
        assert!(
            fs.is_crashed(),
            "{}: crash point {n} of {total_ops} was not reached",
            sc.name
        );
        let allowed: Vec<usize> = (run.acked..=(run.acked + 1).min(sc.steps.len())).collect();

        for policy in CrashPolicy::all(n) {
            let ctx = format!(
                "crash at op {n}/{total_ops} after {} steps, {policy:?}",
                run.acked
            );
            let image = fs.crash_image(policy);
            let first = reopen_and_check(sc, &image.crash_image(CrashPolicy::KeepAll), &ctx);
            if !allowed.iter().any(|&i| states[i] == first) {
                let matches: Vec<usize> =
                    (0..states.len()).filter(|&i| states[i] == first).collect();
                panic!(
                    "{}: {ctx}: reopened graph matches no allowed state {allowed:?} \
                     (it matches states {matches:?})\n--- got ---\n{first}{}",
                    sc.name,
                    describe_states(&states, &allowed)
                );
            }
            // Recovery is idempotent: crash it part-way, reopen, and get the same graph.
            let recovery_ops = {
                let probe = image.crash_image(CrashPolicy::KeepAll);
                let before = probe.ops();
                drop(sc.open(&probe).unwrap());
                probe.ops() - before
            };
            for m in sample(recovery_ops, opts.max_nested) {
                let probe = image.crash_image(CrashPolicy::KeepAll);
                probe.set_crash_at(Some(probe.ops() + m));
                drop(sc.open(&probe));
                for nested in [
                    CrashPolicy::DropAll,
                    CrashPolicy::KeepAll,
                    CrashPolicy::Torn(m),
                ] {
                    let again = reopen_and_check(
                        sc,
                        &probe.crash_image(nested),
                        &format!("{ctx}, then crash in recovery at op {m}, {nested:?}"),
                    );
                    assert_eq!(
                        again, first,
                        "{}: {ctx}: recovery is not idempotent",
                        sc.name
                    );
                }
            }
        }
    }
}

/// Fails one mutating operation at a time (the process keeps going) and checks that each
/// step's result tells the truth, in memory and after reopening.
pub(crate) fn error_injection_test(sc: &Scenario, opts: &CrashOptions) {
    let (states, total_ops) = oracle(sc);
    for n in sample(total_ops, opts.max_points) {
        let fs = sc.prepared_fs();
        let base = fs.ops();
        fs.set_fail_at(Some(base + n));
        fs.set_trace(true);
        let (run, db) = run_steps(sc, &fs, true);
        let Some(db) = db else { continue }; // The open failed: nothing was acknowledged.
        let ctx = format!("failed op {n}/{total_ops} after {} steps", run.acked);
        let expected = &states[run.acked];
        let graph_id = db.catalog().graph_id;
        if db.buffer_manager().check_usable(graph_id).is_ok() {
            assert_eq!(
                &dump(&db),
                expected,
                "{}: {ctx}: memory differs from the results",
                sc.name
            );
        } else {
            // A rollback failed: the handle must refuse everything until a reopen.
            assert!(
                db.query("MATCH (?n) RETURN ?n").is_err(),
                "{}: {ctx}: poisoned handle served a query",
                sc.name
            );
            assert!(
                db.execute("INSERT (Poison :P)").is_err(),
                "{}: {ctx}: poisoned handle wrote",
                sc.name
            );
            assert!(
                db.begin_write().is_err(),
                "{}: {ctx}: poisoned handle began a transaction",
                sc.name
            );
        }
        drop(db);
        // A crash right after: the process (the OS keeps everything written) or the power
        // (nothing unsynced survives). Either way the acknowledged steps must be there.
        for policy in [CrashPolicy::KeepAll, CrashPolicy::DropAll] {
            let got = reopen_and_check(sc, &fs.crash_image(policy), &format!("{ctx}, {policy:?}"));
            assert_eq!(
                &got, expected,
                "{}: {ctx}, {policy:?}: reopen differs from the results",
                sc.name
            );
        }
    }
}

/// The value used to build wide property maps (many keys in the stats pages).
pub(crate) fn wide_props(prefix: &str, n: usize, v: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = write!(s, "{prefix}{i}: {v}");
    }
    s
}

// ---- scenarios ----

const POOL_DEFAULT: usize = 4 << 20;
/// 16 frames: dirty pages are evicted mid-transaction (STEAL).
const POOL_TINY: usize = 16 * crate::storage::page::PAGE_SIZE;

fn small_graph() -> Vec<Step> {
    vec![exec(
        "INSERT (A :P {v: 1, s: \"alpha\"}), (B :P {v: 2}), (C :Q {v: 3}), \
         (A)-[:R {w: 1}]->(B), (B)-[:R]->(C)",
    )]
}

/// Auto-commit updates, an explicit transaction, a rolled-back one, deletes.
fn commit_and_rollback() -> Scenario {
    Scenario {
        name: "commit_and_rollback",
        pool_bytes: POOL_DEFAULT,
        setup: small_graph(),
        steps: vec![
            exec("MATCH (?n :P) SET ?n.v = ?n.v + 10"),
            Step::Tx(vec![
                "INSERT (D :Q {v: 4}), (C)-[:R {w: 2}]->(D)".into(),
                "MATCH (?n :Q) SET ?n.t = \"tx\"".into(),
            ]),
            Step::RolledBack(vec![
                "MATCH (?n) WHERE ?n == A DETACH DELETE ?n".into(),
                "INSERT (Z :Z)".into(),
            ]),
            exec("MATCH (A)-[?e :R]->(B) DELETE ?e"),
            exec("MATCH (?n) WHERE ?n == B DETACH DELETE ?n"),
            exec("INSERT (E :P:Q {v: 5, s: \"a longer string that is stored outside the row\"})"),
        ],
    }
}

/// S5: `flush` saves stats; a wide schema forces stats continuation pages.
fn flush_wide_schema() -> Scenario {
    Scenario {
        name: "flush_wide_schema",
        pool_bytes: POOL_DEFAULT,
        setup: small_graph(),
        steps: vec![
            exec(format!("INSERT (W1 :Wide {{{}}})", wide_props("k", 300, 1))),
            Step::Flush,
            exec(format!(
                "INSERT (W2 :Wide2 {{{}}})",
                wide_props("m", 300, 2)
            )),
            Step::Flush,
        ],
    }
}

/// STEAL: with 16 frames, one statement dirties far more pages than the pool holds.
fn steal_small_pool() -> Scenario {
    let inserts: Vec<String> = (0..300)
        .map(|i| format!("(N{i} :S {{v: {i}, s: \"node {i}\"}})"))
        .collect();
    Scenario {
        name: "steal_small_pool",
        pool_bytes: POOL_TINY,
        setup: vec![exec(format!("INSERT {}", inserts.join(", ")))],
        steps: vec![
            exec("MATCH (?n :S) SET ?n.v = ?n.v * 2"),
            exec("MATCH (?n :S) WHERE ?n.v > 400 DETACH DELETE ?n"),
        ],
    }
}

/// Index registrations rewrite the stats pages; long names force continuation pages.
fn index_registry() -> Scenario {
    let long = |i: usize| format!("index_{i}_{}", "x".repeat(200));
    let mut steps: Vec<Step> = (0..12).map(|i| Step::RegisterIndex(long(i))).collect();
    steps.push(exec("INSERT (F :P {v: 6})"));
    steps.push(Step::UnregisterIndex(long(3)));
    steps.push(Step::UnregisterIndex(long(7)));
    steps.push(Step::RegisterIndex(long(20)));
    Scenario {
        name: "index_registry",
        pool_bytes: POOL_DEFAULT,
        setup: small_graph(),
        steps,
    }
}

/// Text and BM25 indexes kept in sync by updates, a string spanning pages, an index dropped.
fn search_indexes() -> Scenario {
    let docs: Vec<String> = (0..40)
        .map(|i| {
            format!(
                "(D{i} :Doc {{k: {}, body: \"doc {i} apple {} words\"}})",
                i % 3,
                ["pie", "tart", "jam"][i % 3]
            )
        })
        .collect();
    Scenario {
        name: "search_indexes",
        pool_bytes: POOL_DEFAULT,
        setup: vec![exec(format!("INSERT {}", docs.join(", ")))],
        steps: vec![
            exec(r#"CREATE TEXT INDEX "t" WITH { property: "body" }"#),
            exec(r#"CREATE BM25 INDEX "b" WITH { property: "body" }"#),
            exec(r#"MATCH (?n :Doc) WHERE ?n.k == 0 SET ?n.body = "banana bread""#),
            exec(format!(
                r#"INSERT (Big :Doc {{body: "{}"}})"#,
                "long text ".repeat(900)
            )),
            exec(r#"MATCH (?n :Doc) WHERE ?n.k == 2 DETACH DELETE ?n"#),
            exec(r#"DROP TEXT INDEX "t""#),
            exec(r#"INSERT (D99 :Doc {body: "apple pie again"})"#),
        ],
    }
}

#[test]
fn crash_search_indexes() {
    crash_test(&search_indexes(), &CrashOptions::default());
}

#[test]
fn errors_search_indexes() {
    error_injection_test(&search_indexes(), &CrashOptions::default());
}

/// Block-compressed BM25 backend: multi-block terms, in-place block rewrites, emptied-block
/// page reclamation, REINDEX, a rolled-back mutation batch, and a drop.
fn bm25_blocks() -> Scenario {
    let docs: Vec<String> = (0..200)
        .map(|i| {
            format!(
                "(D{i} :Doc {{k: {}, body: \"w{} w{} w{} w{}\"}})",
                i % 4,
                i % 4,
                (i + 1) % 4,
                (i + 2) % 4,
                i % 4
            )
        })
        .collect();
    Scenario {
        name: "bm25_blocks",
        pool_bytes: POOL_DEFAULT,
        setup: vec![exec(format!("INSERT {}", docs.join(", ")))],
        steps: vec![
            exec(r#"CREATE BM25 INDEX "blk" WITH { property: "body", backend: "blocks" }"#),
            exec(r#"MATCH (?n :Doc) WHERE ?n.k == 0 SET ?n.body = "w0 w0 w0 w0 w0 w0 w0 w0""#),
            exec(r#"MATCH (?n :Doc) WHERE ?n.k == 1 DETACH DELETE ?n"#),
            exec(format!(
                r#"INSERT (Big :Doc {{body: "{}"}})"#,
                "w1 w2 ".repeat(300)
            )),
            exec(r#"REINDEX "blk""#),
            Step::RolledBack(vec![
                r#"MATCH (?n :Doc) WHERE ?n.k == 2 SET ?n.body = "w3 only""#.into(),
                r#"MATCH (?n :Doc) WHERE ?n == D199 DETACH DELETE ?n"#.into(),
                r#"INSERT (R1 :Doc {body: "w2 w2 w2"})"#.into(),
            ]),
            exec(r#"INSERT (D999 :Doc {body: "w0 w1 w2 w3"})"#),
            exec(r#"DROP BM25 INDEX "blk""#),
        ],
    }
}

#[test]
fn crash_bm25_blocks() {
    crash_test(&bm25_blocks(), &CrashOptions::default());
}

#[test]
fn errors_bm25_blocks() {
    error_injection_test(&bm25_blocks(), &CrashOptions::default());
}

/// Tensors: new keys (new extents), replacements (slots freed at commit), reuse of
/// committed free slots, a rolled-back transaction, edge tensors.
fn tensors() -> Scenario {
    let t = |x: usize| format!(r#"tensor([{x}.0, 1.0, 2.0])"#);
    let nodes: Vec<String> = (0..12)
        .map(|i| format!("(T{i} :T {{e: {}}})", t(i)))
        .collect();
    Scenario {
        name: "tensors",
        pool_bytes: POOL_DEFAULT,
        setup: vec![exec(format!("INSERT {}", nodes.join(", ")))],
        steps: vec![
            // Free slots (committed free list), then reuse them.
            exec("MATCH (?n :T) WHERE ?n.e == tensor([3.0, 1.0, 2.0]) DETACH DELETE ?n"),
            exec(format!("MATCH (?n :T) WHERE ?n == T4 SET ?n.e = {}", t(40))),
            exec(format!(
                "INSERT (U1 :T {{e: {}}}), (U2 :T {{e: {}}})",
                t(50),
                t(51)
            )),
            // A new key: new extents and directory pages; and an edge tensor.
            exec(
                r#"INSERT (V1 :V {d: tensor([1.0, 2.0], FLOAT64)}), (V1)-[:R {w: tensor([3.0, 4.0], FLOAT64)}]->(T0)"#,
            ),
            Step::RolledBack(vec![
                format!("MATCH (?n :T) WHERE ?n == T5 SET ?n.e = {}", t(55)),
                "MATCH (?n :T) WHERE ?n == T6 DETACH DELETE ?n".into(),
                format!("INSERT (U3 :T {{e: {}}})", t(53)),
            ]),
            Step::Tx(vec![
                format!("MATCH (?n :T) WHERE ?n == T7 SET ?n.e = {}", t(70)),
                format!("MATCH (?n :T) WHERE ?n == T7 SET ?n.e = {}", t(71)),
                "MATCH (?n :T) WHERE ?n == T8 DETACH DELETE ?n".into(),
                format!("INSERT (U4 :T {{e: {}}})", t(54)),
            ]),
            // A second type of `e`: replacing frees a slot in the first type's store. Then back.
            exec("MATCH (?n :T) WHERE ?n == T9 SET ?n.e = tensor([1.0, 2.0])"),
            Step::RolledBack(vec![
                "MATCH (?n :T) WHERE ?n == T10 SET ?n.e = tensor([3.0, 4.0])".into(),
                "INSERT (U5 :T {e: tensor([3.0, 4.0], FLOAT64)})".into(),
            ]),
            Step::Tx(vec![
                format!("MATCH (?n :T) WHERE ?n == T9 SET ?n.e = {}", t(90)),
                "MATCH (?n :T) WHERE ?n == T10 SET ?n.e = tensor([5.0, 6.0])".into(),
                "INSERT (U6 :T {e: tensor([5.0, 6.0], FLOAT64)})".into(),
            ]),
        ],
    }
}

#[test]
fn crash_tensors() {
    crash_test(&tensors(), &CrashOptions::default());
}

#[test]
fn errors_tensors() {
    error_injection_test(&tensors(), &CrashOptions::default());
}

#[test]
fn crash_index_registry() {
    crash_test(&index_registry(), &CrashOptions::default());
}

#[test]
fn crash_commit_and_rollback() {
    crash_test(&commit_and_rollback(), &CrashOptions::default());
}

#[test]
fn crash_flush_wide_schema() {
    crash_test(&flush_wide_schema(), &CrashOptions::default());
}

#[test]
fn crash_steal_small_pool() {
    crash_test(&steal_small_pool(), &CrashOptions::default());
}

#[test]
fn errors_commit_and_rollback() {
    error_injection_test(&commit_and_rollback(), &CrashOptions::default());
}

#[test]
fn errors_flush_wide_schema() {
    error_injection_test(&flush_wide_schema(), &CrashOptions::default());
}

// ---- randomized scenarios ----

/// SplitMix64, for reproducible random scenarios.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

/// A random but valid statement: every one succeeds on any state the others leave.
fn random_statement(rng: &mut Rng, next_name: &mut usize) -> String {
    let label = ["A", "B", "C"][rng.below(3)];
    match rng.below(7) {
        0 | 1 => {
            let n = 1 + rng.below(30);
            let mut parts = Vec::new();
            for _ in 0..n {
                let id = *next_name;
                *next_name += 1;
                let mut props = vec![format!("v: {}", rng.below(10))];
                if rng.chance(50) {
                    let len = if rng.chance(15) {
                        3000
                    } else {
                        1 + rng.below(20)
                    };
                    props.push(format!("s: \"{}\"", "w".repeat(len)));
                }
                if rng.chance(40) {
                    props.push(format!("e: tensor([{}.0, 1.0, 2.0])", rng.below(9)));
                }
                parts.push(format!("(R{id} :{label} {{{}}})", props.join(", ")));
            }
            if n >= 2 && rng.chance(70) {
                let a = *next_name - n;
                let w = rng.below(5);
                parts.push(format!("(R{a})-[:L {{w: {w}}}]->(R{})", a + 1));
            }
            format!("INSERT {}", parts.join(", "))
        }
        2 => format!(
            "MATCH (?n :{label}) WHERE ?n.v == {} SET ?n.v = {}, ?n.k = {}",
            rng.below(10),
            rng.below(10),
            rng.below(4)
        ),
        3 => format!(
            "MATCH (?n :{label}) WHERE ?n.v == {} SET ?n.e = tensor([{}.0, 9.0{}",
            rng.below(10),
            rng.below(9),
            ["])", ", 9.0])", "], FLOAT64)"][rng.below(3)]
        ),
        4 => format!(
            "MATCH (?n :{label}) WHERE ?n.v == {} REMOVE ?n.s",
            rng.below(10)
        ),
        5 => format!(
            "MATCH (?n :{label}) WHERE ?n.v == {} DETACH DELETE ?n",
            rng.below(10)
        ),
        _ => format!(
            "MATCH (?a :{label})-[?e :L]->(?b) WHERE ?e.w == {} DELETE ?e",
            rng.below(5)
        ),
    }
}

fn random_scenario(seed: u64) -> Scenario {
    let mut rng = Rng(seed);
    let mut next_name = 0;
    let setup: Vec<Step> = (0..4)
        .map(|_| exec(random_statement(&mut rng, &mut next_name)))
        .collect();
    let mut steps = Vec::new();
    let mut text_index = false;
    for _ in 0..14 {
        let step = match rng.below(10) {
            0 => Step::Tx(
                (0..2 + rng.below(3))
                    .map(|_| random_statement(&mut rng, &mut next_name))
                    .collect(),
            ),
            1 => Step::RolledBack(
                (0..1 + rng.below(3))
                    .map(|_| random_statement(&mut rng, &mut next_name))
                    .collect(),
            ),
            2 if rng.chance(30) => Step::Flush,
            3 if rng.chance(40) => {
                text_index = !text_index;
                exec(if text_index {
                    r#"CREATE TEXT INDEX "ts" WITH { property: "s" }"#
                } else {
                    r#"DROP TEXT INDEX "ts""#
                })
            }
            _ => exec(random_statement(&mut rng, &mut next_name)),
        };
        steps.push(step);
    }
    Scenario {
        name: "random",
        pool_bytes: if seed % 3 == 2 {
            POOL_TINY
        } else {
            POOL_DEFAULT
        },
        setup,
        steps,
    }
}

/// Seeds to run: `CRASH_SIM_SEEDS=<n>` runs seeds `0..n` (default 2), and
/// `CRASH_SIM_SEED=<s>` runs only seed `s` (to reproduce a failure).
fn seeds() -> Vec<u64> {
    if let Some(s) = std::env::var("CRASH_SIM_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return vec![s];
    }
    let n = std::env::var("CRASH_SIM_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2u64);
    (0..n).collect()
}

#[test]
fn crash_random_scenarios() {
    let opts = CrashOptions {
        max_points: CrashOptions::default().max_points / 2,
        max_nested: 1,
    };
    for seed in seeds() {
        let sc = random_scenario(seed);
        eprintln!("crash_random_scenarios: seed {seed}");
        crash_test(&sc, &opts);
        error_injection_test(&sc, &opts);
    }
}
