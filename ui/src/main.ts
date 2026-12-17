import {
  connect,
  DatabaseError,
  Tensor,
  decodeValue,
  type Params,
  type QueryValue,
  type RemoteDatabase,
} from "../../bindings/client-ts/src/index.js";
import { renderGraph } from "./graph.js";
import { attachAutocomplete, type SchemaSuggestions } from "./autocomplete.js";

const $ = <T extends HTMLElement = HTMLElement>(id: string): T =>
  document.getElementById(id) as T;

const state = {
  token: sessionStorage.getItem("hupaludb.token") ?? "",
  database: sessionStorage.getItem("hupaludb.database") ?? "default",
  client: null as RemoteDatabase | null,
  readOnly: false,
  authEnabled: false,
  mode: "single",
  controller: null as AbortController | null,
  lastResult: null as { columns: string[]; rows: QueryValue[][] } | null,
  lastRaw: null as { columns: string[]; rows: unknown[][] } | null,
  lastPlan: "" as string,
  view: "table",
  schema: { labels: [], keys: [] } as SchemaSuggestions,
};

function client(): RemoteDatabase {
  if (!state.client) {
    state.client = connect(location.origin, {
      database: state.database,
      authToken: state.token || undefined,
    });
  }
  return state.client;
}

function resetClient(): void {
  state.client?.close();
  state.client = null;
}

function setStatus(text: string, kind: "ok" | "err" | "" = ""): void {
  const el = $("conn-status");
  el.textContent = text;
  el.className = `badge ${kind}`;
}

function errorMessage(e: unknown): string {
  if (e instanceof DatabaseError) return `${e.name}: ${e.message}`;
  return String(e);
}

// --- value formatting ---

function formatCell(v: QueryValue): string {
  if (v === null) return "NULL";
  if (v instanceof Tensor) return v.toString();
  if (v instanceof Uint8Array) return "0x" + Array.from(v, (b) => b.toString(16).padStart(2, "0")).join("");
  if (v instanceof Date) return v.toISOString();
  if (typeof v === "bigint") return v.toString();
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

function jsonReplacer(_k: string, v: unknown): unknown {
  if (typeof v === "bigint") return v.toString();
  if (v instanceof Tensor) return v.toArray();
  if (v instanceof Uint8Array) return "0x" + Array.from(v, (b) => b.toString(16).padStart(2, "0")).join("");
  return v;
}

// --- tabs ---

function switchTab(name: string): void {
  document.querySelectorAll(".tab").forEach((t) =>
    t.classList.toggle("active", (t as HTMLElement).dataset.tab === name),
  );
  document.querySelectorAll(".tab-panel").forEach((p) =>
    p.classList.toggle("active", p.id === `tab-${name}`),
  );
  if (name === "graphs") void refreshGraphs();
  if (name === "tokens") void refreshTokens();
}

// --- studio ---

function renderResult(): void {
  const result = $("result");
  result.innerHTML = "";
  if (state.view === "explain") {
    const pre = document.createElement("pre");
    pre.textContent = state.lastPlan || "(no plan — run Explain)";
    result.append(pre);
    return;
  }
  if (state.view === "graph") {
    if (!state.lastRaw) {
      result.innerHTML = '<pre class="muted">Run a query to see results.</pre>';
      return;
    }
    renderGraph(result, state.lastRaw.rows);
    return;
  }
  if (!state.lastResult) {
    result.innerHTML = '<pre class="muted">Run a query to see results.</pre>';
    return;
  }
  const { columns, rows } = state.lastResult;
  if (state.view === "json") {
    const pre = document.createElement("pre");
    pre.textContent = JSON.stringify(
      rows.map((r) => Object.fromEntries(columns.map((c, i) => [c, r[i]]))),
      jsonReplacer,
      2,
    );
    result.append(pre);
    return;
  }
  const table = document.createElement("table");
  const thead = document.createElement("thead");
  const hr = document.createElement("tr");
  for (const c of columns) {
    const th = document.createElement("th");
    th.textContent = c;
    hr.append(th);
  }
  thead.append(hr);
  table.append(thead);
  const tbody = document.createElement("tbody");
  for (const row of rows) {
    const tr = document.createElement("tr");
    for (const cell of row) {
      const td = document.createElement("td");
      td.textContent = formatCell(cell);
      tr.append(td);
    }
    tbody.append(tr);
  }
  table.append(tbody);
  result.append(table);
}

function parseParams(): Params | undefined {
  const raw = $<HTMLTextAreaElement>("params").value.trim();
  if (!raw) return undefined;
  return JSON.parse(raw) as Params;
}

function pushHistory(mql: string): void {
  const hist: string[] = JSON.parse(sessionStorage.getItem("hupaludb.history") ?? "[]");
  const next = [mql, ...hist.filter((h) => h !== mql)].slice(0, 30);
  sessionStorage.setItem("hupaludb.history", JSON.stringify(next));
  renderHistory();
}

function renderHistory(): void {
  const ul = $("history");
  ul.innerHTML = "";
  const hist: string[] = JSON.parse(sessionStorage.getItem("hupaludb.history") ?? "[]");
  for (const mql of hist) {
    const li = document.createElement("li");
    li.textContent = mql;
    li.title = mql;
    li.onclick = () => {
      $<HTMLTextAreaElement>("mql").value = mql;
    };
    ul.append(li);
  }
}

async function runQuery(): Promise<void> {
  const mql = $<HTMLTextAreaElement>("mql").value.trim();
  if (!mql) return;
  state.controller = new AbortController();
  $<HTMLButtonElement>("cancel").disabled = false;
  $("elapsed").textContent = "running…";
  const started = performance.now();
  try {
    const raw = await client().queryRaw(mql, parseParams(), { signal: state.controller.signal });
    state.lastRaw = raw;
    state.lastResult = { columns: raw.columns, rows: raw.rows.map((r) => r.map(decodeValue)) };
    state.lastPlan = "";
    $("elapsed").textContent = `${raw.rows.length} row(s) · ${(performance.now() - started).toFixed(1)} ms`;
    pushHistory(mql);
    setView("table");
  } catch (e) {
    $("elapsed").textContent = "";
    $("result").innerHTML = `<pre class="message">${escapeHtml(errorMessage(e))}</pre>`;
  } finally {
    $<HTMLButtonElement>("cancel").disabled = true;
    state.controller = null;
  }
}

async function runExplain(analyze: boolean): Promise<void> {
  const mql = $<HTMLTextAreaElement>("mql").value.trim();
  if (!mql) return;
  try {
    const report = await client().explain(mql, parseParams(), { analyze });
    state.lastPlan = report.text;
    setView("explain");
  } catch (e) {
    $("result").innerHTML = `<pre class="message">${escapeHtml(errorMessage(e))}</pre>`;
  }
}

function setView(view: string): void {
  state.view = view;
  document.querySelectorAll(".view").forEach((v) =>
    v.classList.toggle("active", (v as HTMLElement).dataset.view === view),
  );
  renderResult();
}

function escapeHtml(s: string): string {
  return s.replace(/[&<>]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" })[c] as string);
}

// --- graphs & schema ---

async function refreshDbSelector(): Promise<void> {
  const select = $<HTMLSelectElement>("db-select");
  let names = [state.database];
  try {
    const dbs = await client().listDatabases();
    if (dbs.length) names = dbs.map((d) => d.name);
  } catch {
    /* single-graph or restricted token: keep current */
  }
  select.innerHTML = "";
  for (const name of names) {
    const opt = document.createElement("option");
    opt.value = name;
    opt.textContent = name;
    opt.selected = name === state.database;
    select.append(opt);
  }
}

async function refreshGraphs(): Promise<void> {
  const list = $("db-list");
  list.innerHTML = "";
  try {
    const dbs = await client().listDatabases();
    for (const d of dbs) {
      const li = document.createElement("li");
      li.className = d.name === state.database ? "selected" : "";
      const label = document.createElement("span");
      label.textContent = `${d.name}${d.readOnly ? " (read-only)" : ""}`;
      li.append(label);
      li.onclick = () => selectDatabase(d.name);
      list.append(li);
    }
  } catch (e) {
    list.innerHTML = `<li class="muted">${escapeHtml(errorMessage(e))}</li>`;
  }
  await refreshStatsSchema();
}

async function refreshStatsSchema(): Promise<void> {
  try {
    const stats = await client().stats();
    $("stats").textContent = JSON.stringify(stats, null, 2);
  } catch (e) {
    $("stats").textContent = errorMessage(e);
  }
  const schemaEl = $("schema");
  schemaEl.innerHTML = "";
  try {
    const schema = await client().schema();
    const group = (title: string, chips: string[]): void => {
      const div = document.createElement("div");
      div.className = "group";
      const h = document.createElement("strong");
      h.textContent = `${title} (${chips.length})`;
      div.append(h);
      div.append(document.createElement("br"));
      for (const c of chips) {
        const span = document.createElement("span");
        span.className = "chip";
        span.textContent = c;
        div.append(span);
      }
      schemaEl.append(div);
    };
    group("Labels", schema.labels.map((l) => `${l.name} · ${l.nodeCount}n/${l.edgeCount}e`));
    group("Property keys", schema.propertyKeys.map((k) => k.name));
    group("Tensors", schema.tensors.map((t) => `${t.keyName} ${t.dtype}[${t.dim}]`));
    group("Secondary indexes", schema.secondaryIndexes.map((i) => `${i.name} (${i.kind})`));
  } catch (e) {
    schemaEl.textContent = errorMessage(e);
  }
}

async function refreshSchemaCache(): Promise<void> {
  try {
    const schema = await client().schema();
    state.schema = {
      labels: schema.labels.map((l) => l.name),
      keys: schema.propertyKeys.map((k) => k.name),
    };
  } catch {
    state.schema = { labels: [], keys: [] };
  }
}

function selectDatabase(name: string): void {
  state.database = name;
  sessionStorage.setItem("hupaludb.database", name);
  resetClient();
  void refreshDbSelector();
  void refreshGraphs();
  void refreshSchemaCache();
}

function graphMessage(text: string): void {
  $("graph-message").textContent = text;
}

async function createDatabase(): Promise<void> {
  const name = $<HTMLInputElement>("new-db-name").value.trim();
  if (!name) return;
  try {
    await client().createDatabase(name);
    graphMessage(`Created '${name}'.`);
    selectDatabase(name);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function importQm(): Promise<void> {
  const file = $<HTMLInputElement>("import-file").files?.[0];
  if (!file) return graphMessage("Choose a .qm file first.");
  const name = $<HTMLInputElement>("new-db-name").value.trim() || file.name.replace(/\.qm$/, "");
  try {
    const data = new Uint8Array(await file.arrayBuffer());
    const summary = await client().importQm(name, data);
    graphMessage(`Imported '${name}': ${JSON.stringify(summary.summary ?? summary)}`);
    selectDatabase(name);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function downloadSnapshot(): Promise<void> {
  try {
    const data = await client().downloadSnapshot(state.database);
    const blob = new Blob([data.slice().buffer as ArrayBuffer], { type: "application/x-tar" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${state.database}.tar`;
    a.click();
    URL.revokeObjectURL(a.href);
    graphMessage(`Downloaded snapshot of '${state.database}'.`);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function uploadSnapshot(): Promise<void> {
  const file = $<HTMLInputElement>("snapshot-file").files?.[0];
  if (!file) return graphMessage("Choose a snapshot .tar file first.");
  const name = $<HTMLInputElement>("new-db-name").value.trim() || file.name.replace(/\.tar$/, "");
  try {
    const data = new Uint8Array(await file.arrayBuffer());
    await client().uploadSnapshot(name, data);
    graphMessage(`Restored snapshot into '${name}'.`);
    selectDatabase(name);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function deleteDatabase(): Promise<void> {
  if (!confirm(`Delete graph '${state.database}'? This cannot be undone.`)) return;
  try {
    await client().deleteDatabase(state.database);
    graphMessage(`Deleted '${state.database}'.`);
    selectDatabase("default");
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function checkIntegrity(): Promise<void> {
  try {
    const problems = await client().checkIntegrity();
    graphMessage(problems.length ? problems.join("\n") : "Integrity OK — no problems found.");
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

// --- tokens ---

async function refreshTokens(): Promise<void> {
  const list = $("token-list");
  list.innerHTML = "";
  try {
    const tokens = await client().listTokens();
    for (const t of tokens) {
      const li = document.createElement("li");
      const label = document.createElement("span");
      label.textContent = `${t.label} · ${t.role} · [${t.graphs.join(", ")}]`;
      const revoke = document.createElement("button");
      revoke.className = "danger";
      revoke.textContent = "Revoke";
      revoke.onclick = async () => {
        try {
          await client().revokeToken(t.id);
          void refreshTokens();
        } catch (e) {
          graphMessage(errorMessage(e));
        }
      };
      li.append(label, revoke);
      list.append(li);
    }
    if (!tokens.length) list.innerHTML = '<li class="muted">No tokens.</li>';
  } catch (e) {
    list.innerHTML = `<li class="muted">${escapeHtml(errorMessage(e))}</li>`;
  }
}

async function mintToken(): Promise<void> {
  const label = $<HTMLInputElement>("token-label").value.trim() || "token";
  const role = $<HTMLSelectElement>("token-role").value as "admin" | "read-write" | "read-only";
  const graphsRaw = $<HTMLInputElement>("token-graphs").value.trim();
  const graphs = graphsRaw ? graphsRaw.split(",").map((g) => g.trim()) : ["*"];
  try {
    const minted = await client().mintToken(label, role, graphs);
    $("token-secret").textContent = `Copy now (shown once):\n${minted.token}`;
    $<HTMLInputElement>("token-label").value = "";
    void refreshTokens();
  } catch (e) {
    $("token-secret").textContent = errorMessage(e);
  }
}

// --- auth / init ---

function promptToken(): void {
  const dialog = $<HTMLDialogElement>("token-dialog");
  $<HTMLInputElement>("token-input").value = state.token;
  dialog.showModal();
}

async function init(): Promise<void> {
  try {
    const resp = await fetch(`${location.origin}/v1/health`);
    const health = (await resp.json()) as {
      auth_enabled?: boolean;
      read_only?: boolean;
      mode?: string;
      version?: string;
    };
    state.authEnabled = Boolean(health.auth_enabled);
    state.readOnly = Boolean(health.read_only);
    state.mode = health.mode ?? "single";
    if (state.authEnabled && !state.token) {
      promptToken();
    }
    await client().ready();
    setStatus(`v${health.version ?? "?"} · ${state.mode}${state.readOnly ? " · read-only" : ""}`, "ok");
    await refreshDbSelector();
    void refreshSchemaCache();
    renderHistory();
    renderResult();
  } catch (e) {
    setStatus("connection failed", "err");
    $("result").innerHTML = `<pre class="message">${escapeHtml(errorMessage(e))}</pre>`;
  }
}

function wire(): void {
  document.querySelectorAll(".tab").forEach((t) =>
    t.addEventListener("click", () => switchTab((t as HTMLElement).dataset.tab as string)),
  );
  document.querySelectorAll(".view").forEach((v) =>
    v.addEventListener("click", () => setView((v as HTMLElement).dataset.view as string)),
  );
  $("run").onclick = () => void runQuery();
  $("cancel").onclick = () => state.controller?.abort();
  $("explain").onclick = () => void runExplain(false);
  $("explain-analyze").onclick = () => void runExplain(true);
  $<HTMLTextAreaElement>("mql").addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") void runQuery();
  });
  attachAutocomplete($<HTMLTextAreaElement>("mql"), () => state.schema);
  $<HTMLSelectElement>("db-select").onchange = (e) =>
    selectDatabase((e.target as HTMLSelectElement).value);
  $("token-btn").onclick = promptToken;
  $("token-save").onclick = () => {
    state.token = $<HTMLInputElement>("token-input").value.trim();
    sessionStorage.setItem("hupaludb.token", state.token);
    resetClient();
    void init();
  };
  $("create-db").onclick = () => void createDatabase();
  $("import-db").onclick = () => void importQm();
  $("snapshot-download").onclick = () => void downloadSnapshot();
  $("snapshot-upload").onclick = () => void uploadSnapshot();
  $("delete-db").onclick = () => void deleteDatabase();
  $("integrity").onclick = () => void checkIntegrity();
  $("mint-token").onclick = () => void mintToken();
}

wire();
void init();