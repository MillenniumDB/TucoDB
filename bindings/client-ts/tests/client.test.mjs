import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { after, before } from "node:test";
import { fileURLToPath } from "node:url";

import {
  ConnectionError,
  DatabaseError,
  ParameterError,
  ParseError,
  PermissionError,
  QueryCancelledError,
  Tensor,
  connect,
} from "../dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const ADMIN_TOKEN = "test-admin-token";

const QM = `N1 :Person name:"Ada" age:36 price:decimal("123.45") born:date("1815-12-10") big:9007199254740999 emb:tensor([1.0, 0.5, -0.25]) emb64:tensor([2.0, 4.0], FLOAT64)
N2 :Person name:"Alan" age:41 price:decimal("19.99") born:date("1912-06-23") big:42 emb:tensor([0.0, 1.0, 0.0])
0xCAFE :HexNode tag:"hex"
123e4567-e89b-12d3-a456-426614174000 :UuidNode tag:"uuid"
_n7 :UintNode tag:"uint"
N1 -> N2 :KNOWS since:2020
N1 -> 0xCAFE :LINK
N2 -> 123e4567-e89b-12d3-a456-426614174000 :LINK
`;

function tucodbBin() {
  if (process.env.TUCODB_BIN) return process.env.TUCODB_BIN;
  if (process.env.TUCODB_SERVER_BIN) return process.env.TUCODB_SERVER_BIN;
  const name = process.platform === "win32" ? "tucodb.exe" : "tucodb";
  return path.join(REPO_ROOT, "target", "debug", name);
}

let tempRoot;
let proc;
let url;
let admin;

function spawnServer(dataDir) {
  return new Promise((resolve, reject) => {
    const child = spawn(tucodbBin(), [
      "serve",
      "--data-dir",
      dataDir,
      "--port",
      "0",
      "--admin-token",
      ADMIN_TOKEN,
    ]);
    let line = "";
    const onData = (chunk) => {
      line += chunk.toString();
      const nl = line.indexOf("\n");
      if (nl >= 0) {
        const first = line.slice(0, nl);
        child.stdout.off("data", onData);
        const tok = first.split(/\s+/).find((t) => t.startsWith("http://"));
        if (tok) resolve({ child, url: tok });
        else reject(new Error(`no URL in banner: ${first}`));
      }
    };
    child.stdout.on("data", onData);
    child.on("error", reject);
    child.on("exit", (code) => reject(new Error(`server exited early (${code}): ${line}`)));
  });
}

before(async () => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "tucodb-ts-"));
  const dataDir = path.join(tempRoot, "data");
  const spawned = await spawnServer(dataDir);
  proc = spawned.child;
  url = spawned.url;
  admin = connect(url, { authToken: ADMIN_TOKEN });
  await admin.ready();
  await admin.importQm("g", new TextEncoder().encode(QM));
});

after(async () => {
  if (admin) admin.close();
  if (proc) {
    proc.kill("SIGTERM");
    await new Promise((r) => proc.once("exit", r));
  }
  if (tempRoot) rmSync(tempRoot, { recursive: true, force: true });
});

function db(database = "g") {
  return connect(url, { database, authToken: ADMIN_TOKEN });
}

test("health, protocol negotiation, and metadata", async () => {
  const client = db();
  await client.ready();
  assert.equal(client.readOnly, false);
  assert.ok(client.serverVersion.length > 0);
  assert.ok(client.url.startsWith("http://127.0.0.1:"));
  client.close();
});

test("query decodes typed values (bigint, decimal, date, tensors)", async () => {
  const client = db();
  const res = await client.query(
    "MATCH (?p :Person) WHERE ?p.name == $name RETURN ?p, ?p.name, ?p.price, ?p.born, ?p.big, ?p.emb, ?p.emb64",
    { name: "Ada" },
  );
  assert.equal(res.length, 1);
  const row = res.at(0);
  assert.equal(row.get("p"), "N1");
  assert.equal(row.get("p.name"), "Ada");
  assert.equal(row.get("p.price"), "123.45");
  assert.equal(row.get("p.born"), "1815-12-10");
  assert.equal(row.get("p.big"), 9007199254740999n);
  const emb = row.get("p.emb");
  assert.ok(emb instanceof Tensor);
  assert.equal(emb.dtype, "FLOAT32");
  assert.deepEqual(emb.toArray(), [1.0, 0.5, -0.25]);
  const emb64 = row.get("p.emb64");
  assert.equal(emb64.dtype, "FLOAT64");
  assert.deepEqual(emb64.toArray(), [2.0, 4.0]);
  assert.deepEqual(row.toObject(), {
    p: "N1",
    "p.name": "Ada",
    "p.price": "123.45",
    "p.born": "1815-12-10",
    "p.big": 9007199254740999n,
    "p.emb": emb,
    "p.emb64": emb64,
  });
  client.close();
});

test("node name forms (hex bytes, uuid string, uint64)", async () => {
  const client = db();
  const hex = await client.query("MATCH (?n :HexNode) RETURN ?n");
  assert.deepEqual(hex.at(0).get("n"), new Uint8Array([0xca, 0xfe]));
  const uuid = await client.query("MATCH (?n :UuidNode) RETURN ?n");
  assert.equal(uuid.at(0).get("n"), "123e4567-e89b-12d3-a456-426614174000");
  const uint = await client.query("MATCH (?n :UintNode) RETURN ?n");
  assert.equal(uint.at(0).get("n"), "_n7");
  client.close();
});

test("path results render as a formatted string", async () => {
  const client = db();
  const res = await client.query(
    "MATCH (?a :Person)=[ANY SHORTEST ?p :LINK+]=>(?b) RETURN ?p",
  );
  const paths = res.rows().map((r) => r.get("p")).sort();
  assert.ok(paths.includes("(N1)-[:LINK]->(0xCAFE)"));
  client.close();
});

test("rich parameter round-trip (tensor, decimal, date, bigint, dict with $t)", async () => {
  const client = db();
  const params = {
    e32: new Tensor([1.0, 0.5, -0.25]),
    e64: new Float64Array([2.0, 4.0]),
    dec: "123.45",
    dt: new Date("2026-01-01T00:00:00Z"),
    big: 9007199254740999n,
    meta: { $t: "not_a_tag", ok: true },
  };
  await client.execute(
    "INSERT (Z1 :Rich {emb32: $e32, emb64: $e64, price: $dec, born: $dt, big: $big, meta: $meta})",
    params,
  );
  const row = (
    await client.query("MATCH (?z :Rich) RETURN ?z.emb32, ?z.emb64, ?z.big, ?z.meta")
  ).at(0);
  assert.deepEqual(row.get("z.emb32").toArray(), [1.0, 0.5, -0.25]);
  assert.deepEqual(row.get("z.emb64").toArray(), [2.0, 4.0]);
  assert.equal(row.get("z.big"), 9007199254740999n);
  assert.deepEqual(row.get("z.meta"), { $t: "not_a_tag", ok: true });
  await client.execute("MATCH (?z :Rich) DELETE ?z");
  client.close();
});

test("streaming iteration, columns, and collectAsync", async () => {
  const client = db();
  const stream = client.queryStream("MATCH (?p :Person) RETURN ?p.name, ?p.age", undefined, {
    batchSize: 1,
  });
  await stream.ready();
  assert.deepEqual(stream.columns, ["?p.name", "?p.age"]);
  const names = [];
  for await (const row of stream) {
    names.push(row.get("p.name"));
  }
  assert.deepEqual(names.sort(), ["Ada", "Alan"]);
  assert.equal(stream.isClosed, true);

  const collected = await client
    .queryStream("MATCH (?p :Person) RETURN ?p.name")
    .collectAsync();
  assert.equal(collected.length, 2);
  client.close();
});

test("AbortSignal cancels a stream and releases the server read permit", async () => {
  const big = "cancelg";
  const qm = Array.from({ length: 3000 }, (_, i) => `N${i} :Item idx:${i}`).join("\n");
  await admin.importQm(big, new TextEncoder().encode(qm));
  const client = db(big);
  const controller = new AbortController();
  const stream = client.queryStream("MATCH (?i :Item) RETURN ?i.idx", undefined, {
    signal: controller.signal,
    batchSize: 1,
  });
  await stream.ready();
  await stream.nextAsync();
  controller.abort();
  await assert.rejects(() => stream.nextAsync(), QueryCancelledError);
  assert.equal(stream.isCancelled, true);
  // A write must succeed once the read permit is released.
  await client.execute("INSERT (Z :Item {idx: -1})");
  client.close();
});

test("execute summary and stats", async () => {
  const client = db();
  const summary = await client.execute(
    'INSERT (X1 :Tmp {name: "x"}), (X2 :Tmp {name: "y"}), (X1)-[:E]->(X2)',
  );
  assert.equal(summary.nodesCreated, 2);
  assert.equal(summary.edgesCreated, 1);
  assert.equal(summary.isEmpty, false);
  const stats = await client.stats();
  assert.ok(stats.nodeCount >= 2);
  await client.execute("MATCH (?t :Tmp) DETACH DELETE ?t");
  client.close();
});

test("batch transaction commit and rollback", async () => {
  const client = db();
  await client.transaction(async (tx) => {
    tx.execute('INSERT (B1 :Batch {name: "a"})');
    tx.execute('INSERT (B2 :Batch {name: "b"})');
    tx.query("MATCH (?b :Batch) RETURN ?b.name");
  });
  assert.equal((await client.query("MATCH (?b :Batch) RETURN ?b")).length, 2);

  await assert.rejects(
    () =>
      client.transaction(async (tx) => {
        tx.execute('INSERT (R1 :Rollback {name: "a"})');
        throw new Error("boom");
      }),
    /boom/,
  );
  assert.equal((await client.query("MATCH (?r :Rollback) RETURN ?r")).length, 0);
  await client.execute("MATCH (?b :Batch) DELETE ?b");
  client.close();
});

test("explain, flush, integrity, and schema", async () => {
  const client = db();
  const report = await client.explain("MATCH (?p :Person) RETURN ?p.name");
  assert.ok(report.text.length > 0);
  assert.equal(report.analyze, false);
  const analyzed = await client.explain("MATCH (?p :Person) RETURN ?p.name", undefined, {
    analyze: true,
  });
  assert.equal(analyzed.analyze, true);
  await client.flush();
  assert.deepEqual(await client.checkIntegrity(), []);
  const schema = await client.schema();
  assert.ok(schema.labels.some((l) => l.name === "Person"));
  client.close();
});

test("error mapping onto the exception hierarchy", async () => {
  const client = db();
  await assert.rejects(() => client.query("MATCH (?p :Person) RETURN"), ParseError);
  await assert.rejects(
    () => client.query("MATCH (?p :Person) WHERE ?p.age >= $min RETURN ?p", {}),
    ParameterError,
  );
  client.close();

  const missing = db("does_not_exist");
  await assert.rejects(() => missing.query("MATCH (?p) RETURN ?p"), DatabaseError);
  missing.close();

  const refused = connect("http://127.0.0.1:1", { timeoutMs: 500 });
  await assert.rejects(() => refused.ready(), ConnectionError);
  refused.close();
});

test("admin: list/create/delete databases", async () => {
  const names = (await admin.listDatabases()).map((d) => d.name);
  assert.ok(names.includes("g"));
  await admin.createDatabase("tempdb");
  assert.ok((await admin.listDatabases()).some((d) => d.name === "tempdb"));
  await admin.deleteDatabase("tempdb");
  assert.ok(!(await admin.listDatabases()).some((d) => d.name === "tempdb"));
});

test("admin: nested namespaces and compressed .qm.gz import", async () => {
  const { gzipSync } = await import("node:zlib");
  await admin.createNamespace("org/team");
  const qm = 'A :Person name:"Ada"\nB :Person name:"Alan"\nA -> B :KNOWS\n';
  const gz = new Uint8Array(gzipSync(Buffer.from(qm, "utf8")));
  const res = await admin.importQm("people_gz", gz, { namespace: "org/team" });
  assert.equal(res.name, "org/team/people_gz");
  assert.equal(res.namespace, "org/team");

  const nss = await admin.listNamespaces();
  assert.ok(nss.some((n) => n.name === "org/team" && n.graphCount === 2 && n.directGraphCount === 2));
  const filtered = await admin.listDatabases({ namespace: "org/team" });
  assert.deepEqual(
    filtered.map((d) => d.name),
    ["org/team/default", "org/team/people_gz"],
  );

  const nested = connect(url, { namespace: "org/team", database: "people_gz", authToken: ADMIN_TOKEN });
  const qr = await nested.query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name");
  assert.deepEqual(qr.toObjects(), [{ "a.name": "Ada", "b.name": "Alan" }]);
  nested.close();

  const deleted = await admin.deleteNamespace("org", { force: true });
  assert.equal(deleted, 3);
});

test("scoped tokens: read-only enforcement and revocation", async () => {
  const minted = await admin.mintToken("ro", "read-only", ["g"]);
  assert.ok((await admin.listTokens()).some((t) => t.id === minted.id));
  const ro = connect(url, { database: "g", authToken: minted.token });
  assert.ok((await ro.query("MATCH (?p :Person) RETURN ?p")).length >= 1);
  await assert.rejects(() => ro.execute('INSERT (Q :Denied {name: "q"})'), PermissionError);
  ro.close();
  await admin.revokeToken(minted.id);
  const revoked = connect(url, { database: "g", authToken: minted.token });
  await assert.rejects(() => revoked.query("MATCH (?p :Person) RETURN ?p"), PermissionError);
  revoked.close();
});

test("snapshot download/upload round-trip", async () => {
  const data = await admin.downloadSnapshot("g");
  assert.ok(data.byteLength > 8);
  // Raw graph.db magic header (no .tar wrapper)
  assert.deepEqual(Array.from(data.slice(0, 8)), [0x10, 0x0d, 0xec, 0xad, 0xe5, 0xdb, 0xeb, 0xdd]);
  await admin.uploadSnapshot("restored", data);
  const restored = db("restored");
  assert.equal((await restored.query("MATCH (?p :Person) RETURN ?p.name")).length, 2);
  restored.close();
  await admin.deleteDatabase("restored");
});

test("exportQm round-trip", async () => {
  const qm = await admin.exportQm("g");
  assert.ok(qm.includes("Ada") && qm.includes("Alan"));
  await admin.importQm("qm_copy", new TextEncoder().encode(qm));
  const copy = db("qm_copy");
  assert.equal((await copy.query("MATCH (?p :Person) RETURN ?p.name")).length, 2);
  copy.close();
  await admin.deleteDatabase("qm_copy");
});