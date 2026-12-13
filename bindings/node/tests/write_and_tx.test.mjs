import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test, { after, before } from "node:test";

import {
  Database,
  create,
  open,
  openOrCreate,
  tensorF32,
} from "../index.mjs";

let tempRoot;

before(() => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-node-rw-"));
});

after(() => {
  if (tempRoot) {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

test("create, openOrCreate, execute, executeAsync, flush, and stats", async () => {
  const dbDir = path.join(tempRoot, "app_graph");

  const db = create(dbDir, { bufferPoolMb: 8 });
  try {
    assert.equal(db.readOnly, false);
    assert.equal(db.isClosed, false);
    assert.equal(db.stats().nodeCount, 0);

    const sIns = db.execute(
      "INSERT (N1 :Person {name: $n1, age: $a1, emb: $e1}), " +
        "(N2 :Person {name: $n2, age: $a2}), " +
        "(N1)-[:KNOWS {since: 2024}]->(N2)",
      {
        n1: "Alice",
        a1: 30,
        e1: tensorF32([1, 0, 0, 0]),
        n2: "Bob",
        a2: 25,
      }
    );
    assert.equal(sIns.nodesCreated, 2);
    assert.equal(sIns.edgesCreated, 1);
    assert.equal(sIns.labelsAdded, 2);
    assert.equal(sIns.isEmpty, false);

    const sSet = await db.executeAsync(
      "MATCH (?p :Person {name: $name}) SET ?p.age = $age",
      { name: "Alice", age: 31 }
    );
    assert.equal(sSet.propertiesSet, 1);

    const sRem = db.execute('MATCH (?p :Person {name: "Bob"}) REMOVE ?p.age');
    assert.equal(sRem.propertiesRemoved, 1);

    const stats = db.stats();
    assert.equal(stats.nodeCount, 2);
    assert.equal(stats.edgeCount, 1);
    assert.ok(stats.pageCount > 0);

    db.flush();
  } finally {
    db.close();
  }

  // Creating over an existing non-empty database must fail
  assert.throws(() => Database.create(dbDir), /ERR_HUPALUDB_IO|exists/i);

  // openOrCreate reopens cleanly
  const reopened = openOrCreate(dbDir, { bufferPoolMb: 8 });
  try {
    const rows = reopened
      .query(
        "MATCH (?a :Person)-[:KNOWS]->(?b :Person) " +
          "RETURN ?a.name AS ?from, ?a.age AS ?age, ?b.name AS ?to, ?b.age AS ?b_age"
      )
      .toObjects();
    assert.deepEqual(rows, [{ from: "Alice", age: 31, to: "Bob", b_age: null }]);

    const sDel = reopened.execute('MATCH (?p :Person {name: "Bob"}) DETACH DELETE ?p');
    assert.equal(sDel.nodesDeleted, 1);
    assert.equal(sDel.edgesDeleted, 1);
    assert.equal(reopened.stats().nodeCount, 1);
    assert.equal(reopened.stats().edgeCount, 0);
  } finally {
    reopened.close();
  }
});

test("beginWrite, transaction (sync & async), rollback, and reentrancy guard", async () => {
  const dbDir = path.join(tempRoot, "tx_graph");
  const db = Database.openOrCreate(dbDir, { bufferPoolMb: 8 });
  try {
    // 1. Sync transaction helper auto-commits and returns value
    const insideNames = db.transaction((tx) => {
      assert.equal(tx.isActive, true);
      tx.execute('INSERT (N1 :Item {name: "Alpha"})');
      tx.execute('INSERT (N2 :Item {name: "Beta"}), (N1)-[:LINK]->(N2)');

      // Same-thread reentrancy must throw cleanly instead of deadlocking
      assert.throws(() => db.query("MATCH (?i :Item) RETURN ?i"), /active/i);
      assert.throws(() => db.execute('INSERT (N_BAD :Item {name: "Bad"})'), /active/i);

      return tx
        .query("MATCH (?i :Item) ORDER BY ?i.name RETURN ?i.name AS ?name")
        .toObjects()
        .map((r) => r.name);
    });
    assert.deepEqual(insideNames, ["Alpha", "Beta"]);

    // 2. Sync transaction helper rolls back when callback throws
    assert.throws(() => {
      db.transaction((tx) => {
        tx.execute('INSERT (N_GHOST :Item {name: "Ghost"})');
        assert.equal(tx.query("MATCH (?i :Item) RETURN ?i").length, 3);
        throw new Error("simulated failure");
      });
    }, /simulated failure/);
    assert.equal(db.query("MATCH (?i :Item) RETURN ?i").length, 2);

    // 3. Async transaction helper commits on resolve and rolls back on reject
    await db.transaction(async (tx) => {
      await Promise.resolve();
      tx.execute('INSERT (N3 :Item {name: "Gamma"})');
    });
    assert.equal(db.query("MATCH (?i :Item) RETURN ?i").length, 3);

    await assert.rejects(
      db.transaction(async (tx) => {
        tx.execute('INSERT (N_ASYNC_GHOST :Item {name: "AsyncGhost"})');
        await Promise.resolve();
        throw new Error("async boom");
      }),
      /async boom/
    );
    assert.equal(db.query("MATCH (?i :Item) RETURN ?i").length, 3);

    // 4. Explicit beginWrite() rollback and inactive-tx error
    const tx = db.beginWrite();
    tx.execute('INSERT (N_TEMP :Item {name: "Temp"})');
    tx.rollback();
    assert.equal(tx.isActive, false);
    assert.throws(() => tx.commit(), /ERR_HUPALUDB_TX_CLOSED/);
    assert.equal(db.query("MATCH (?i :Item) RETURN ?i").length, 3);
  } finally {
    db.close();
  }
});

test("BM25 index DDL, read-only guards, explain, and explainAsync", async () => {
  const dbDir = path.join(tempRoot, "search_explain_graph");

  const db = create(dbDir, { bufferPoolMb: 8 });
  try {
    db.execute(
      'INSERT (D1 :Doc {body: "rust graph database engine"}), ' +
        '(D2 :Doc {body: "nodejs bindings for vector search"})'
    );
    const sIdx = db.execute('CREATE BM25 INDEX "docs_bm25" WITH { property: "body" }');
    assert.equal(sIdx.indexesCreated, 1);
    assert.equal(db.stats().secondaryIndexCount, 1);
  } finally {
    db.close();
  }

  const ro = open(dbDir, { readOnly: true, bufferPoolMb: 8 });
  try {
    assert.throws(() => ro.execute('INSERT (D3 :Doc {body: "nope"})'), /read-only/i);
    assert.throws(() => ro.beginWrite(), /read-only/i);

    const hits = ro.query(
      'CALL BM25_SEARCH("docs_bm25", "graph engine", 2) ' +
        "YIELD ?object, ?score RETURN ?object, ?score"
    );
    assert.equal(hits.length, 1);
    assert.equal(hits.at(0).get("object"), "D1");

    const plan = ro.explain("MATCH (?d :Doc) WHERE ?d.body == $b RETURN ?d", {
      b: "rust graph database engine",
    });
    assert.equal(plan.analyze, false);
    assert.equal(plan.executionTimeMs, undefined);
    assert.equal(plan.resultRows, undefined);
    assert.match(plan.text, /Logical Plan/);
    assert.match(plan.text, /Physical Plan/);

    const analyzed = await ro.explainAsync("MATCH (?d :Doc) RETURN ?d", undefined, {
      analyze: true,
    });
    assert.equal(analyzed.analyze, true);
    assert.equal(typeof analyzed.executionTimeMs, "number");
    assert.equal(analyzed.resultRows, 2);
    assert.ok(analyzed.totalTimeMs >= 0);
  } finally {
    ro.close();
  }

  const rw = open(dbDir, { bufferPoolMb: 8 });
  try {
    const sDrop = rw.execute('DROP BM25 INDEX "docs_bm25"');
    assert.equal(sDrop.indexesDropped, 1);
    assert.equal(rw.stats().secondaryIndexCount, 0);
  } finally {
    rw.close();
  }
});
