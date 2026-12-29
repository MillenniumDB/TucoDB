import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  CancelToken,
  createClient,
  GraphEdge,
  GraphNode,
  GraphPath,
  TucoError,
  Tensor,
} from "../dist/index.js";
import { attachWorkerHost } from "../dist/direct.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const wasmPath = path.resolve(__dirname, "..", "pkg", "tucodb_wasm_bg.wasm");
const wasmBytes = readFileSync(wasmPath);

async function makeTestClient(extraClientOptions = {}, extraHostOptions = {}) {
  const { port1, port2 } = new MessageChannel();
  port1.start();
  port2.start();

  const detachHost = attachWorkerHost(port2, {
    loadWasm: async () => {
      const mod = await import("../pkg/tucodb_wasm.js");
      mod.initSync({ module: wasmBytes });
      return mod;
    },
    ...extraHostOptions,
  });

  const client = await createClient({
    worker: port1,
    ...extraClientOptions,
  });

  const teardown = async () => {
    await client.close();
    detachHost();
    port1.close();
    port2.close();
  };

  return { client, teardown };
}

test("async client RPC: full CRUD, search indexes, hybrid search, and snapshot bundle reload", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/graphs/docs", { storage: "memory", bufferPoolMb: 4 });
    assert.equal(db.storage, "memory");
    assert.equal(db.readOnly, false);

    await db.execute(
      `INSERT
        (d1 :Doc {title: "graph database engine", emb: $v1}),
        (d2 :Doc {title: "browser webassembly worker", emb: $v2}),
        (d1)-[:RELATED]->(d2)`,
      {
        v1: new Tensor([1, 0, 0]),
        v2: new Tensor([0, 1, 0]),
      },
    );
    await db.execute('CREATE TEXT INDEX "doc_txt" WITH { property: "title" }');
    await db.execute('CREATE BM25 INDEX "doc_bm25" WITH { property: "title" }');

    const txtRes = await db.query(
      'CALL TEXT_SEARCH("doc_txt", "webassembly", "exact") YIELD ?object RETURN ?object.title',
    );
    assert.equal(txtRes.length, 1);
    assert.equal(txtRes.at(0).get("?object.title"), "browser webassembly worker");

    const hybridRes = await db.query(
      `CALL HYBRID_SEARCH(
        sparse_index="doc_bm25", sparse_query="graph",
        dense_property="emb", dense_query=$qvec, dense_metric="cosine",
        limit=2
      ) YIELD ?object, ?score
      RETURN ?object.title, ?score`,
      { qvec: new Tensor([0.95, 0.05, 0]) },
    );
    assert.equal(hybridRes.length, 2);
    assert.equal(hybridRes.toObjects()[0]["object.title"], "graph database engine");
    assert.match(hybridRes.toString(), /graph database engine/);

    assert.deepEqual(await db.checkIntegrity(), []);

    // Export full bundle (graph.db holds the tensors too) and reload into a completely separate Worker client
    const bundle = await db.exportBundle();
    assert.ok(bundle["graph.db"] instanceof Uint8Array);
    assert.deepEqual(Object.keys(bundle), ["graph.db"]);
    // The same bytes as a Blob
    const file = await db.exportFile();
    assert.deepEqual(new Uint8Array(await file.arrayBuffer()), bundle["graph.db"]);
    // And as text, which gives the same text once it is imported again
    const progress = [];
    const text = await (await db.exportQm({ onProgress: (p) => progress.push(p) })).text();
    assert.match(text, /"graph database engine"/);
    assert.deepEqual(progress.at(-1), { phase: "write", done: new TextEncoder().encode(text).length });
    const { db: copy } = await client.importQmAndOpen(text, "/docs_copy", { storage: "memory" });
    assert.equal(await (await copy.exportQm()).text(), text);
    await copy.close();
    await db.close();

    const { client: client2, teardown: teardown2 } = await makeTestClient();
    try {
      const db2 = await client2.openFromBundle("/restored_docs", bundle, { storage: "memory" });
      const reloaded = await db2.query(
        'CALL TEXT_SEARCH("doc_txt", "webassembly", "exact") YIELD ?object RETURN ?object.title',
      );
      assert.equal(reloaded.length, 1);
      assert.deepEqual(await db2.checkIntegrity(), []);
      await db2.close();
    } finally {
      await teardown2();
    }
  } finally {
    await teardown();
  }
});

test("async client RPC: batched AsyncRowStream iteration & early break releases read permit", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/stream_db", { storage: "memory", bufferPoolMb: 2 });
    await db.execute(
      `INSERT
        (n1 :N {i: 1}), (n2 :N {i: 2}), (n3 :N {i: 3}),
        (n4 :N {i: 4}), (n5 :N {i: 5})`,
    );

    // Full batched async iteration (`batchSize: 2`)
    const seen = [];
    const stream = await db.queryStream("MATCH (?n :N) RETURN ?n.i ORDER BY ?n.i", undefined, {
      batchSize: 2,
    });
    for await (const row of stream) {
      seen.push(row.at(0));
    }
    assert.deepEqual(seen, [1, 2, 3, 4, 5]);
    assert.equal(stream.isClosed, true);

    // Early break must auto-close stream and release read permit so a write succeeds immediately
    const stream2 = await db.queryStream("MATCH (?n :N) RETURN ?n.i ORDER BY ?n.i", undefined, {
      batchSize: 2,
    });
    for await (const row of stream2) {
      assert.equal(row.at(0), 1);
      break;
    }
    assert.equal(stream2.isClosed, true);

    const mut = await db.execute("INSERT (n6 :N {i: 6})");
    assert.equal(mut.nodesCreated, 1);
    await db.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: transaction() auto-commit & auto-rollback", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/tx_rpc", { storage: "memory", bufferPoolMb: 2 });

    await assert.rejects(
      db.transaction(async (tx) => {
        await tx.execute('INSERT (a :U {name: "Temp"})');
        const mid = await tx.query("MATCH (?u :U) RETURN ?u.name");
        assert.equal(mid.length, 1);
        throw new Error("boom");
      }),
      /boom/,
    );

    assert.equal((await db.query("MATCH (?u :U) RETURN ?u.name")).length, 0);

    const committedCount = await db.transaction(async (tx) => {
      await tx.execute('INSERT (a :U {name: "Alice"}), (b :U {name: "Bob"})');
      const res = await tx.query("MATCH (?u :U) RETURN count(?u)");
      return res.at(0).at(0);
    });
    assert.equal(committedCount, 2);
    assert.equal((await db.query("MATCH (?u :U) RETURN ?u.name")).length, 2);

    await db.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: CancelToken, AbortSignal, timeoutMs, and single-file openFromBytes", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/cancel_rpc.db", { storage: "memory", bufferPoolMb: 2 });
    await db.execute("INSERT (a :X {v: 10})");

    // Pre-cancelled CancelToken
    const tok = new CancelToken();
    tok.cancel();
    await assert.rejects(
      db.query("MATCH (?x :X) RETURN ?x.v", undefined, { cancelToken: tok }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_INTERRUPTED",
    );

    // Pre-aborted AbortSignal
    const ac = new AbortController();
    ac.abort();
    await assert.rejects(
      db.query("MATCH (?x :X) RETURN ?x.v", undefined, { signal: ac.signal }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_INTERRUPTED",
    );

    // Immediate timeoutMs: 0
    await assert.rejects(
      db.query("MATCH (?x :X) RETURN ?x.v", undefined, { timeoutMs: 0 }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_TIMEOUT",
    );

    // Export single-file .db and reload via openFromBytes
    const bundle = await db.exportBundle();
    const dbBytes = bundle["cancel_rpc.db"];
    assert.ok(dbBytes instanceof Uint8Array && dbBytes.length > 0);
    await db.close();

    const db2 = await client.openFromBytes("/copy.db", dbBytes, {
      storage: "memory",
      readOnly: true,
    });
    assert.equal(db2.readOnly, true);
    const res = await db2.query("MATCH (?x :X) RETURN ?x.v");
    assert.equal(res.at(0).at(0), 10);
    await db2.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: importQmAndOpen bulk-imports .qm with tensors and rejects non-empty target", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const qm = `
p1 :Paper title:"Leapfrog Triejoin in WebAssembly" emb:tensor([1.0, 0.0, 0.0])
p2 :Paper title:"Browser OPFS Storage Engines" emb:tensor([0.0, 1.0, 0.0])
p1->p2 :CITES
`;
    const { db, summary } = await client.importQmAndOpen(qm, "/imported_papers", {
      storage: "memory",
      bufferPoolMb: 4,
    });
    assert.equal(summary.nodeCount, 2);
    assert.equal(summary.edgeCount, 1);
    assert.equal(summary.parsingErrors, 0);
    assert.deepEqual(await db.checkIntegrity(), []);

    const res = await db.query(
      "MATCH (?a :Paper)-[:CITES]->(?b :Paper) RETURN ?a.title, ?b.title",
    );
    assert.equal(res.length, 1);
    assert.equal(res.at(0).get("?a.title"), "Leapfrog Triejoin in WebAssembly");
    assert.equal(res.at(0).get("?b.title"), "Browser OPFS Storage Engines");

    // Exported bundle is graph.db alone: BulkImporter writes the tensors inside it
    const bundle = await db.exportBundle();
    assert.ok(bundle["graph.db"] instanceof Uint8Array);
    assert.deepEqual(Object.keys(bundle), ["graph.db"]);
    await db.close();

    // Importing again into the same populated path must fail with ERR_TUCODB_EXISTS
    await assert.rejects(
      client.importQm(qm, "/imported_papers", { storage: "memory" }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_EXISTS",
    );
  } finally {
    await teardown();
  }
});

test("async client RPC: memory advisory lock enforces single writer / multi reader", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const writer = await client.create("/locked_rpc.db", { storage: "memory", lockFile: true });
    await writer.execute("INSERT (n :Item {v: 1})");

    await assert.rejects(
      client.open("/locked_rpc.db", { storage: "memory", lockFile: true }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_LOCKED",
    );
    await assert.rejects(
      client.open("/locked_rpc.db", { storage: "memory", readOnly: true, lockFile: true }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_LOCKED",
    );

    await writer.close();

    const r1 = await client.open("/locked_rpc.db", {
      storage: "memory",
      readOnly: true,
      lockFile: true,
    });
    const r2 = await client.open("/locked_rpc.db", {
      storage: "memory",
      readOnly: true,
      lockFile: true,
    });
    assert.equal((await r1.query("MATCH (?n :Item) RETURN ?n.v")).at(0).at(0), 1);
    assert.equal((await r2.query("MATCH (?n :Item) RETURN ?n.v")).at(0).at(0), 1);

    await assert.rejects(
      client.open("/locked_rpc.db", { storage: "memory", lockFile: true }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_LOCKED",
    );

    await r1.close();
    await r2.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: Tensor crosses the worker boundary in both directions", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/graphs/tensors", { storage: "memory" });
    const emb = new Tensor(Array.from({ length: 768 }, (_, i) => i / 7));
    await db.execute("INSERT (d :Doc {emb: $emb, emb64: $emb64})", {
      emb,
      emb64: new Float64Array([1, 2]),
    });
    assert.equal(emb.dim, 768, "the parameter is still usable");

    const check = (row) => {
      assert.ok(row.get("?emb") instanceof Tensor);
      assert.deepEqual(row.get("?emb").toTypedArray(), emb.toTypedArray());
      assert.equal(row.get("?emb64").dtype, "FLOAT64");
    };
    const mql = "MATCH (?d :Doc) RETURN ?d.emb AS ?emb, ?d.emb64 AS ?emb64";
    const res = await db.query(mql);
    check(res.at(0));
    assert.match(res.toString(), /FLOAT32\) \(768 values\)/);
    for await (const row of await db.queryStream(mql)) check(row);
    check((await (await db.queryStream(mql)).collect()).at(0));

    const nested = await db.query("RETURN $list AS ?list", { list: [{ t: emb }, 1] });
    assert.deepEqual(nested.at(0).at(0)[0].t.toArray(), emb.toArray());

    // A folder picked in the browser arrives as a list of files.
    const bundle = await db.exportBundle();
    await db.close();
    const files = Object.entries(bundle).map(([name, bytes]) => new File([bytes], name));
    const copy = await client.openFromFiles("/graphs/tensors_copy", files, { storage: "memory" });
    check((await copy.query(mql)).at(0));
    await copy.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: graph objects cross the worker boundary in both directions", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const { db } = await client.importQmAndOpen(
      'alice :Person name:"Alice"\nbob :Person\nalice->bob :KNOWS\n',
      "/graphs/objects",
      { storage: "memory" },
    );
    const mql =
      "MATCH (alice)=[ANY SHORTEST ?p :KNOWS]=>(?b), (?a)-[?e :KNOWS]->(?b) " +
      "RETURN ?a, ?e, ?p";
    const check = (row) => {
      const { a, e, p } = row.toObject();
      assert.ok(a instanceof GraphNode && e instanceof GraphEdge && p instanceof GraphPath);
      assert.equal(a.name, "alice");
      assert.deepEqual(p.steps, [{ edge: e, label: "KNOWS", from: a, to: p.end }]);
      assert.ok(p.end instanceof GraphNode && p.steps[0].edge instanceof GraphEdge);
      assert.equal(String(p), "(alice)-[:KNOWS]->(bob)");
      return { a, e, p };
    };
    const res = await db.query(mql);
    const { a, e, p } = check(res.at(0));
    assert.match(res.toString(), /alice .*_e\d+ .*\(alice\)-\[:KNOWS\]->\(bob\)/);
    for await (const row of await db.queryStream(mql)) check(row);
    check((await (await db.queryStream(mql)).collect()).at(0));

    // A dict that looks like a graph object stays a dict.
    const back = await db.query("RETURN $n AS ?n, $list AS ?list, $dict AS ?dict", {
      n: a,
      list: [e, { deep: a }],
      dict: { node: [1, "x"] },
    });
    assert.deepEqual(back.toObjects()[0], { n: a, list: [e, { deep: a }], dict: { node: [1, "x"] } });
    await assert.rejects(
      db.query("RETURN $p", { p }),
      (err) => err instanceof TucoError && err.code === "ERR_TUCODB_PARAMETER",
    );
    await db.close();
  } finally {
    await teardown();
  }
});

test("async client RPC: run() returns rows to consume, update summaries and plans", async () => {
  const { client, teardown } = await makeTestClient();
  try {
    const db = await client.create("/run_rpc", { storage: "memory" });
    const insert = "INSERT (a :N {i: 1}), (b :N {i: 2}), (c :N {i: 3})";
    const update = await db.run(insert);
    assert.equal(update.kind, "update");
    assert.equal(update.summary.nodesCreated, 3);

    const mql = "MATCH (?n :N) WHERE ?n.i >= $min RETURN ?n.i ORDER BY ?n.i";
    const rows = await db.run(mql, { min: 2 }, { batchSize: 1 });
    assert.equal(rows.kind, "rows");
    assert.deepEqual(rows.columns, ["?n.i"]);
    const seen = [];
    for await (const row of rows) seen.push(row.at(0));
    assert.deepEqual(seen, [2, 3]);
    assert.equal((await (await db.run(mql, { min: 1 })).collect()).length, 3);

    // Writes fail while a result is open, and work after closing it.
    const open = await db.run(mql, { min: 1 });
    assert.equal((await open.nextBatch(1)).length, 1);
    await assert.rejects(db.run(insert), /still open/);
    await open.close();
    assert.equal((await db.run(insert)).kind, "update");

    const plan = await db.run("EXPLAIN ANALYZE MATCH (?n :N) RETURN ?n");
    assert.equal(plan.kind, "explain");
    assert.equal(plan.report.resultRows, 3);

    await assert.rejects(db.run("NOT MQL"), (err) => err.code === "ERR_TUCODB_PARSE");
    const token = new CancelToken();
    token.cancel();
    await assert.rejects(
      db.run(insert, undefined, { cancelToken: token }),
      (err) => err.code === "ERR_TUCODB_INTERRUPTED",
    );
    await db.close();
  } finally {
    await teardown();
  }
});
