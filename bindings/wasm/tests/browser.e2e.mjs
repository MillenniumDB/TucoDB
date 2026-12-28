import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium, firefox, webkit } from "playwright";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const wasmRoot = path.resolve(__dirname, "..");

const MIME_TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".map": "application/json",
};

function startStaticServer() {
  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      let reqPath = decodeURIComponent(url.pathname);
      let coi = false;
      if (reqPath.startsWith("/coi/")) {
        coi = true;
        reqPath = reqPath.slice(4);
      }

      const resolved = path.resolve(wasmRoot, `.${reqPath}`);
      if (!resolved.startsWith(wasmRoot)) {
        res.writeHead(403);
        res.end("Forbidden");
        return;
      }

      const data = await readFile(resolved);
      const ext = path.extname(resolved);
      const headers = {
        "Content-Type": MIME_TYPES[ext] ?? "application/octet-stream",
        "Cache-Control": "no-store",
      };
      if (coi) {
        headers["Cross-Origin-Opener-Policy"] = "same-origin";
        headers["Cross-Origin-Embedder-Policy"] = "require-corp";
        headers["Cross-Origin-Resource-Policy"] = "same-origin";
      }
      res.writeHead(200, headers);
      res.end(data);
    } catch {
      res.writeHead(404);
      res.end("Not found");
    }
  });

  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        reject(new Error("Failed to bind ephemeral port"));
        return;
      }
      resolve({ server, baseUrl: `http://127.0.0.1:${addr.port}` });
    });
  });
}

const browserName = (process.env.PLAYWRIGHT_BROWSER ?? "chromium").toLowerCase();

function selectBrowser() {
  if (browserName === "chromium") return chromium;
  if (browserName === "firefox") return firefox;
  if (browserName === "webkit") return webkit;
  throw new Error(
    `Unsupported PLAYWRIGHT_BROWSER='${browserName}'. Expected chromium, firefox, or webkit.`,
  );
}

let server;
let baseUrl;
let browser;
const profileDirs = [];

// WebKit blocks OPFS (`navigator.storage.getDirectory()` rejects with `UnknownError`) in
// ephemeral sessions, like Safari private browsing, and Playwright's `browser.newContext()` is
// ephemeral there. A persistent context with its own profile directory behaves like a normal
// Safari window.
async function newContext() {
  if (browserName !== "webkit") return browser.newContext();
  const dir = await mkdtemp(path.join(os.tmpdir(), "tucodb-webkit-"));
  profileDirs.push(dir);
  return webkit.launchPersistentContext(dir, { headless: true });
}

before(async () => {
  ({ server, baseUrl } = await startStaticServer());
  const browserType = selectBrowser();
  browser = await browserType.launch({ headless: true });
});

after(async () => {
  if (browser) await browser.close();
  for (const dir of profileDirs) await rm(dir, { recursive: true, force: true });
  if (server) {
    await new Promise((resolve) => server.close(resolve));
  }
});

async function openHarness(context, { coi = false } = {}) {
  const page = await context.newPage();
  const pageErrors = [];
  page.on("pageerror", (err) => pageErrors.push(err));
  const prefix = coi ? "/coi" : "";
  await page.goto(`${baseUrl}${prefix}/tests/browser_harness.html`, {
    waitUntil: "networkidle",
  });
  await page.waitForFunction(() => window.__tucodbReady === true);
  return { page, pageErrors };
}

test(`[${browserName}] OPFS persistence across full page reload (with tensors, text/BM25/hybrid search, & transactions)`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });
    const poolDir = `e2e_persist_${Date.now()}`;

    const beforeReload = await page.evaluate(async (dir) => {
      const { createClient, Tensor } = window.tucodb;
      const client = await createClient({ opfsPoolDir: dir, opfsPoolCapacity: 16 });
      try {
        if (!client.opfsSupported) {
          throw new Error("Expected OPFS SyncAccessHandle support in Dedicated Web Worker");
        }
        const qm = `
d1 :Doc title:"graph database engine" emb:tensor([1.0, 0.0, 0.0])
d2 :Doc title:"browser opfs persistence" emb:tensor([0.0, 1.0, 0.0])
d1->d2 :CITES
`;
        const { db, summary } = await client.importQmAndOpen(qm, "/persist_graph", {
          storage: "opfs",
        });

        await db.execute('CREATE TEXT INDEX "doc_txt" WITH { property: "title" }');
        await db.execute('CREATE BM25 INDEX "doc_bm25" WITH { property: "title" }');

        // Committed transaction
        await db.transaction(async (tx) => {
          await tx.execute('INSERT (d3 :Doc {title: "committed node", emb: $v})', {
            v: new Tensor([0, 0, 1]),
          });
        });

        // Rolled-back transaction must not persist
        let rolledBack = false;
        try {
          await db.transaction(async (tx) => {
            await tx.execute('INSERT (d4 :Doc {title: "should vanish"})');
            throw new Error("abort_tx");
          });
        } catch {
          rolledBack = true;
        }

        const integrity = await db.checkIntegrity();
        await db.close();
        return {
          opfsSupported: client.opfsSupported,
          sabSupported: client.sabSupported,
          importedNodes: summary.nodeCount,
          rolledBack,
          integrity,
        };
      } finally {
        await client.close();
      }
    }, poolDir);

    assert.equal(beforeReload.opfsSupported, true);
    assert.equal(beforeReload.sabSupported, false);
    assert.equal(beforeReload.importedNodes, 2);
    assert.equal(beforeReload.rolledBack, true);
    assert.deepEqual(beforeReload.integrity, []);

    // Completely reload the browser page (destroys Worker & WASM linear memory)
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForFunction(() => window.__tucodbReady === true);

    const afterReload = await page.evaluate(async (dir) => {
      const { createClient, Tensor } = window.tucodb;
      const client = await createClient({ opfsPoolDir: dir, opfsPoolCapacity: 16 });
      try {
        const db = await client.open("/persist_graph", { storage: "opfs" });
        const allDocs = (
          await db.query("MATCH (?d :Doc) RETURN ?d.title ORDER BY ?d.title")
        ).toObjects();

        const txt = (
          await db.query(
            'CALL TEXT_SEARCH("doc_txt", "persistence", "exact") YIELD ?object RETURN ?object.title',
          )
        ).toObjects();

        const hybrid = (
          await db.query(
            `CALL HYBRID_SEARCH(
              sparse_index="doc_bm25", sparse_query="graph",
              dense_property="emb", dense_query=$qvec, dense_metric="cosine",
              limit=2
            ) YIELD ?object, ?score
            RETURN ?object.title, ?score`,
            { qvec: new Tensor([0.95, 0.05, 0]) },
          )
        ).toObjects();

        const integrity = await db.checkIntegrity();
        await db.close();
        return { allDocs, txt, hybrid, integrity };
      } finally {
        await client.close();
      }
    }, poolDir);

    assert.deepEqual(
      afterReload.allDocs.map((r) => r["d.title"]),
      ["browser opfs persistence", "committed node", "graph database engine"],
    );
    assert.equal(afterReload.txt.length, 1);
    assert.equal(afterReload.txt[0]["object.title"], "browser opfs persistence");
    assert.equal(afterReload.hybrid.length, 2);
    assert.equal(afterReload.hybrid[0]["object.title"], "graph database engine");
    assert.deepEqual(afterReload.integrity, []);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] main thread stays responsive during heavy Worker bulk import & query`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });

    const metrics = await page.evaluate(async () => {
      const { createClient } = window.tucodb;
      const client = await createClient();
      try {
        // Build a non-trivial .qm graph (1000 nodes, 3000 edges, 16d embeddings)
        const lines = [];
        for (let i = 0; i < 1000; i += 1) {
          const vec = Array.from({ length: 16 }, (_, j) => ((i + j) % 7) / 7).join(", ");
          lines.push(`n${i} :Node idx:${i} emb:tensor([${vec}])`);
        }
        for (let i = 0; i < 3000; i += 1) {
          lines.push(`n${i % 1000}->n${(i * 7 + 13) % 1000} :EDGE w:${i}`);
        }
        const qm = lines.join("\n") + "\n";

        // Measure main-thread timer responsiveness while Worker executes import + queries
        let ticks = 0;
        let lastTick = performance.now();
        let maxGapMs = 0;
        const timer = setInterval(() => {
          const now = performance.now();
          maxGapMs = Math.max(maxGapMs, now - lastTick);
          lastTick = now;
          ticks += 1;
        }, 10);

        try {
          const { db, summary } = await client.importQmAndOpen(qm, "/perf_graph", {
            storage: "memory",
          });
          // Stream results in batches across Worker boundary
          const stream = await db.queryStream(
            "MATCH (?a :Node)-[:EDGE]->(?b :Node) RETURN ?a.idx, ?b.idx",
            undefined,
            { batchSize: 256 },
          );
          let streamedRows = 0;
          for await (const _row of stream) {
            streamedRows += 1;
          }
          await db.close();
          return {
            nodes: summary.nodeCount,
            edges: summary.edgeCount,
            streamedRows,
            ticks,
            maxGapMs,
          };
        } finally {
          clearInterval(timer);
        }
      } finally {
        await client.close();
      }
    });

    assert.equal(metrics.nodes, 1000);
    assert.equal(metrics.edges, 3000);
    assert.equal(metrics.streamedRows, 3000);
    assert.ok(metrics.ticks >= 1, `expected main-thread ticks during Worker execution, got ${metrics.ticks}`);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] multi-tab Web Locks enforce exclusive OPFS access and clean handoff on close`, async () => {
  const context = await newContext();
  try {
    const { page: tab1, pageErrors: errs1 } = await openHarness(context, { coi: false });
    const { page: tab2, pageErrors: errs2 } = await openHarness(context, { coi: false });
    const poolDir = `e2e_locks_${Date.now()}`;

    // Tab 1 creates and holds `/shared_db` open in OPFS
    await tab1.evaluate(async (dir) => {
      const { createClient } = window.tucodb;
      window.__c1 = await createClient({ opfsPoolDir: dir });
      window.__db1 = await window.__c1.create("/shared_db", { storage: "opfs", lockFile: true });
      await window.__db1.execute('INSERT (a :Note {text: "from tab 1"})');
    }, poolDir);

    // Tab 2 attempting to open `/shared_db` concurrently must reject with ERR_TUCODB_LOCKED
    const lockedCode = await tab2.evaluate(async (dir) => {
      const { createClient } = window.tucodb;
      window.__c2 = await createClient({ opfsPoolDir: dir });
      try {
        await window.__c2.open("/shared_db", { storage: "opfs", lockFile: true });
        return "UNEXPECTED_SUCCESS";
      } catch (err) {
        return err.code ?? err.message;
      }
    }, poolDir);
    assert.equal(lockedCode, "ERR_TUCODB_LOCKED");

    // Tab 1 closes the DB (without closing the tab or client!) — releases Web Lock & idle OPFS pool
    await tab1.evaluate(async () => {
      await window.__db1.close();
    });

    // Tab 2 can now open `/shared_db` immediately and read Tab 1's committed data
    const tab2Text = await tab2.evaluate(async () => {
      const db2 = await window.__c2.open("/shared_db", { storage: "opfs", lockFile: true });
      const res = await db2.query("MATCH (?n :Note) RETURN ?n.text");
      const val = res.at(0).at(0);
      await db2.close();
      await window.__c2.close();
      return val;
    });
    assert.equal(tab2Text, "from tab 1");

    await tab1.evaluate(async () => {
      await window.__c1.close();
    });

    assert.deepEqual(errs1, []);
    assert.deepEqual(errs2, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] COOP/COEP enables true mid-flight SharedArrayBuffer cancellation (CancelToken, AbortSignal, timeoutMs, stream)`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: true });

    const res = await page.evaluate(async () => {
      const { createClient, CancelToken } = window.tucodb;
      const client = await createClient();
      try {
        // 60 nodes -> 60^4 = 12,960,000 cartesian combinations (~multi-second scan in WASM)
        // with zero output rows so memory stays flat while the Worker scans continuously.
        const lines = [];
        for (let i = 0; i < 60; i += 1) {
          lines.push(`n${i} :N v:${i}`);
        }
        const { db } = await client.importQmAndOpen(lines.join("\n") + "\n", "/coi_midflight_db", {
          storage: "memory",
        });

        const heavyQuery =
          "MATCH (?a :N), (?b :N), (?c :N), (?d :N) WHERE ?a.v + ?b.v + ?c.v + ?d.v == -1 RETURN ?a.v";

        // 0. Fast-path pre-cancelled token & zero timeout
        const preTok = new CancelToken();
        preTok.cancel();
        let preCancelCode = null;
        try {
          await db.query("MATCH (?n :N) RETURN ?n.v", undefined, { cancelToken: preTok });
        } catch (err) {
          preCancelCode = err.code;
        }
        let zeroTimeoutCode = null;
        try {
          await db.query("MATCH (?n :N) RETURN ?n.v", undefined, { timeoutMs: 0 });
        } catch (err) {
          zeroTimeoutCode = err.code;
        }

        // 1. Mid-flight CancelToken cancellation via SharedArrayBuffer Atomics.store
        const tok = new CancelToken();
        let tokSettledBeforeCancel = false;
        let tokCancelAt = 0;
        const tokPromise = db
          .query(heavyQuery, undefined, { cancelToken: tok })
          .then(
            () => {
              tokSettledBeforeCancel = true;
              return { ok: true, code: null };
            },
            (err) => {
              if (tokCancelAt === 0) tokSettledBeforeCancel = true;
              return { ok: false, code: err.code ?? err.message };
            },
          );
        await new Promise((r) => setTimeout(r, 40));
        tokCancelAt = performance.now();
        tok.cancel();
        const tokOutcome = await tokPromise;
        const tokStopLatencyMs = performance.now() - tokCancelAt;

        // Confirm Worker & DB remain completely healthy after mid-flight cancellation
        const countAfterTok = (await db.query("MATCH (?n :N) RETURN COUNT(?n)")).at(0).at(0);

        // 2. Mid-flight AbortSignal (AbortController) cancellation
        const ac = new AbortController();
        let abortSettledBefore = false;
        let abortAt = 0;
        const abortPromise = db
          .query(heavyQuery, undefined, { signal: ac.signal })
          .then(
            () => {
              abortSettledBefore = true;
              return { ok: true, code: null };
            },
            (err) => {
              if (abortAt === 0) abortSettledBefore = true;
              return { ok: false, code: err.code ?? err.message };
            },
          );
        await new Promise((r) => setTimeout(r, 40));
        abortAt = performance.now();
        ac.abort();
        const abortOutcome = await abortPromise;
        const abortStopLatencyMs = performance.now() - abortAt;

        // 3. Mid-flight timeoutMs cancellation via SharedArrayBuffer
        const timeoutStart = performance.now();
        let timeoutCode = null;
        try {
          await db.query(heavyQuery, undefined, { timeoutMs: 50 });
        } catch (err) {
          timeoutCode = err.code ?? err.message;
        }
        const timeoutElapsedMs = performance.now() - timeoutStart;

        // 4. Mid-flight queryStream cancellation & read-permit release
        const streamTok = new CancelToken();
        const stream = await db.queryStream(heavyQuery, undefined, {
          batchSize: 16,
          cancelToken: streamTok,
        });
        let streamSettledBefore = false;
        let streamCancelAt = 0;
        const batchPromise = stream.nextBatch(16).then(
          () => {
            streamSettledBefore = true;
            return { ok: true, code: null };
          },
          (err) => {
            if (streamCancelAt === 0) streamSettledBefore = true;
            return { ok: false, code: err.code ?? err.message };
          },
        );
        await new Promise((r) => setTimeout(r, 40));
        streamCancelAt = performance.now();
        streamTok.cancel();
        const streamOutcome = await batchPromise;
        const streamStopLatencyMs = performance.now() - streamCancelAt;

        // Write immediately after cancelled stream to verify read permit was released cleanly
        await db.execute("INSERT (extra :AfterCancel {ok: true})");
        const extraCount = (await db.query("MATCH (?e :AfterCancel) RETURN COUNT(?e)"))
          .at(0)
          .at(0);

        await db.close();
        return {
          crossOriginIsolated: window.crossOriginIsolated,
          sabSupported: client.sabSupported,
          preCancelCode,
          zeroTimeoutCode,
          tokSettledBeforeCancel,
          tokCode: tokOutcome.code,
          tokStopLatencyMs,
          countAfterTok,
          abortSettledBefore,
          abortCode: abortOutcome.code,
          abortStopLatencyMs,
          timeoutCode,
          timeoutElapsedMs,
          streamSettledBefore,
          streamCode: streamOutcome.code,
          streamStopLatencyMs,
          extraCount,
        };
      } finally {
        await client.close();
      }
    });

    assert.equal(res.crossOriginIsolated, true);
    assert.equal(res.sabSupported, true);
    assert.equal(res.preCancelCode, "ERR_TUCODB_INTERRUPTED");
    assert.equal(res.zeroTimeoutCode, "ERR_TUCODB_TIMEOUT");

    assert.equal(res.tokSettledBeforeCancel, false, "query finished before CancelToken fired");
    assert.equal(res.tokCode, "ERR_TUCODB_INTERRUPTED");
    assert.ok(
      res.tokStopLatencyMs < 1000,
      `expected fast SAB stop latency, got ${res.tokStopLatencyMs.toFixed(1)}ms`,
    );
    assert.equal(res.countAfterTok, 60);

    assert.equal(res.abortSettledBefore, false, "query finished before AbortController fired");
    assert.equal(res.abortCode, "ERR_TUCODB_INTERRUPTED");
    assert.ok(
      res.abortStopLatencyMs < 1000,
      `expected fast AbortSignal stop latency, got ${res.abortStopLatencyMs.toFixed(1)}ms`,
    );

    assert.equal(res.timeoutCode, "ERR_TUCODB_TIMEOUT");
    assert.ok(
      res.timeoutElapsedMs < 1500,
      `expected mid-flight timeoutMs to stop promptly, got ${res.timeoutElapsedMs.toFixed(1)}ms`,
    );

    assert.equal(res.streamSettledBefore, false, "stream batch finished before CancelToken fired");
    assert.equal(res.streamCode, "ERR_TUCODB_INTERRUPTED");
    assert.ok(
      res.streamStopLatencyMs < 1000,
      `expected fast stream cancel latency, got ${res.streamStopLatencyMs.toFixed(1)}ms`,
    );
    assert.equal(res.extraCount, 1);

    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] non-COI mid-flight terminateOnTimeout terminates hung Worker and allows fresh client`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });

    const res = await page.evaluate(async () => {
      const { createClient } = window.tucodb;
      const client = await createClient();
      const lines = [];
      for (let i = 0; i < 60; i += 1) {
        lines.push(`n${i} :N v:${i}`);
      }
      const { db } = await client.importQmAndOpen(lines.join("\n") + "\n", "/non_coi_timeout_db", {
        storage: "memory",
      });

      const heavyQuery =
        "MATCH (?a :N), (?b :N), (?c :N), (?d :N) WHERE ?a.v + ?b.v + ?c.v + ?d.v == -1 RETURN ?a.v";

      const start = performance.now();
      let timeoutCode = null;
      try {
        await db.query(heavyQuery, undefined, { timeoutMs: 50, terminateOnTimeout: true });
      } catch (err) {
        timeoutCode = err.code ?? err.message;
      }
      const elapsedMs = performance.now() - start;
      const clientClosedAfterTerminate = client.isClosed;

      // Fresh client after Worker termination works cleanly
      const freshClient = await createClient();
      try {
        const freshDb = await freshClient.create("/after_terminate", { storage: "memory" });
        await freshDb.execute("INSERT (a :Ok {v: 42})");
        const val = (await freshDb.query("MATCH (?a :Ok) RETURN ?a.v")).at(0).at(0);
        await freshDb.close();
        return {
          crossOriginIsolated: window.crossOriginIsolated,
          sabSupported: client.sabSupported,
          timeoutCode,
          elapsedMs,
          clientClosedAfterTerminate,
          freshVal: val,
        };
      } finally {
        await freshClient.close();
      }
    });

    assert.equal(res.crossOriginIsolated, false);
    assert.equal(res.sabSupported, false);
    assert.equal(res.timeoutCode, "ERR_TUCODB_TIMEOUT");
    assert.equal(res.clientClosedAfterTerminate, true);
    assert.ok(
      res.elapsedMs < 1000,
      `expected terminateOnTimeout to terminate promptly, got ${res.elapsedMs.toFixed(1)}ms`,
    );
    assert.equal(res.freshVal, 42);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] zero-copy BlobVfs (read-only) and CowOverlayVfs (writes + rollback) work directly on File without OPFS copy`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });

    const res = await page.evaluate(async () => {
      const { createClient } = window.tucodb;
      const client = await createClient();
      try {
        // Seed a small database in memory and export its raw graph.db bytes into a browser File
        const seed = await client.create("/seed_blob_src", { storage: "memory" });
        await seed.execute(
          'INSERT (a :Person {name: "Alice"}), (b :Person {name: "Bob"}), (a)-[:KNOWS]->(b)',
        );
        const bundle = await seed.exportBundle();
        await seed.close();

        const dbBytes = bundle["graph.db"];
        const file = new File([dbBytes], "graph.db", { type: "application/octet-stream" });

        // 1. Pure zero-copy read-only mode
        const roDb = await client.openFromFile("/zc_ro", file, {
          storage: "blob",
          readOnly: true,
        });
        const roRows = (
          await roDb.query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name")
        ).toObjects();
        let roWriteRejected = false;
        try {
          await roDb.execute('INSERT (c :Person {name: "Denied"})');
        } catch {
          roWriteRejected = true;
        }
        const roStorage = roDb.storage;
        const roFlag = roDb.readOnly;
        await roDb.close();

        // 2. Zero-copy Copy-On-Write mode (reads straight from File, writes to 4 KB overlay)
        const cowDb = await client.openFromFile("/zc_cow", file, {
          storage: "blob",
          readOnly: false,
        });
        await cowDb.execute('INSERT (c :Person {name: "Charlie"})');
        let rolledBack = false;
        try {
          await cowDb.transaction(async (tx) => {
            await tx.execute('INSERT (d :Person {name: "Ghost"})');
            throw new Error("rollback_cow");
          });
        } catch {
          rolledBack = true;
        }
        const cowNames = (
          await cowDb.query("MATCH (?p :Person) RETURN ?p.name ORDER BY ?p.name")
        )
          .toObjects()
          .map((r) => r["p.name"]);
        const cowIntegrity = await cowDb.checkIntegrity();
        // With its edits, as one file, copied into OPFS and out again
        const edited = await cowDb.exportFile();
        const kept = await client.openFromFile("/zc_kept", edited, { storage: "opfs" });
        const keptCount = (await kept.query("MATCH (?p :Person) RETURN ?p.name")).length;
        const again = await kept.exportFile();
        await kept.close();
        if (keptCount !== cowNames.length || again.size !== edited.size) {
          throw new Error(`exportFile lost data: ${keptCount} people, ${again.size} of ${edited.size} bytes`);
        }
        const cowStorage = cowDb.storage;
        await cowDb.close();

        // Re-open original File read-only to confirm base File was never mutated
        const verifyBase = await client.openFromFile("/zc_verify", file, {
          storage: "blob",
          readOnly: true,
        });
        const baseCount = (await verifyBase.query("MATCH (?p :Person) RETURN COUNT(?p)"))
          .at(0)
          .at(0);
        await verifyBase.close();

        return {
          roStorage,
          roFlag,
          roRows,
          roWriteRejected,
          cowStorage,
          rolledBack,
          cowNames,
          cowIntegrity,
          baseCount,
        };
      } finally {
        await client.close();
      }
    });

    assert.equal(res.roStorage, "blob");
    assert.equal(res.roFlag, true);
    assert.equal(res.roRows.length, 1);
    assert.equal(res.roRows[0]["a.name"], "Alice");
    assert.equal(res.roRows[0]["b.name"], "Bob");
    assert.equal(res.roWriteRejected, true);

    assert.equal(res.cowStorage, "blob");
    assert.equal(res.rolledBack, true);
    assert.deepEqual(res.cowNames, ["Alice", "Bob", "Charlie"]);
    assert.deepEqual(res.cowIntegrity, []);
    assert.equal(res.baseCount, 2);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] zero-copy openFromFiles mounts graph.db with tensors for vector search and CoW tensor updates`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });

    const res = await page.evaluate(async () => {
      const { createClient, Tensor } = window.tucodb;
      const client = await createClient();
      try {
        // Seed a graph with dense float32 tensors and export all folder files (graph.db alone)
        const seed = await client.create("/seed_tensor_folder", { storage: "memory" });
        await seed.execute(
          `INSERT
            (d1 :Doc {title: "alpha", emb: $v1}),
            (d2 :Doc {title: "beta",  emb: $v2})`,
          { v1: new Tensor([1, 0, 0]), v2: new Tensor([0, 1, 0]) },
        );
        const bundle = await seed.exportBundle();
        await seed.close();

        const fileNames = Object.keys(bundle);
        const files = fileNames.map(
          (name) => new File([bundle[name]], name, { type: "application/octet-stream" }),
        );

        // Open the multi-file folder zero-copy (CoW) directly from File[]
        const db = await client.openFromFiles("/zc_tensors", files, { storage: "blob" });

        const topBefore = (
          await db.query(
            `MATCH (?d :Doc)
             RETURN ?d.title, DOT_PRODUCT(?d.emb, $q) AS ?sim
             ORDER BY ?sim DESC`,
            { q: new Tensor([0.95, 0.05, 0]) },
          )
        ).toObjects();

        // Insert a new tensor via CoW overlay, plus roll back another tensor insert
        await db.execute('INSERT (d3 :Doc {title: "gamma", emb: $v3})', {
          v3: new Tensor([0, 0, 1]),
        });
        let rolledBack = false;
        try {
          await db.transaction(async (tx) => {
            await tx.execute('INSERT (d4 :Doc {title: "ghost", emb: $v4})', {
              v4: new Tensor([0.5, 0.5, 0.5]),
            });
            throw new Error("abort_tensor_tx");
          });
        } catch {
          rolledBack = true;
        }

        const topAfter = (
          await db.query(
            `MATCH (?d :Doc)
             RETURN ?d.title, DOT_PRODUCT(?d.emb, $q) AS ?sim
             ORDER BY ?sim DESC`,
            { q: new Tensor([0, 0, 1]) },
          )
        ).toObjects();
        const integrity = await db.checkIntegrity();
        const storage = db.storage;
        await db.close();

        return { fileNames, storage, topBefore, rolledBack, topAfter, integrity };
      } finally {
        await client.close();
      }
    });

    assert.ok(res.fileNames.includes("graph.db"));
    assert.deepEqual(res.fileNames, ["graph.db"]);
    assert.equal(res.storage, "blob");
    assert.equal(res.topBefore.length, 2);
    assert.equal(res.topBefore[0]["d.title"], "alpha");
    assert.equal(res.rolledBack, true);
    assert.equal(res.topAfter.length, 3);
    assert.equal(res.topAfter[0]["d.title"], "gamma");
    assert.deepEqual(res.integrity, []);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});

test(`[${browserName}] importQm reads a File in pieces, also gzipped, sorts it on disk and reports progress`, async () => {
  const context = await newContext();
  try {
    const { page, pageErrors } = await openHarness(context, { coi: false });
    const result = await page.evaluate(async (dir) => {
      const { createClient } = window.tucodb;
      // 200k nodes with 3 properties each: more records than an import keeps in memory.
      const parts = [];
      for (let i = 0; i < 200_000; i++) {
        parts.push(`n${i} :P a:${(i * 7919) % 200_000} b:${i % 97} c:"a longer text, number ${i % 5000}"\nn${i} -> n${(i * 31) % 200_000} :T\n`);
      }
      const plain = new Blob(parts);
      const gz = await new Response(plain.stream().pipeThrough(new CompressionStream("gzip"))).blob();
      const bad = new Blob([await gz.slice(0, gz.size / 2).arrayBuffer()]);

      const out = {};
      for (const [name, file, storage] of [["opfs", plain, "opfs"], ["opfsGz", gz, "opfs"], ["memoryGz", gz, "memory"]]) {
        const client = await createClient({ opfsPoolDir: `${dir}_${name}`, opfsPoolCapacity: 8 });
        try {
          const seen = [];
          const { db, summary } = await client.importQmAndOpen(file, "/big", { storage, onProgress: (p) => seen.push(p) });
          const found = (await db.query("MATCH (?n :P) WHERE ?n.a = 77 RETURN COUNT(*) AS ?c")).toObjects();
          const reads = seen.filter((p) => p.phase === "read");
          const builds = seen.filter((p) => p.phase === "build");
          out[name] = {
            nodes: summary.nodeCount, edges: summary.edgeCount, errors: summary.parsingErrors,
            found: Number(found[0]["c"] ?? Object.values(found[0])[0]),
            integrity: await db.checkIntegrity(),
            readAll: reads.at(-1).done === file.size && reads.every((p) => p.total === file.size),
            inOrder: seen.findIndex((p) => p.phase === "build") >= reads.length - 1,
            built: builds.map((p) => p.done), of: builds[0].total,
          };
          await db.close();
        } finally {
          await client.close();
        }
      }

      // A cut file fails, and leaves the place free for another try.
      const client = await createClient({ opfsPoolDir: `${dir}_bad`, opfsPoolCapacity: 8 });
      try {
        out.cut = await client.importQm(bad, "/big", { storage: "opfs" }).then(() => "imported", () => "failed");
        out.retry = (await client.importQm(new Blob(["a :N\n"]), "/big", { storage: "opfs" })).nodeCount;
      } finally {
        await client.close();
      }
      return out;
    }, `e2e_pieces_${Date.now()}`);

    for (const name of ["opfs", "opfsGz", "memoryGz"]) {
      const r = result[name];
      assert.deepEqual([r.nodes, r.edges, r.errors, r.found], [200_000, 200_000, 0, 1], name);
      assert.deepEqual(r.integrity, [], name);
      assert.ok(r.readAll && r.inOrder, `${name}: ${JSON.stringify(r)}`);
      assert.deepEqual(r.built, Array.from({ length: r.of + 1 }, (_, i) => i), name);
    }
    assert.equal(result.cut, "failed");
    assert.equal(result.retry, 1);
    assert.deepEqual(pageErrors, []);
  } finally {
    await context.close();
  }
});
