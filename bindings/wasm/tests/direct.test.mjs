import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { inspect } from "node:util";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  GraphEdge,
  GraphNode,
  GraphPath,
  initSync,
  Tensor,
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
    const vec = new Tensor([1, 0, 0]);
    const vec64 = new Tensor([0.5, 0.5], "FLOAT64");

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
        vec2: new Tensor([0, 1, 0]),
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
    assert.ok(obj["a.emb"] instanceof Tensor);
    assert.equal(obj["a.emb"].dtype, "FLOAT32");
    assert.deepEqual(obj["a.emb"].toArray(), [1, 0, 0]);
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
a :Person name:"Alice Johnson" emb:tensor([1.0, 0.0, 0.0])
b :Person name:"Bob Smith" emb:tensor([0.0, 1.0, 0.0])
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

test("Tensor: construction, conversion, text and errors", () => {
  const t = new Tensor([0.1, -0.0, 3]);
  assert.equal(t.dtype, "FLOAT32");
  assert.equal(t.dim, 3);
  assert.deepEqual(t.toTypedArray(), Float32Array.from([0.1, 0, 3]));
  assert.equal(t.toString(), "tensor([0.1, 0.0, 3.0], FLOAT32)");
  assert.equal(JSON.stringify(new Tensor([1, 2], "double")), "[1,2]");
  assert.deepEqual([...new Tensor(new Float64Array([1.5, 2]))], [1.5, 2]);
  assert.equal(new Tensor(new Tensor([1, 2], "F64")).dtype, "FLOAT64");

  const source = new Float32Array([1, 2]);
  const copy = new Tensor(source);
  source[0] = 9;
  copy.toTypedArray()[1] = 9;
  assert.deepEqual(copy.toArray(), [1, 2]);

  assert.equal(
    inspect(new Tensor(Array(768).fill(0.5))),
    "Tensor([0.5, 0.5, 0.5, ...], FLOAT32) (768 values)",
  );

  for (const [args, message] of [
    [[[1]], /dimension 1 is out of supported range \[2\.\.=65536\]/],
    [[[1, NaN]], /index 1 is not finite/],
    [[[1, 1e300]], /index 1 is not finite/],
    [[[1, "2"]], /index 1 is not a number/],
    [[[1, 2], "INT8"], /Unknown tensor datatype 'INT8'/],
    [[new Float64Array([1, 2]), "FLOAT32"], /already FLOAT64/],
    [[new Int8Array([1, 2])], /Unsupported TypedArray/],
    [["[1, 2]"], /needs an array of numbers/],
  ]) {
    assert.throws(() => new Tensor(...args), message);
  }
});

test("Tensor: the text matches the engine's STR and literal", () => {
  const db = WasmDatabase.createMemory("/tensor_text", new WasmMemFs(), undefined);
  try {
    const numbers = [0.1, 1 / 3, 1e-4, 9.9e-5, 1.5e-7, 123456.789, 16777216, 1e15, 1e16, 2.5e20, -1e-30];
    for (const dtype of ["FLOAT32", "FLOAT64"]) {
      const t = new Tensor(numbers, dtype);
      const row = db.query(`RETURN ${t} AS ?lit, STR($t) AS ?str`, { t }).toObjects()[0];
      assert.deepEqual(row.lit.toTypedArray(), t.toTypedArray());
      assert.equal(`tensor(${row.str}, ${dtype})`, t.toString());
    }
  } finally {
    db.close();
  }
});

test("Tensor: 768 dimensions, distances and raw rows", () => {
  const db = WasmDatabase.createMemory("/tensor_768", new WasmMemFs(), undefined);
  try {
    // More than the 2048 tensors from which native builds scan in parallel.
    const vec = (seed) => Float32Array.from({ length: 768 }, (_, i) => Math.sin(seed * 31 + i));
    const tx = db.beginWrite();
    for (let n = 0; n < 2100; n += 1) {
      tx.execute(`INSERT (d${n} :Doc {n: $n, emb: $emb})`, { n, emb: vec(n) });
    }
    tx.commit();

    const top = db.query(
      "MATCH (?d :Doc) ORDER BY EUCLIDEAN_DISTANCE(?d.emb, $q) ASC RETURN ?d.n, ?d.emb LIMIT 1",
      { q: new Tensor(vec(1500)) },
    );
    const row = top.toObjects()[0];
    assert.equal(row["d.n"], 1500);
    assert.deepEqual(row["d.emb"].toTypedArray(), vec(1500));
    assert.match(top.toString(), /\], FLOAT32\) \(768 values\)/);
    assert.ok(top.toRawRows()[0][1] instanceof Float32Array);

    const list = db.query("RETURN COSINE_DISTANCE($q, $list) AS ?d", {
      q: new Tensor([1, 0]),
      list: [1, 0],
    });
    assert.equal(list.toObjects()[0].d, null);
  } finally {
    db.close();
  }
});

const GRAPH_QM = `
alice :Person name:"Alice"
bob :Person name:"Bob"
carol :Person name:"Carol"
alice->bob :KNOWS since:2020
carol->bob :LIKES
`;

test("graph objects: nodes, edges and paths as results and parameters", () => {
  const mem = new WasmMemFs();
  WasmDatabase.importQmMemory(GRAPH_QM, "/graph_objects", mem);
  const db = WasmDatabase.openMemory("/graph_objects", mem, undefined);
  try {
    const res = db.query("MATCH (?a)-[?e :KNOWS]->(?b) RETURN ?a, ?e, ?b");
    const { a, e, b } = res.toObjects()[0];
    assert.ok(a instanceof GraphNode && b instanceof GraphNode && e instanceof GraphEdge);
    assert.equal(a.name, "alice");
    assert.deepEqual([`${a}`, `${e}`], ["alice", `_e${e.id}`]);
    assert.match(res.toString(), new RegExp(`alice +\\| _e${e.id} +\\| bob`));

    const one = (mql, params) => db.query(mql, params).at(0).at(0);
    assert.deepEqual(one("RETURN LABELS($n)", { n: a }), ["Person"]);
    assert.deepEqual(one("RETURN PROPERTIES($n)", { n: a }), { name: "Alice" });
    assert.deepEqual(one("RETURN LABELS($e)", { e }), ["KNOWS"]);
    assert.deepEqual(one("RETURN PROPERTIES($e)", { e }), { since: 2020 });
    assert.deepEqual(one("RETURN $list", { list: [a, { e }] }), [a, { e }]);
    assert.deepEqual(one("MATCH (?x)-[:KNOWS]->(?y) WHERE ?x == $n RETURN ?y", { n: a }), b);

    const paths = db.query("MATCH (alice)=[ANY SHORTEST ?p :KNOWS / ^:LIKES]=>(?c) RETURN ?p");
    const path = paths.at(0).at(0);
    assert.ok(path instanceof GraphPath);
    assert.deepEqual(path.nodes.map(String), ["alice", "bob", "carol"]);
    assert.equal(path.length, 2);
    assert.deepEqual(path.steps[0], { edge: e, label: "KNOWS", from: a, to: b });
    assert.deepEqual([path.steps[1].from, path.steps[1].to], [path.end, b]);
    assert.equal(String(path), "(alice)-[:KNOWS]->(bob)<-[:LIKES]-(carol)");
    assert.ok(paths.toString().includes(String(path)));

    for (const [value, message] of [
      [path, /GraphPath cannot be a parameter/],
      [new Map([["a", 1]]), /Map cannot be a parameter/],
      [new GraphNode(-1, "x"), /Invalid node or edge id/],
      [new GraphNode(1.5, "x"), /Invalid node or edge id/],
    ]) {
      assert.throws(() => db.query("RETURN $v", { v: value }), message);
    }
  } finally {
    db.close();
  }
});

test("graph objects: hex names, and nodes and edges stored in properties", () => {
  const db = WasmDatabase.createMemory("/graph_refs", new WasmMemFs(), undefined);
  try {
    db.execute("INSERT (a :A {k: 1}), (b :B), (a)-[:R]->(b)");
    const [a, e] = db.query("MATCH (?a :A)-[?e :R]->(?b) RETURN ?a, ?e").at(0).values();
    db.execute("MATCH (?a :A) SET ?a.edge = $e, ?a.node = $a", { a, e });
    const read = () => db.query("MATCH (?a :A) RETURN ?a.edge, ?a.node").at(0).values();
    assert.deepEqual(read(), [e, a]);
  } finally {
    db.close();
  }
  assert.equal(String(new GraphNode(1, Uint8Array.of(0, 255))), "0x00ff");
});

test("run: rows, updates and EXPLAIN, with cancelFlag", () => {
  const db = WasmDatabase.createMemory("/run_direct", new WasmMemFs(), undefined);
  try {
    const update = db.run("INSERT (a :N {i: $i})", { i: 1 });
    assert.equal(update.kind, "update");
    assert.equal(update.summary.nodesCreated, 1);

    const rows = db.run("MATCH (?n :N) RETURN ?n.i");
    assert.equal(rows.kind, "rows");
    assert.equal(rows.stream.next().at(0), 1);
    rows.stream.close();

    const explain = db.run("EXPLAIN MATCH (?n :N) RETURN ?n.i");
    assert.equal(explain.kind, "explain");
    assert.equal(explain.report.analyze, false);

    const cancelFlag = new Int32Array(new SharedArrayBuffer(4));
    cancelFlag[0] = 1;
    const interrupted = (err) => err.code === "ERR_HUPALUDB_INTERRUPTED";
    const set = "MATCH (?n :N) SET ?n.i = 2";
    assert.throws(() => db.run(set, undefined, { cancelFlag }), interrupted);
    const { stream } = db.run("MATCH (?n :N) RETURN ?n.i", undefined, { cancelFlag });
    assert.throws(() => stream.next(), interrupted);
    stream.close();
    assert.equal(db.query("MATCH (?n :N) RETURN ?n.i").at(0).at(0), 1);
  } finally {
    db.close();
  }
});
