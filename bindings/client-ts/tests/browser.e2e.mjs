import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import http from "node:http";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium, firefox, webkit } from "playwright";

import { connect } from "../dist/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const clientRoot = path.resolve(__dirname, "..");
const REPO_ROOT = path.resolve(__dirname, "..", "..", "..");
const ADMIN_TOKEN = "test-admin-token";

const QM = `N1 :Person name:"Ada" age:36 big:9007199254740999 emb:tensor([1.0, 0.5, -0.25])
N2 :Person name:"Alan" age:41 big:42 emb:tensor([0.0, 1.0, 0.0])
`;

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".map": "application/json",
};

function serverBin() {
  const name = process.platform === "win32" ? "hupaludb-server.exe" : "hupaludb-server";
  return path.join(REPO_ROOT, "target", "debug", name);
}

function spawnServer(dataDir) {
  return new Promise((resolve, reject) => {
    const child = spawn(serverBin(), [
      "--data-dir",
      dataDir,
      "--port",
      "0",
      "--admin-token",
      ADMIN_TOKEN,
      "--cors-origin",
      "*",
    ]);
    let line = "";
    const onData = (chunk) => {
      line += chunk.toString();
      const nl = line.indexOf("\n");
      if (nl >= 0) {
        child.stdout.off("data", onData);
        const tok = line.slice(0, nl).split(/\s+/).find((t) => t.startsWith("http://"));
        if (tok) resolve({ child, url: tok });
        else reject(new Error(`no URL in banner: ${line}`));
      }
    };
    child.stdout.on("data", onData);
    child.on("error", reject);
  });
}

function startStaticServer() {
  const server = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      const resolved = path.resolve(clientRoot, `.${decodeURIComponent(url.pathname)}`);
      if (!resolved.startsWith(clientRoot)) {
        res.writeHead(403).end("Forbidden");
        return;
      }
      const data = await readFile(resolved);
      res.writeHead(200, { "Content-Type": MIME[path.extname(resolved)] ?? "application/octet-stream" });
      res.end(data);
    } catch {
      res.writeHead(404).end("Not found");
    }
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve(server));
  });
}

let tempRoot;
let apiProc;
let apiUrl;
let staticServer;
let staticUrl;
let browser;

before(async () => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "hupaludb-ts-browser-"));
  const spawned = await spawnServer(path.join(tempRoot, "data"));
  apiProc = spawned.child;
  apiUrl = spawned.url;
  const admin = connect(apiUrl, { authToken: ADMIN_TOKEN });
  await admin.ready();
  await admin.importQm("g", new TextEncoder().encode(QM));
  admin.close();

  staticServer = await startStaticServer();
  staticUrl = `http://127.0.0.1:${staticServer.address().port}`;

  const kind = process.env.PLAYWRIGHT_BROWSER ?? "chromium";
  const launcher = { chromium, firefox, webkit }[kind] ?? chromium;
  browser = await launcher.launch();
});

after(async () => {
  if (browser) await browser.close();
  if (staticServer) await new Promise((r) => staticServer.close(r));
  if (apiProc) {
    apiProc.kill("SIGTERM");
    await new Promise((r) => apiProc.once("exit", r));
  }
  if (tempRoot) rmSync(tempRoot, { recursive: true, force: true });
});

test("TS client runs in a real browser against a live server", async () => {
  const page = await browser.newPage();
  const target = `${staticUrl}/tests/browser_harness.html?api=${encodeURIComponent(apiUrl)}&token=${ADMIN_TOKEN}`;
  await page.goto(target);
  await page.waitForFunction(() => window.__result !== undefined, null, { timeout: 30_000 });
  const result = await page.evaluate(() => window.__result);
  await page.close();

  assert.equal(result.ok, true, result.error);
  assert.equal(result.name, "Ada");
  assert.equal(result.big, "9007199254740999");
  assert.equal(result.embIsTensor, true);
  assert.deepEqual(result.emb, [1.0, 0.5, -0.25]);
  assert.deepEqual(result.streamed, ["Ada", "Alan"]);
  assert.equal(result.created, 1);
});