import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  initSync,
  tensorF32,
  tensorF64,
  WasmDatabase,
  WasmMemFs,
} from "../dist/direct.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const wasmBytes = readFileSync(
  path.resolve(__dirname, "..", "pkg", "hupaludb_wasm_bg.wasm"),
);
initSync({ module: wasmBytes });

test("direct WASM: CRUD, value types, explain with JS clock, and integrity", () => {
  const mem = new WasmMemFs();
  const db = WasmDatabase.createMemory("/direct_demo", mem, { bufferPoolMb: 4 });
  try {
    const big = 9_007_199_254_740_995n; // > Number.MAX_SAFE_INTEGER
    const dt = new Date("2025-06-15T12:30:00.000Z");
    const vec = tensorF32([1, 0, 0]);
    const vec64 = tensorF64([0.5, 0.5]);

    const summary = db.execute(
      `INSERT
        (a :Item {name: "Alpha", big: $big, created: $dt, emb: $vec, emb64: $vec64, tags: $tags, meta: $meta}),
        (b :Item {name: "Beta", emb: $vec2}),
        (a)-[:LINKS]->(b)`,
      {
        big,
        dt,
        vec,
        vec64,
        tags: ["x", "y"],
        meta: { nested: 42 },
        vec2: tensorF32([0, 1, 0]),
      },
    );
    assert.equal(summary.nodesCreated, 2);
    assert.equal(summary.edgesCreated, 1);

    const res = db.query(
      "MATCH (?a :Item)-[:LINKS]->(?b :Item) RETURN ?a.name, ?a.big, ?a.created, ?a.emb, ?a.tags, ?a.meta, ?b.name",
    );
    assert.equal(res.length, 1);
    const obj = res.toObjects()[0];
    assert.equal(obj["a.name"], "Alpha");
    assert.equal(obj["a.big"], big);
    assert.ok(obj["a.created"] instanceof Date);
    assert.equal(obj["a.created"].toISOString(), "2025-06-15T12:30:00.000Z");
    assert.ok(obj["a.emb"] instanceof Float32Array);
    assert.deepEqual(Array.from(obj["a.emb"]), [1, 0, 0]);
    assert.deepEqual(obj["a.tags"], ["x", "y"]);
    assert.deepEqual(obj["a.meta"], { nested: 42 });
    assert.equal(obj["b.name"], "Beta");
    assert.match(res.toString(), /Alpha/);
    res.free();

    const explain = db.explain("MATCH (?n :Item) RETURN ?n.name", undefined, true);
    assert.equal(explain.analyze, true);
    assert.equal(explain.resultRows, 2);
    assert.ok(explain.totalTimeMs >= 0);
    assert.ok(explain.text.length > 0);

    const stats = db.stats();
    assert.equal(stats.nodeCount, 2);
    assert.equal(stats.edgeCount, 1);
    assert.deepEqual(db.checkIntegrity(), []);
  } finally {
    db.close();
    db.free();
    mem.free();
  }
});

test("direct WASM: SharedArrayBuffer Int32Array cancelFlag interrupts execution", () => {
  const mem = new WasmMemFs();
  const db = WasmDatabase.createMemory("/sab_cancel", mem, { bufferPoolMb: 2 });
  try {
    db.execute('INSERT (a :N {id: 1}), (b :N {id: 2})');

    const sab = new SharedArrayBuffer(4);
    const flag = new Int32Array(sab);
    Atomics.store(flag, 0, 1);

    assert.throws(
      () => db.query("MATCH (?n :N) RETURN ?n.id", undefined, { cancelFlag: flag }),
      (err) => err && err.code === "ERR_HUPALUDB_INTERRUPTED",
    );
  } finally {
    db.close();
    db.free();
    mem.free();
  }
});

test("direct WASM: explicit WriteTransaction commit & rollback", () => {
  const mem = new WasmMemFs();
  const db = WasmDatabase.createMemory("/tx_direct", mem, { bufferPoolMb: 2 });
  try {
    const tx1 = db.beginWrite();
    tx1.execute('INSERT (a :P {v: 1})');
    const inTx = tx1.query("MATCH (?p :P) RETURN ?p.v");
    assert.equal(inTx.length, 1);
    inTx.free();
    tx1.rollback();
    tx1.free();

    const afterRb = db.query("MATCH (?p :P) RETURN ?p.v");
    assert.equal(afterRb.length, 0);
    afterRb.free();

    const tx2 = db.beginWrite();
    tx2.execute('INSERT (b :P {v: 2})');
    tx2.commit();
    tx2.free();

    const afterCommit = db.query("MATCH (?p :P) RETURN ?p.v");
    assert.equal(afterCommit.length, 1);
    assert.equal(afterCommit.at(0).at(0), 2);
    afterCommit.free();
  } finally {
    db.close();
    db.free();
    mem.free();
  }
});

test("direct WASM: importQmMemory imports .qm graph with tensors and passes checkIntegrity", () => {
  const mem = new WasmMemFs();
  const qm = `
a :Person name:"Alice Johnson" emb:tensorFloat("[1.0, 0.0, 0.0]")
b :Person name:"Bob Smith" emb:tensorFloat("[0.0, 1.0, 0.0]")
a->b :KNOWS since:2024
`;
  const summary = WasmDatabase.importQmMemory(qm, "/qm_direct", mem);
  assert.equal(summary.nodeCount, 2);
  assert.equal(summary.edgeCount, 1);
  assert.equal(summary.parsingErrors, 0);
  assert.ok(summary.totalPages > 0);

  const db = WasmDatabase.openMemory("/qm_direct", mem, { bufferPoolMb: 4 });
  try {
    assert.deepEqual(db.checkIntegrity(), []);
    const res = db.query(
      "MATCH (?a :Person)-[?e :KNOWS]->(?b :Person) RETURN ?a.name, ?b.name, ?e.since, ?a.emb",
    );
    assert.equal(res.length, 1);
    const row = res.toObjects()[0];
    assert.equal(row["a.name"], "Alice Johnson");
    assert.equal(row["b.name"], "Bob Smith");
    assert.equal(row["e.since"], 2024);
    assert.deepEqual(Array.from(row["a.emb"]), [1, 0, 0]);
    res.free();
  } finally {
    db.close();
    db.free();
    mem.free();
  }
});
