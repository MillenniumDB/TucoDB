import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { after, before } from "node:test";
import { fileURLToPath } from "node:url";

import {
  importFile,
  importFileAsync,
  importStdin,
  importStdinAsync,
  open,
  tensorF32,
  tensorF64,
} from "../index.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

let tempRoot;
let tensorsDbPath;
let nodeNamesDbPath;

function resolveRustDbBin() {
  const exe = process.platform === "win32" ? "hupaludb.exe" : "hupaludb";
  const binPath = path.join(REPO_ROOT, "target", "debug", exe);
  if (!existsSync(binPath)) {
    execFileSync("cargo", ["build", "--bin", "hupaludb"], {
      cwd: REPO_ROOT,
      stdio: "inherit",
    });
  }
  return binPath;
}

function importDataset(datasetName, outRoot) {
  const qmPath = path.join(REPO_ROOT, "integration_tests", datasetName, "db.qm");
  const dbDir = path.join(outRoot, datasetName);
  execFileSync(resolveRustDbBin(), ["import", qmPath, dbDir], {
    cwd: REPO_ROOT,
    stdio: "ignore",
  });
  return dbDir;
}

before(() => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-node-"));
  tensorsDbPath = importDataset("tensors", tempRoot);
  nodeNamesDbPath = importDataset("node_names", tempRoot);
});

after(() => {
  if (tempRoot) {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

test("open, query, destructure, and print table", () => {
  const db = open(tensorsDbPath, { readOnly: true });
  try {
    assert.equal(db.isClosed, false);
    assert.equal(db.readOnly, true);

    const res = db.query(
      "MATCH (?a :AcademicArticle) WHERE ?a.title == $title RETURN ?a, ?a.title",
      { title: "Vector Graphs" }
    );

    assert.deepEqual(res.columns, ["?a", "?a.title"]);
    assert.equal(res.length, 1);

    const row = res.at(0);
    assert.equal(row.at(0), "art101811");
    assert.equal(row.get("a"), "art101811");
    assert.equal(row.get("?a"), "art101811");
    assert.equal(row.get("a.title"), "Vector Graphs");

    const [nodeName, title] = row;
    assert.equal(nodeName, "art101811");
    assert.equal(title, "Vector Graphs");

    assert.deepEqual(row.toObject(), { a: "art101811", "a.title": "Vector Graphs" });
    assert.deepEqual(res.toObjects({ stripPrefix: false }), [
      { "?a": "art101811", "?a.title": "Vector Graphs" },
    ]);

    const table = res.toString();
    assert.match(table, /art101811/);
    assert.match(table, /Vector Graphs/);
    assert.match(table, /\(1 row\)/);
  } finally {
    db.close();
  }

  assert.equal(db.isClosed, true);
  assert.throws(() => db.query("MATCH (?a :AcademicArticle) RETURN ?a"), /closed/i);
});

test("resolved node name types (string, uint64, UUID, hex bytes)", () => {
  const db = open(nodeNamesDbPath, { readOnly: true });
  try {
    const res = db.query("MATCH (?n) RETURN ?n");
    const values = [...res].map((row) => row.at(0));

    assert.ok(values.some((v) => typeof v === "string" && !v.startsWith("_n") && !UUID_RE.test(v)));
    assert.ok(values.some((v) => typeof v === "string" && v.startsWith("_n")));
    assert.ok(values.some((v) => typeof v === "string" && UUID_RE.test(v)));
    assert.ok(values.some((v) => v instanceof Uint8Array));

    assert.match(res.toString(), /0x/);
  } finally {
    db.close();
  }
});

test("tensor params with Float32Array/Float64Array, roundtrip, and queryAsync", async () => {
  const query =
    "MATCH (?a :AcademicArticle) " +
    "LET ?d = COSINE_DISTANCE($q, ?a.embedding) " +
    "ORDER BY ?d " +
    "RETURN ?a, ?a.title, ?d, ?a.embedding " +
    "LIMIT $k";

  const db = open(tensorsDbPath, { readOnly: true });
  try {
    const q = tensorF32([4, 0, 0, 0, 0, 0, 0, 0]);
    assert.ok(q instanceof Float32Array);

    const res = db.query(query, { q, k: 3 });
    assert.equal(res.length, 3);
    // art15 has a zero-norm embedding -> NULL cosine distance, which sorts first in ASC.
    assert.equal(res.at(0).get("a"), "art15");
    assert.equal(res.at(0).get("d"), null);
    assert.equal(res.at(1).get("a"), "art101811");
    assert.ok(Math.abs(res.at(1).get("d")) < 1e-6);
    assert.equal(res.at(2).get("a"), "art01");

    // Returned embedding is a native Float32Array and round-trips directly into $q
    const emb = res.at(1).get("a.embedding");
    assert.ok(emb instanceof Float32Array);
    assert.deepEqual([...emb], [4, 0, 0, 0, 0, 0, 0, 0]);

    const resAsync = await db.queryAsync(query, { q: emb, k: 3 });
    assert.deepEqual(
      [...resAsync].map((r) => r.get("a")),
      ["art15", "art101811", "art01"]
    );

    // Float64Array parameter for f64 tensor properties (filter out articles without `metrics`)
    const q64 = tensorF64([1, 2, 3, 4]);
    assert.ok(q64 instanceof Float64Array);
    const resF64 = db.query(
      "MATCH (?a :AcademicArticle) WHERE ?a.metrics IS NOT NULL LET ?d = EUCLIDEAN_DISTANCE($q, ?a.metrics) ORDER BY ?d RETURN ?a, ?d LIMIT 2",
      { q: q64 }
    );
    assert.ok(Math.abs(resF64.at(0).get("d")) < 1e-9);
  } finally {
    db.close();
  }
});

test("errors and tensor validation", () => {
  assert.throws(() => open(path.join(tensorsDbPath, "does_not_exist.db")), /ERR_HUPALUDB_IO/);
  assert.throws(() => tensorF32([1.0]), /dimension/i);
  assert.throws(() => tensorF32([1.0, Number.NaN]), /non-finite/i);

  const db = open(tensorsDbPath, { readOnly: true });
  try {
    assert.throws(() => db.query("MATCH ??? INVALID"), /ERR_HUPALUDB_PARSE/);
    assert.throws(
      () => db.query("MATCH (?a :AcademicArticle) WHERE ?a.title == $missing RETURN ?a"),
      /ERR_HUPALUDB_PARAMETER/
    );
    assert.throws(
      () =>
        db.query("MATCH (?a :AcademicArticle) RETURN $bad LIMIT 1", {
          bad: new Int32Array([1, 2, 3]),
        }),
      /Unsupported TypedArray/i
    );
    assert.throws(
      () =>
        db.query("MATCH (?a :AcademicArticle) RETURN $big LIMIT 1", {
          big: 1n << 80n,
        }),
      /64-bit integer range/i
    );
    assert.throws(
      () =>
        db.query("MATCH (?a :AcademicArticle) RETURN $dt LIMIT 1", {
          dt: new Date(Number.NaN),
        }),
      /Invalid Date/i
    );
  } finally {
    db.close();
  }
});

test("parameter conversions for BigInt, Date, Array, and nested Object", () => {
  const db = open(tensorsDbPath, { readOnly: true });
  try {
    const big = 9_007_199_254_740_993n; // > Number.MAX_SAFE_INTEGER, fits in i64
    const dt = new Date("2025-03-14T15:09:26.535Z");
    const arr = [1, "two", true, null, [3.5]];
    const obj = { nested: { flag: false, count: 42n } };

    const res = db.query(
      "MATCH (?a :AcademicArticle) RETURN $big, $dt, $arr, $obj LIMIT 1",
      { big, dt, arr, obj }
    );
    assert.equal(res.length, 1);

    const row = res.at(0);
    assert.equal(row.at(0), big);
    const outDate = row.at(1);
    assert.ok(outDate instanceof Date);
    assert.equal(outDate.getTime(), dt.getTime());
    assert.deepEqual(row.at(2), arr);
    assert.deepEqual(row.at(3), { nested: { flag: false, count: 42 } });
  } finally {
    db.close();
  }
});

test("importFile, importFileAsync, importStdin, and importStdinAsync", async () => {
  const qmData =
    'N1 :Person name:"Alice" age:30\n' +
    'N2 :Person name:"Bob" age:45\n' +
    "N_bad :Place name:UnquotedBad\n" +
    "N1 -> N2 :Knows since:2024\n";

  const qmPath = path.join(tempRoot, "sample.qm");
  writeFileSync(qmPath, qmData, "utf8");

  // 1. Sync importFile
  const syncDir = path.join(tempRoot, "js_import_sync");
  const s1 = importFile(qmPath, syncDir);
  assert.equal(s1.nodeCount, 3);
  assert.equal(s1.edgeCount, 1);
  assert.equal(s1.parsingErrors, 1);
  assert.ok(s1.errorMessages[0].startsWith("Line 3: "));
  assert.ok(s1.totalSecs >= 0);

  // 2. Async importFileAsync
  const asyncDir = path.join(tempRoot, "js_import_async");
  const s2 = await importFileAsync(qmPath, asyncDir);
  assert.equal(s2.nodeCount, 3);
  assert.equal(s2.edgeCount, 1);
  assert.equal(s2.parsingErrors, 1);

  for (const dir of [syncDir, asyncDir]) {
    const db = open(dir, { readOnly: true });
    try {
      const res = db.query(
        "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name AS ?a, ?b.name AS ?b"
      );
      assert.deepEqual(res.toObjects(), [{ a: "Alice", b: "Bob" }]);
    } finally {
      db.close();
    }
  }

  // 3. Streaming stdin imports (importStdin, importStdinAsync, and importFile("-", ...))
  const entryUrl = new URL("../index.mjs", import.meta.url).href;
  const cases = [
    ["stdin_sync", `const s = m.importStdin(process.argv[1]);`],
    ["stdin_async", `const s = await m.importStdinAsync(process.argv[1]);`],
    ["stdin_dash", `const s = m.importFile("-", process.argv[1]);`],
  ];
  for (const [label, call] of cases) {
    const outDir = path.join(tempRoot, `js_${label}`);
    const code = `const m = await import(${JSON.stringify(entryUrl)}); ${call} console.log(JSON.stringify(s));`;
    const child = spawnSync(process.execPath, ["--input-type=module", "-e", code, outDir], {
      input: qmData,
      encoding: "utf8",
    });
    assert.equal(child.status, 0, `${label} failed:\n${child.stderr}`);
    assert.match(child.stderr, /Warning: line 3:/);
    const summary = JSON.parse(child.stdout);
    assert.equal(summary.nodeCount, 3);
    assert.equal(summary.edgeCount, 1);
    assert.equal(summary.parsingErrors, 1);

    const db = open(outDir, { readOnly: true });
    try {
      const res = db.query(
        "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name AS ?a, ?b.name AS ?b"
      );
      assert.deepEqual(res.toObjects(), [{ a: "Alice", b: "Bob" }]);
    } finally {
      db.close();
    }
  }

  // Ensure both functions are referenced directly in-module as well
  assert.equal(typeof importStdin, "function");
  assert.equal(typeof importStdinAsync, "function");
});
