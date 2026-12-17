// Compile-only test exercising the public API surface (checked by `npm run typecheck`).
import {
  connect,
  QueryResult,
  RemoteBatchTx,
  RemoteDatabase,
  Row,
  RowStream,
  Tensor,
  type MutationSummary,
  type Params,
  type QueryValue,
  type SchemaSummary,
} from "../src/index.js";

const db: RemoteDatabase = connect("http://127.0.0.1:7687", {
  database: "default",
  authToken: "token",
  timeoutMs: 30_000,
});

const params: Params = {
  i: 1,
  big: 9007199254740999n,
  f: 1.5,
  s: "x",
  b: true,
  n: null,
  date: new Date(),
  tensor: new Tensor([1, 2, 3]),
  f32: new Float32Array([1, 2]),
  f64: new Float64Array([1, 2]),
  list: [1, "two", null],
  dict: { a: 1, b: "two" },
};

async function exercise(): Promise<void> {
  const res: QueryResult = await db.query("MATCH (?p) RETURN ?p", params);
  const row: Row = res.at(0);
  const value: QueryValue = row.get("p");
  const obj: Record<string, QueryValue> = row.toObject({ stripPrefix: true });
  const objs: Record<string, QueryValue>[] = res.toObjects();
  const table: string = res.toString();
  void value;
  void obj;
  void objs;
  void table;

  const stream: RowStream = db.queryStream("MATCH (?p) RETURN ?p", params, { batchSize: 16 });
  for await (const r of stream) {
    void r.values();
  }
  const collected: QueryResult = await stream.collectAsync();
  void collected;

  const summary: MutationSummary = await db.execute("INSERT (N1 :Person)", params);
  void summary.isEmpty;

  const tx: RemoteBatchTx = db.batchTx();
  tx.execute("INSERT (N2 :Person)");
  tx.query("MATCH (?p) RETURN ?p");
  await tx.commit();
  void tx.isActive;

  await db.transaction(async (t) => {
    t.execute("INSERT (N3 :Person)");
  });

  const schema: SchemaSummary = await db.schema();
  void schema.labels;
  void (await db.stats());
  void (await db.explain("MATCH (?p) RETURN ?p", undefined, { analyze: true }));
  void (await db.checkIntegrity());
  void (await db.listDatabases());
  void (await db.downloadSnapshot());
  const snap: Uint8Array = await db.downloadSnapshot("g");
  await db.uploadSnapshot("restored", snap);
  void (await db.mintToken("ro", "read-only", ["g"]));
  void (await db.listTokens());
  await db.revokeToken("id");

  const t: Tensor = new Tensor([1, 2, 3], "FLOAT32");
  const typed: Float32Array | Float64Array = t.toTypedArray();
  void typed;
  void t.dim;
  void t.dtype;

  db.close();
}

void exercise;