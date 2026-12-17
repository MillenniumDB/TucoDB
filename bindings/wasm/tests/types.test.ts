import {
  CancelToken,
  create,
  createClient,
  Database,
  GraphEdge,
  GraphNode,
  GraphPath,
  HupaluClient,
  HupaluError,
  importQm,
  importQmAndOpen,
  open,
  openFromBundle,
  openFromBytes,
  openOrCreate,
  QueryResult,
  Row,
  Tensor,
  type AsyncRowStream,
  type DatabaseStats,
  type ExplainReport,
  type GraphBundle,
  type ImportQmOptions,
  type ImportSummary,
  type MutationSummary,
  type QueryValue,
  type RunResult,
  type WriteTransaction,
} from "../dist/index.js";

async function _typecheckDemo(): Promise<void> {
  const client: HupaluClient = await createClient({
    opfsPoolDir: "demo",
    opfsPoolCapacity: 16,
  });

  const db: Database = await client.openOrCreate("/demo", {
    storage: "opfs",
    bufferPoolMb: 8,
  });

  const v32: Tensor = new Tensor([1, 2, 3]);
  const v64: Tensor = new Tensor([1, 2, 3], "FLOAT64");

  const mut: MutationSummary = await db.execute("INSERT (a :N {v: $v32, w: $v64})", {
    v32,
    v64,
  });
  void mut.nodesCreated;

  const token = new CancelToken();
  const ac = new AbortController();
  const res: QueryResult = await db.query(
    "MATCH (?n :N) RETURN ?n.v",
    undefined,
    { timeoutMs: 2000, signal: ac.signal, cancelToken: token },
  );
  const row: Row = res.at(0);
  const cell: QueryValue = row.get("?n.v");
  if (cell instanceof GraphNode) void (await db.query("RETURN $n", { n: cell }));
  if (cell instanceof GraphEdge) void (await db.query("RETURN LABELS($e)", { e: cell }));
  if (cell instanceof GraphPath) void cell.steps.map((s) => [s.from.name, s.label, s.edge.id]);
  // @ts-expect-error A node is not an edge.
  const _edge: GraphEdge = new GraphNode(1, "a");
  void _edge;

  const stream: AsyncRowStream = await db.queryStream("MATCH (?n :N) RETURN ?n.v", undefined, {
    batchSize: 128,
  });
  for await (const r of stream) {
    void r.toObject({ stripPrefix: true });
  }

  const ran: RunResult = await db.run("MATCH (?n :N) RETURN ?n", {}, { batchSize: 10 });
  if (ran.kind === "rows") void (await ran.collect()).rows();
  else if (ran.kind === "update") void ran.summary.nodesCreated;
  else void ran.report.text;

  const tx: WriteTransaction = await db.beginWrite();
  await tx.commit();

  const stats: DatabaseStats = await db.stats();
  const explain: ExplainReport = await db.explain("MATCH (?n :N) RETURN ?n", undefined, {
    analyze: true,
  });
  const bundle: GraphBundle = await db.exportBundle();
  void [stats, explain, bundle];

  await db.close();
  await client.close();

  // Top-level convenience helpers
  const _d1: Promise<Database> = open("/a");
  const _d2: Promise<Database> = create("/b");
  const _d3: Promise<Database> = openOrCreate("/c");
  const _d4: Promise<Database> = openFromBytes("/d.db", new Uint8Array());
  const _d5: Promise<Database> = openFromBundle("/e", {});
  const _impOpts: ImportQmOptions = { storage: "memory", bufferPoolMb: 4 };
  const _impSum: Promise<ImportSummary> = importQm("a :N\n", "/f", _impOpts);
  const _impOpen: Promise<{ db: Database; summary: ImportSummary }> = importQmAndOpen(
    "a :N\n",
    "/g",
    _impOpts,
  );
  const _err: HupaluError = new HupaluError("ERR_HUPALUDB", "test");
  void [_d1, _d2, _d3, _d4, _d5, _impSum, _impOpen, _err];
}

void _typecheckDemo;
