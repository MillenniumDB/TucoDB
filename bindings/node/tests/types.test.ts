import {
  CancelToken,
  Database,
  create,
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  openOrCreate,
  Tensor,
  type AbortSignalLike,
  type DatabaseStats,
  type ExplainReport,
  type ImportSummary,
  type MutationSummary,
  type QueryResult,
  type Row,
  type RowStream,
  type WriteTransaction,
} from "../index.js";

// Compile-time TypeScript API check (run with `npm run typecheck`)
async function _typecheckExample(
  dbPath: string,
  qmPath: string,
  signal: AbortSignalLike,
): Promise<void> {
  const s1: ImportSummary = importFile(qmPath, dbPath);
  const s2: ImportSummary = importStdin(dbPath, { memLimitTuples: 1_000_000 });
  const p1: Promise<ImportSummary> = importFileAsync(qmPath, dbPath);
  const p2: Promise<ImportSummary> = importStdinAsync(dbPath);
  void s1.nodeCount;
  void s2.totalSecs;
  void p1;
  void p2;

  const created: Database = create(dbPath, { bufferPoolMb: 32 });
  const tok = new CancelToken();
  const m1: MutationSummary = created.execute(
    "INSERT (N1 :Person {name: $name})",
    { name: "Ada" },
    { timeoutMs: 5000, cancelToken: tok },
  );
  const m2: MutationSummary = await created.executeAsync(
    "MATCH (?p :Person) SET ?p.active = true",
    undefined,
    { signal },
  );
  void m1.nodesCreated;
  void m2.propertiesSet;

  const txCount: number = created.transaction((tx: WriteTransaction) => {
    tx.execute('INSERT (N2 :Person {name: "Alan"})');
    return tx.query("MATCH (?p :Person) RETURN ?p").length;
  });
  void txCount;

  using stream: RowStream = created.queryStream("MATCH (?p :Person) RETURN ?p", undefined, {
    signal,
    timeoutMs: 2000,
  });
  for (const r of stream) {
    void r.toObject();
    break;
  }
  for await (const r of created.queryStream("MATCH (?p :Person) RETURN ?p")) {
    void r.at(0);
    break;
  }

  const stats: DatabaseStats = created.stats();
  const plan: ExplainReport = created.explain("MATCH (?p :Person) RETURN ?p", undefined, {
    analyze: true,
  });
  const asyncPlan: ExplainReport = await created.explainAsync("MATCH (?p :Person) RETURN ?p");
  void stats.nodeCount;
  void plan.text;
  void asyncPlan.totalTimeMs;
  created.flush();
  created.close();

  using db2 = openOrCreate(dbPath);
  void db2.stats();

  using db = open(dbPath, { readOnly: true, bufferPoolMb: 64 });
  const q = new Tensor([4, 0, 0, 0, 0, 0, 0, 0]);
  const q64 = new Tensor([1, 2, 3, 4], "FLOAT64");
  const own: Tensor = new Tensor(new Float64Array([1, 2]));
  const typed: Float32Array | Float64Array = own.toTypedArray();
  const numbers: number[] = [...own, ...own.toArray()];
  void typed;
  void numbers;
  void db.query("RETURN $v AS ?v", { v: new Float32Array([1, 2]) });

  const res: QueryResult = db.query(
    "MATCH (?a :AcademicArticle) LET ?d = COSINE_DISTANCE($q, ?a.embedding) ORDER BY ?d RETURN ?a, ?a.title, ?d LIMIT $k",
    { q, k: 4 },
    { timeoutMs: 1000 },
  );

  for (const row of res) {
    const r: Row = row;
    const [node, title] = r;
    void node;
    void title;
    void r.get("a");
    void r.toObject({ stripPrefix: true });
  }

  void db.queryAsync("MATCH (?a :AcademicArticle) RETURN ?a", { q64 }, { signal });
  void res.toString();
}

void _typecheckExample;
