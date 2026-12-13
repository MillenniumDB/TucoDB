#!/usr/bin/env node
/**
 * Example: creating a graph DB, CRUD mutations, ACID transactions, BM25 search, stats & explain.
 *
 * Usage:
 *   node bindings/node/examples/crud_and_tx_example.mjs [optional_db_dir]
 */

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { create, openOrCreate, tensorF32 } from "../index.mjs";

async function runDemo(dbDir) {
  console.log(`Creating embedded graph database at: ${dbDir}`);

  // 1. Create a brand-new empty graph database and insert nodes with $params + tensors
  const db = create(dbDir);
  try {
    const s1 = db.execute(
      'INSERT (N1 :Article {title: $t1, body: "Graph databases and vector search", emb: $e1}), ' +
        '(N2 :Article {title: $t2, body: "ACID transactions with rollback journals", emb: $e2})',
      {
        t1: "Vector Graphs",
        e1: tensorF32([1, 0, 0, 0]),
        t2: "Transactional Storage",
        e2: tensorF32([0, 1, 0, 0]),
      }
    );
    console.log("Initial insert:", s1);

    // 2. Multi-statement ACID transaction (auto-commits on return, rolls back on throw)
    const preview = db.transaction((tx) => {
      tx.execute(
        'INSERT (N3 :Author {name: "Ada Lovelace"}), ' +
          "(N3)-[:WROTE {year: 2025}]->(N1)"
      );
      tx.execute(
        "MATCH (?a :Article {title: $t}) SET ?a.featured = true",
        { t: "Vector Graphs" }
      );
      // Read-your-own-writes inside the open transaction
      return tx
        .query("MATCH (?au :Author)-[:WROTE]->(?art) RETURN ?au.name, ?art.title")
        .toObjects();
    });
    console.log("Inside committed tx:", preview);

    // 3. Automatic rollback when the transaction callback throws
    try {
      db.transaction((tx) => {
        tx.execute('INSERT (N_TEMP :Article {title: "Will Be Rolled Back"})');
        throw new Error("Simulated application failure");
      });
    } catch {
      // Expected
    }

    // 4. Create a persistent BM25 search index asynchronously and query it
    const idxSummary = await db.executeAsync(
      'CREATE BM25 INDEX "articles_bm25" WITH { property: "body" }'
    );
    console.log("Index created:", idxSummary);

    const bm25Hits = await db.queryAsync(
      'CALL BM25_SEARCH("articles_bm25", "vector graph", 3) ' +
        "YIELD ?object, ?score " +
        "RETURN ?object, ?object.title, ?score"
    );
    console.log("\nBM25 search hits:");
    console.log(bm25Hits.toString());

    // 5. Inspect database statistics and run EXPLAIN ANALYZE
    console.log("\nDatabase stats:", db.stats());
    const report = db.explain(
      "MATCH (?au :Author)-[:WROTE]->(?art :Article) " +
        "WHERE ?art.featured == true " +
        "RETURN ?au.name, ?art.title",
      undefined,
      { analyze: true }
    );
    console.log(
      `\nEXPLAIN ANALYZE: ${report.resultRows} row(s) in ${report.totalTimeMs.toFixed(3)} ms`
    );
    console.log(report.text);
  } finally {
    db.close();
  }

  // 6. Re-open with `openOrCreate` to verify durability and rollback isolation
  const reopened = openOrCreate(dbDir);
  try {
    const titles = reopened
      .query("MATCH (?a :Article) ORDER BY ?a.title RETURN ?a.title AS ?title")
      .toObjects()
      .map((row) => row.title);
    console.log("Persisted articles after reopen:", titles);
  } finally {
    reopened.close();
  }
}

const userTarget = process.argv[2];
if (userTarget) {
  await runDemo(userTarget);
} else {
  const tmpRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-node-crud-"));
  try {
    await runDemo(path.join(tmpRoot, "demo_graph"));
  } finally {
    rmSync(tmpRoot, { recursive: true, force: true });
  }
}
