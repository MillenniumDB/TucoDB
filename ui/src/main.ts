import {
  connect,
  DatabaseError,
  Tensor,
  decodeValue,
  type DatabaseEntry,
  type Params,
  type QueryValue,
  type RemoteDatabase,
} from "../../bindings/client-ts/src/index.js";
import { renderGraph } from "./graph.js";
import { attachAutocomplete, type SchemaSuggestions } from "./autocomplete.js";

const $ = <T extends HTMLElement = HTMLElement>(id: string): T =>
  document.getElementById(id) as T;

function namespaceOf(fullName: string): string {
  const idx = fullName.lastIndexOf("/");
  return idx >= 0 ? fullName.slice(0, idx) : "";
}

function shortNameOf(fullName: string): string {
  const idx = fullName.lastIndexOf("/");
  return idx >= 0 ? fullName.slice(idx + 1) : fullName;
}

function displayNs(ns: string): string {
  return ns || "default";
}

const initialDb = sessionStorage.getItem("tucodb.database") ?? "default";

const state = {
  token: sessionStorage.getItem("tucodb.token") ?? "",
  database: initialDb,
  namespace: sessionStorage.getItem("tucodb.namespace") ?? namespaceOf(initialDb),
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
  const hist: string[] = JSON.parse(sessionStorage.getItem("tucodb.history") ?? "[]");
  const next = [mql, ...hist.filter((h) => h !== mql)].slice(0, 30);
  sessionStorage.setItem("tucodb.history", JSON.stringify(next));
  renderHistory();
}

function renderHistory(): void {
  const ul = $("history");
  ul.innerHTML = "";
  const hist: string[] = JSON.parse(sessionStorage.getItem("tucodb.history") ?? "[]");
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

function updateNamespaceLabels(): void {
  const label = displayNs(state.namespace);
  $("selected-ns-label").textContent = label;
  $("target-ns-create").textContent = label;
  $("target-ns-import").textContent = label;
  $("target-ns-restore").textContent = label;
  $("selected-db-label").textContent = state.database;

  const isMultiWritable = state.mode === "multi" && !state.readOnly;
  $("ns-mode-hint").textContent = state.mode === "single" ? "single-graph" : "";
  $<HTMLInputElement>("new-ns-name").disabled = !isMultiWritable;
  $<HTMLButtonElement>("create-ns").disabled = !isMultiWritable;
  $<HTMLInputElement>("new-db-name").disabled = !isMultiWritable;
  $<HTMLButtonElement>("create-db").disabled = !isMultiWritable;
  $<HTMLInputElement>("import-file").disabled = !isMultiWritable;
  $<HTMLButtonElement>("import-db").disabled = !isMultiWritable;
  $<HTMLInputElement>("snapshot-file").disabled = !isMultiWritable;
  $<HTMLButtonElement>("snapshot-upload").disabled = !isMultiWritable;
  $<HTMLButtonElement>("delete-db").disabled = !isMultiWritable;
}

async function refreshDbSelector(): Promise<void> {
  const select = $<HTMLSelectElement>("db-select");
  let dbs: DatabaseEntry[] = [
    { name: state.database, namespace: namespaceOf(state.database), loaded: true, readOnly: state.readOnly },
  ];
  try {
    const listed = await client().listDatabases();
    if (listed.length) dbs = listed;
  } catch {
    /* single-graph or restricted token: keep current */
  }
  // Ensure active selection points to an existing database when possible.
  if (!dbs.some((d) => d.name === state.database) && dbs.length) {
    state.database = dbs[0].name;
    state.namespace = namespaceOf(state.database);
    sessionStorage.setItem("tucodb.database", state.database);
    sessionStorage.setItem("tucodb.namespace", state.namespace);
    resetClient();
  }

  const grouped = new Map<string, DatabaseEntry[]>();
  for (const d of dbs) {
    const ns = d.namespace ?? namespaceOf(d.name);
    const arr = grouped.get(ns) ?? [];
    arr.push(d);
    grouped.set(ns, arr);
  }

  select.innerHTML = "";
  const sortedNs = Array.from(grouped.keys()).sort((a, b) => {
    if (a === "") return -1;
    if (b === "") return 1;
    return a.localeCompare(b);
  });

  if (sortedNs.length <= 1 && sortedNs[0] === "") {
    for (const d of grouped.get("") ?? []) {
      const opt = document.createElement("option");
      opt.value = d.name;
      opt.textContent = d.name;
      opt.selected = d.name === state.database;
      select.append(opt);
    }
  } else {
    for (const ns of sortedNs) {
      const og = document.createElement("optgroup");
      og.label = displayNs(ns);
      for (const d of grouped.get(ns) ?? []) {
        const opt = document.createElement("option");
        opt.value = d.name;
        opt.textContent = shortNameOf(d.name);
        opt.selected = d.name === state.database;
        og.append(opt);
      }
      select.append(og);
    }
  }
}

async function refreshNamespaces(allDbs?: DatabaseEntry[]): Promise<void> {
  const list = $("ns-list");
  list.innerHTML = "";

  const dbs = allDbs ?? (await client().listDatabases().catch(() => [] as DatabaseEntry[]));
  const rootCount = dbs.filter((d) => (d.namespace ?? namespaceOf(d.name)) === "").length;

  // Always show the default (root) namespace first.
  const defaultLi = document.createElement("li");
  defaultLi.className = state.namespace === "" ? "selected" : "";
  defaultLi.dataset.namespace = "";
  const defaultMain = document.createElement("span");
  defaultMain.className = "nav-item-main";
  const defaultTitle = document.createElement("span");
  defaultTitle.textContent = "default";
  const rootTag = document.createElement("span");
  rootTag.className = "tag-pill";
  rootTag.textContent = "root";
  defaultMain.append(defaultTitle, rootTag);
  const defaultRight = document.createElement("span");
  defaultRight.className = "nav-item-right";
  const defaultCount = document.createElement("span");
  defaultCount.className = "count-pill";
  defaultCount.textContent = String(rootCount);
  defaultRight.append(defaultCount);
  defaultLi.append(defaultMain, defaultRight);
  defaultLi.onclick = () => void selectNamespace("");
  list.append(defaultLi);

  if (state.mode !== "multi") {
    return;
  }

  try {
    const namespaces = await client().listNamespaces();
    for (const ns of namespaces) {
      const depth = ns.name.split("/").length - 1;
      const leaf = shortNameOf(ns.name);
      const li = document.createElement("li");
      li.className = state.namespace === ns.name ? "selected" : "";
      li.dataset.namespace = ns.name;
      li.title = ns.name;
      if (depth > 0) {
        li.style.paddingLeft = `${9 + depth * 14}px`;
      }

      const main = document.createElement("span");
      main.className = "nav-item-main";
      main.textContent = depth > 0 ? `└ ${leaf}` : leaf;

      const right = document.createElement("span");
      right.className = "nav-item-right";
      const count = document.createElement("span");
      count.className = "count-pill";
      count.textContent = String(ns.directGraphCount);
      count.title =
        ns.graphCount > ns.directGraphCount
          ? `${ns.directGraphCount} direct · ${ns.graphCount} total (including sub-namespaces)`
          : `${ns.directGraphCount} graph${ns.directGraphCount === 1 ? "" : "s"}`;
      right.append(count);

      if (!state.readOnly) {
        const del = document.createElement("button");
        del.className = "danger icon-del";
        del.textContent = "×";
        del.title = `Delete namespace '${ns.name}'`;
        del.onclick = async (ev) => {
          ev.stopPropagation();
          const force = ns.graphCount > 0;
          const msg = force
            ? `Delete namespace '${ns.name}' and all ${ns.graphCount} graph(s) inside it (including its default graph)? This cannot be undone.`
            : `Delete namespace '${ns.name}'?`;
          if (!confirm(msg)) return;
          try {
            await client().deleteNamespace(ns.name, { force });
            graphMessage(`Deleted namespace '${ns.name}'.`);
            if (state.namespace === ns.name || state.namespace.startsWith(`${ns.name}/`)) {
              state.namespace = "";
              sessionStorage.setItem("tucodb.namespace", "");
            }
            if (state.database === ns.name || state.database.startsWith(`${ns.name}/`)) {
              state.database = "default";
              sessionStorage.setItem("tucodb.database", "default");
              resetClient();
            }
            await refreshDbSelector();
            await refreshGraphs();
          } catch (e) {
            graphMessage(errorMessage(e));
          }
        };
        right.append(del);
      }

      li.append(main, right);
      li.onclick = () => void selectNamespace(ns.name);
      list.append(li);
    }
  } catch (e) {
    const errLi = document.createElement("li");
    errLi.className = "muted";
    errLi.textContent = errorMessage(e);
    list.append(errLi);
  }
}

async function refreshGraphs(): Promise<void> {
  updateNamespaceLabels();
  let allDbs: DatabaseEntry[] = [];
  try {
    allDbs = await client().listDatabases();
  } catch {
    /* ignore */
  }
  await refreshNamespaces(allDbs);

  const list = $("db-list");
  list.innerHTML = "";
  try {
    const dbs =
      state.mode === "multi"
        ? await client().listDatabases({ namespace: state.namespace, recursive: false })
        : allDbs;
    $("db-count-badge").textContent = `${dbs.length} graph${dbs.length === 1 ? "" : "s"}`;

    // Put `default` graph at the top of the namespace's graph list.
    const sorted = [...dbs].sort((a, b) => {
      const sa = shortNameOf(a.name);
      const sb = shortNameOf(b.name);
      if (sa === "default" && sb !== "default") return -1;
      if (sb === "default" && sa !== "default") return 1;
      return sa.localeCompare(sb);
    });

    for (const d of sorted) {
      const short = shortNameOf(d.name);
      const li = document.createElement("li");
      li.className = d.name === state.database ? "selected" : "";
      li.title = d.name;

      const main = document.createElement("span");
      main.className = "nav-item-main";
      const title = document.createElement("span");
      title.textContent = short;
      main.append(title);
      if (short === "default") {
        const tag = document.createElement("span");
        tag.className = "tag-pill";
        tag.textContent = "default";
        main.append(tag);
      }
      if (d.readOnly) {
        const ro = document.createElement("span");
        ro.className = "tag-pill ro";
        ro.textContent = "ro";
        main.append(ro);
      }

      li.append(main);
      li.onclick = () => selectDatabase(d.name);
      list.append(li);
    }
    if (!sorted.length) {
      list.innerHTML = `<li class="muted">No graphs in '${escapeHtml(displayNs(state.namespace))}'.</li>`;
    }
  } catch (e) {
    list.innerHTML = `<li class="muted">${escapeHtml(errorMessage(e))}</li>`;
  }
  await refreshStatsSchema();
}

async function selectNamespace(ns: string): Promise<void> {
  state.namespace = ns;
  sessionStorage.setItem("tucodb.namespace", ns);
  updateNamespaceLabels();

  // If the currently active graph isn't in the clicked namespace, select this namespace's default
  // (or first) graph so Stats & Schema reflect the clicked namespace immediately.
  if (namespaceOf(state.database) !== ns && state.mode === "multi") {
    try {
      const inNs = await client().listDatabases({ namespace: ns, recursive: false });
      const preferred =
        inNs.find((d) => shortNameOf(d.name) === "default") ?? inNs[0];
      if (preferred) {
        state.database = preferred.name;
        sessionStorage.setItem("tucodb.database", preferred.name);
        resetClient();
        await refreshDbSelector();
        void refreshSchemaCache();
      }
    } catch {
      /* keep current graph */
    }
  }
  await refreshGraphs();
}

async function refreshStatsSchema(): Promise<void> {
  $("selected-db-label").textContent = state.database;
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
  state.namespace = namespaceOf(name);
  sessionStorage.setItem("tucodb.database", name);
  sessionStorage.setItem("tucodb.namespace", state.namespace);
  resetClient();
  void refreshDbSelector();
  void refreshGraphs();
  void refreshSchemaCache();
}

function graphMessage(text: string): void {
  $("graph-message").textContent = text;
}

function stripQmExtension(filename: string): string {
  return filename.replace(/(\.qm)?\.(bz2|gz|zst|xz)$/i, "").replace(/\.qm$/i, "");
}

function fullTargetName(rawName: string): { namespace: string; name: string; full: string } {
  const namespace = state.namespace.trim().replace(/^\/+|\/+$/g, "");
  const name = rawName.trim().replace(/^\/+|\/+$/g, "");
  const full = namespace ? `${namespace}/${name}` : name;
  return { namespace, name, full };
}

async function createNamespace(): Promise<void> {
  const ns = $<HTMLInputElement>("new-ns-name").value.trim().replace(/^\/+|\/+$/g, "");
  if (!ns) return;
  try {
    await client().createNamespace(ns);
    $<HTMLInputElement>("new-ns-name").value = "";
    graphMessage(`Created namespace '${ns}' with an empty 'default' graph.`);
    await selectNamespace(ns);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function createDatabase(): Promise<void> {
  const rawName = $<HTMLInputElement>("new-db-name").value.trim();
  if (!rawName) return;
  const { namespace, name, full } = fullTargetName(rawName);
  try {
    await client().createDatabase(name, namespace || undefined);
    $<HTMLInputElement>("new-db-name").value = "";
    graphMessage(`Created '${full}'.`);
    selectDatabase(full);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function importQm(): Promise<void> {
  const file = $<HTMLInputElement>("import-file").files?.[0];
  if (!file) return graphMessage("Choose a .qm, .qm.bz2, .qm.gz, .qm.zst, or .qm.xz file first.");
  const rawName = $<HTMLInputElement>("new-db-name").value.trim() || stripQmExtension(file.name);
  const { namespace, name, full } = fullTargetName(rawName);
  graphMessage(`Streaming & importing '${file.name}' into '${full}'…`);
  try {
    // Pass the File (Blob) directly so the browser streams from disk without copying into JS RAM.
    const summary = await client().importQm(name, file, { namespace: namespace || undefined });
    $<HTMLInputElement>("new-db-name").value = "";
    graphMessage(`Imported '${full}': ${JSON.stringify(summary.summary ?? summary)}`);
    selectDatabase(full);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function exportQm(): Promise<void> {
  try {
    graphMessage(`Exporting '${state.database}' as .qm…`);
    const qmText = await client().exportQm(state.database);
    const blob = new Blob([qmText], { type: "text/plain;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${shortNameOf(state.database)}.qm`;
    a.click();
    URL.revokeObjectURL(a.href);
    graphMessage(`Exported '${state.database}' as ${shortNameOf(state.database)}.qm.`);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function downloadSnapshot(): Promise<void> {
  try {
    graphMessage(`Downloading binary snapshot of '${state.database}'…`);
    const data = await client().downloadSnapshot(state.database);
    const blob = new Blob([data.slice().buffer as ArrayBuffer], {
      type: "application/octet-stream",
    });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${shortNameOf(state.database)}.db`;
    a.click();
    URL.revokeObjectURL(a.href);
    graphMessage(`Downloaded snapshot of '${state.database}' as ${shortNameOf(state.database)}.db.`);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function uploadSnapshot(): Promise<void> {
  const file = $<HTMLInputElement>("snapshot-file").files?.[0];
  if (!file) return graphMessage("Choose a TucoDB database file (or legacy .tar) first.");
  const rawName =
    $<HTMLInputElement>("new-db-name").value.trim() ||
    file.name.replace(/\.(db|tar)$/i, "");
  const { full } = fullTargetName(rawName);
  graphMessage(`Uploading snapshot '${file.name}' into '${full}'…`);
  try {
    // Pass the File (Blob) directly so the browser streams from disk without copying into JS RAM.
    await client().uploadSnapshot(full, file);
    $<HTMLInputElement>("new-db-name").value = "";
    graphMessage(`Restored snapshot into '${full}'.`);
    selectDatabase(full);
  } catch (e) {
    graphMessage(errorMessage(e));
  }
}

async function deleteDatabase(): Promise<void> {
  if (!confirm(`Delete graph '${state.database}'? This cannot be undone.`)) return;
  try {
    const deleted = state.database;
    const prevNs = state.namespace;
    await client().deleteDatabase(deleted);
    graphMessage(`Deleted '${deleted}'.`);
    const remaining = await client().listDatabases();
    const inSameNs = remaining.filter((d) => (d.namespace ?? namespaceOf(d.name)) === prevNs);
    const next =
      inSameNs.find((d) => shortNameOf(d.name) === "default") ??
      inSameNs[0] ??
      remaining[0];
    selectDatabase(next?.name ?? "default");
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
  const mintDisabled = !state.authEnabled;
  $<HTMLInputElement>("token-label").disabled = mintDisabled;
  $<HTMLSelectElement>("token-role").disabled = mintDisabled;
  $<HTMLInputElement>("token-graphs").disabled = mintDisabled;
  $<HTMLButtonElement>("mint-token").disabled = mintDisabled;
  if (!state.authEnabled) {
    $("token-secret").textContent =
      "Authentication is disabled (local mode). Start the server with --admin-token <secret> or TUCODB_ADMIN_TOKEN to enable API tokens.";
    list.innerHTML = '<li class="muted">Authentication is off.</li>';
    return;
  }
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
    $("token-btn").style.display = state.authEnabled ? "" : "none";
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
    sessionStorage.setItem("tucodb.token", state.token);
    resetClient();
    void init();
  };
  $("create-ns").onclick = () => void createNamespace();
  $("create-db").onclick = () => void createDatabase();
  $("open-in-studio").onclick = () => switchTab("studio");
  $("import-db").onclick = () => void importQm();
  $("export-qm").onclick = () => void exportQm();
  $("snapshot-download").onclick = () => void downloadSnapshot();
  $("snapshot-upload").onclick = () => void uploadSnapshot();
  $("delete-db").onclick = () => void deleteDatabase();
  $("integrity").onclick = () => void checkIntegrity();
  $("mint-token").onclick = () => void mintToken();
}

wire();
void init();