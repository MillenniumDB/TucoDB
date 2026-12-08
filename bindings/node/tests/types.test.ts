import {
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  tensorF32,
  tensorF64,
  type ImportSummary,
  type QueryResult,
  type Row,
} from "../index.mjs";

// Compile-time TypeScript API check (run with `npm run typecheck`)
function _typecheckExample(dbPath: string, qmPath: string): void {
  const s1: ImportSummary = importFile(qmPath, dbPath);
  const s2: ImportSummary = importStdin(dbPath, { memLimitTuples: 1_000_000 });
  const p1: Promise<ImportSummary> = importFileAsync(qmPath, dbPath);
  const p2: Promise<ImportSummary> = importStdinAsync(dbPath);
  void s1.nodeCount;
  void s2.totalSecs;
  void p1;
  void p2;

  using db = open(dbPath, { readOnly: true, bufferPoolMb: 64 });
  const q: Float32Array = tensorF32([4, 0, 0, 0, 0, 0, 0, 0]);
  const q64: Float64Array = tensorF64([1, 2, 3, 4]);

  const res: QueryResult = db.query(
    "MATCH (?a :AcademicArticle) LET ?d = COSINE_DISTANCE($q, ?a.embedding) ORDER BY ?d RETURN ?a, ?a.title, ?d LIMIT $k",
    { q, k: 4 },
  );

  for (const row of res) {
    const r: Row = row;
    const [node, title] = r;
    void node;
    void title;
    void r.get("a");
    void r.toObject({ stripPrefix: true });
  }

  void db.queryAsync("MATCH (?a :AcademicArticle) RETURN ?a", { q64 });
  console.log(res.toString());
}

void _typecheckExample;
