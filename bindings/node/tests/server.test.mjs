import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { gzipSync } from "node:zlib";

import { Database, Server, create, importFile, importFileAsync, serve, ui } from "../index.mjs";

test("embedded Server with Admin UI, nested namespaces, and compressed .qm.gz import", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "tucodb-node-srv-"));
  const dataDir = path.join(dir, "data");
  const srv = ui({ dataDir, port: 0, adminToken: "adm", openBrowser: false });
  try {
    assert.equal(srv.isRunning, true);
    assert.equal(srv.uiEnabled, true);
    assert.equal(srv.uiUrl, `${srv.url}/ui/`);

    // Admin UI assets served cleanly
    const uiResp = await fetch(srv.uiUrl);
    assert.equal(uiResp.status, 200);
    const html = await uiResp.text();
    assert.match(html, /TucoDB/);
    assert.match(html, /Namespaces/);

    const jsResp = await fetch(`${srv.url}/ui/app.js`);
    assert.equal(jsResp.status, 200);
    assert.ok((await jsResp.text()).length > 1000);

    // Create nested namespace and stream-import a gzipped .qm file
    const headers = { Authorization: "Bearer adm" };
    const mkNs = await fetch(`${srv.url}/v1/namespaces`, {
      method: "POST",
      headers: { ...headers, "Content-Type": "application/json" },
      body: JSON.stringify({ name: "org/team" }),
    });
    assert.equal(mkNs.status, 201);

    const qm = 'A :Person name:"Ada"\nB :Person name:"Alan"\nA -> B :KNOWS\n';
    const gz = gzipSync(Buffer.from(qm, "utf8"));
    const imp = await fetch(`${srv.url}/v1/dbs/org/team/people/import`, {
      method: "POST",
      headers: { ...headers, "Content-Type": "application/gzip" },
      body: gz,
    });
    assert.equal(imp.status, 201);
    const impJson = await imp.json();
    assert.equal(impJson.name, "org/team/people");
    assert.equal(impJson.namespace, "org/team");
    assert.equal(impJson.summary.node_count, 2);

    const qr = await fetch(`${srv.url}/v1/dbs/org/team/people/query`, {
      method: "POST",
      headers: { ...headers, "Content-Type": "text/plain" },
      body: "MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name",
    });
    assert.equal(qr.status, 200);
    assert.equal(await qr.text(), "?a.name,?b.name\nAda,Alan\n");
  } finally {
    srv.stop();
    srv.stop(); // idempotent
    assert.equal(srv.isRunning, false);
    rmSync(dir, { recursive: true, force: true });
  }
});

test("embedded Server shares an already-open Database handle and releases locks", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "tucodb-node-shared-"));
  const dbPath = path.join(dir, "g");
  try {
    const db = create(dbPath);
    db.execute('INSERT (N1 :Person {name: "Ada"})');
    const srv = serve(db, { port: 0, ui: true });
    try {
      const r1 = await fetch(`${srv.url}/v1/query`, {
        method: "POST",
        headers: { Accept: "application/json", "Content-Type": "application/json" },
        body: JSON.stringify({ mql: "MATCH (?p :Person) RETURN ?p.name" }),
      });
      assert.equal(r1.status, 200);
      assert.deepEqual((await r1.json()).rows, [["Ada"]]);

      // In-process mutation immediately visible via HTTP (shared Arc<Database>)
      db.execute('INSERT (N2 :Person {name: "Alan"})');
      const r2 = await fetch(`${srv.url}/v1/query`, {
        method: "POST",
        headers: { Accept: "application/json", "Content-Type": "application/json" },
        body: JSON.stringify({ mql: "MATCH (?p :Person) RETURN ?p.name ORDER BY ?p.name" }),
      });
      assert.deepEqual((await r2.json()).rows, [["Ada"], ["Alan"]]);
    } finally {
      srv.stop();
    }
    assert.equal(db.isClosed, false);
    db.close();

    // Server owning a path releases the OS lock cleanly on stop()
    const owned = new Server(dbPath, { port: 0 });
    owned.stop();
    const reopened = Database.open(dbPath);
    assert.equal(reopened.query("MATCH (?p :Person) RETURN ?p").length, 2);
    reopened.close();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("importFile and importFileAsync transparently decompress .qm.gz", async () => {
  const dir = mkdtempSync(path.join(tmpdir(), "tucodb-node-gz-"));
  try {
    const qm = 'A :Person name:"Ada"\nB :Person name:"Alan"\nA -> B :KNOWS\n';
    const gzPath = path.join(dir, "graph.qm.gz");
    writeFileSync(gzPath, gzipSync(Buffer.from(qm, "utf8")));

    const outSync = path.join(dir, "db_sync");
    const sumSync = importFile(gzPath, outSync);
    assert.equal(sumSync.nodeCount, 2);
    assert.equal(sumSync.edgeCount, 1);

    const outAsync = path.join(dir, "db_async");
    const sumAsync = await importFileAsync(gzPath, outAsync);
    assert.equal(sumAsync.nodeCount, 2);
    assert.equal(sumAsync.edgeCount, 1);

    const db = Database.open(outAsync, { readOnly: true });
    assert.deepEqual(
      db.query("MATCH (?a :Person)-[:KNOWS]->(?b :Person) RETURN ?a.name, ?b.name").toObjects(),
      [{ "a.name": "Ada", "b.name": "Alan" }],
    );
    db.close();
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
