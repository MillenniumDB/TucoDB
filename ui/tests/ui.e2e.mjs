import assert from "node:assert/strict";
import { spawn, execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

import { chromium } from "playwright";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..", "..");

const QM = `N1 :Person name:"Ada" age:36
N2 :Person name:"Alan" age:41
N1 -> N2 :KNOWS since:2020
`;

function bin(name) {
  const exe = process.platform === "win32" ? `${name}.exe` : name;
  return path.join(REPO_ROOT, "target", "debug", exe);
}

let tempRoot;
let proc;
let url;
let browser;

function spawnServer(dbDir) {
  return new Promise((resolve, reject) => {
    const child = spawn(bin("tucodb"), ["serve", "--ui", "--port", "0", dbDir]);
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
    child.on("exit", (code) => reject(new Error(`server exited early (${code}): ${line}`)));
  });
}

before(async () => {
  tempRoot = mkdtempSync(path.join(tmpdir(), "tucodb-ui-"));
  const dbDir = path.join(tempRoot, "g");
  const qmFile = path.join(tempRoot, "data.qm");
  writeFileSync(qmFile, QM);
  execFileSync(bin("tucodb"), ["import", qmFile, dbDir], { stdio: "ignore" });

  const spawned = await spawnServer(dbDir);
  proc = spawned.child;
  url = spawned.url;

  // The server must be built with the `ui` feature.
  const resp = await fetch(`${url}/ui`);
  assert.equal(resp.status, 200, "server not serving /ui — build with `cargo build --bin tucodb` (default features include `ui`)");

  browser = await chromium.launch();
});

after(async () => {
  if (browser) await browser.close();
  if (proc) {
    proc.kill("SIGTERM");
    await new Promise((r) => proc.once("exit", r));
  }
  if (tempRoot) rmSync(tempRoot, { recursive: true, force: true });
});

test("Admin UI loads and runs a query against the live server", async () => {
  const page = await browser.newPage();
  await page.goto(`${url}/ui`);
  await page.waitForSelector("#conn-status.ok", { timeout: 15_000 });

  await page.fill("#mql", "MATCH (?p :Person) RETURN ?p.name, ?p.age");
  await page.click("#run");
  await page.waitForSelector("#result table tbody tr", { timeout: 15_000 });
  const text = await page.textContent("#result table");
  assert.ok(text.includes("Ada"), `expected Ada in result: ${text}`);
  assert.ok(text.includes("Alan"));
  await page.close();
});

test("Admin UI Explain view renders a plan", async () => {
  const page = await browser.newPage();
  await page.goto(`${url}/ui`);
  await page.waitForSelector("#conn-status.ok", { timeout: 15_000 });
  await page.fill("#mql", "MATCH (?p :Person) RETURN ?p.name");
  await page.click("#explain");
  await page.waitForSelector("#result pre", { timeout: 15_000 });
  const plan = await page.textContent("#result pre");
  assert.ok(plan.length > 0);
  await page.close();
});

test("Admin UI Graphs tab shows stats and schema", async () => {
  const page = await browser.newPage();
  await page.goto(`${url}/ui`);
  await page.waitForSelector("#conn-status.ok", { timeout: 15_000 });
  await page.click('.tab[data-tab="graphs"]');
  await page.waitForSelector("#schema .chip", { timeout: 15_000 });
  const schema = await page.textContent("#schema");
  assert.ok(schema.includes("Person"), `expected Person label in schema: ${schema}`);
  const stats = await page.textContent("#stats");
  assert.ok(stats.includes("nodeCount"));
  await page.close();
});

test("Admin UI Graph view renders nodes and edges from a path result", async () => {
  const page = await browser.newPage();
  await page.goto(`${url}/ui`);
  await page.waitForSelector("#conn-status.ok", { timeout: 15_000 });
  await page.fill("#mql", "MATCH (?a :Person)=[ANY SHORTEST ?p :KNOWS+]=>(?b) RETURN ?p");
  await page.click("#run");
  await page.waitForSelector("#result table tbody tr", { timeout: 15_000 });
  await page.click('.view[data-view="graph"]');
  await page.waitForSelector(".graph-canvas .graph-node", { timeout: 15_000 });
  const nodeCount = await page.locator(".graph-node").count();
  const edgeCount = await page.locator(".graph-edge").count();
  assert.ok(nodeCount >= 2, `expected >=2 graph nodes, got ${nodeCount}`);
  assert.ok(edgeCount >= 1, `expected >=1 graph edge, got ${edgeCount}`);
  await page.close();
});

test("Admin UI autocomplete suggests labels from the schema", async () => {
  const page = await browser.newPage();
  await page.goto(`${url}/ui`);
  await page.waitForSelector("#conn-status.ok", { timeout: 15_000 });
  // Wait for the schema cache to populate, then type a label prefix after ':'.
  await page.waitForTimeout(500);
  await page.click("#mql");
  await page.type("#mql", "MATCH (?p :Per");
  await page.waitForSelector(".autocomplete-item", { timeout: 15_000 });
  const suggestions = await page.textContent(".autocomplete");
  assert.ok(suggestions.includes("Person"), `expected Person suggestion: ${suggestions}`);
  // Accept the suggestion with Enter and confirm it was inserted.
  await page.keyboard.press("Enter");
  const value = await page.inputValue("#mql");
  assert.ok(value.includes(":Person"), `expected ':Person' in editor: ${value}`);
  await page.close();
});