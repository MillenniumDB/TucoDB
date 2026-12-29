// Query tab: toolbar, editor on top, results below, with a resizable split between them.
// Run sends the editor text (or the selection) to the tab's database; Stop cancels it.
// Rows show in the grid (result-grid.js), plans in the plan view (plan.js), and the tab's own status bar
// (tab-status.js) at the bottom has its database and the facts of its last run.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import * as history from "../history.js";
import { button, contextMenu, h, menu, toast } from "../dom.js";
import { createEditor } from "../editor/editor.js";
import { duration, mutationSummary, plural } from "../format.js";
import { icon } from "../icons.js";
import { tip } from "../platform.js";
import * as settings from "../settings.js";
import * as snippets from "../snippets.js";
import { takeHere } from "../shell/db-actions.js";
import { placeMark, placeOfDb } from "../shell/place.js";
import { saveSnippetDialog } from "../shell/snippet-dialog.js";
import { setTabDirty } from "../shell/tab.js";
import { splitter } from "../shell/split.js";
import { createResultSet } from "./result-set.js";
import { createResults } from "./results.js";
import { createTabStatus } from "./tab-status.js";

export const DEFAULT_QUERY = "MATCH (?from)-[?edge :?type]->(?to)\nRETURN *\nLIMIT 100";
/** The query without a leading EXPLAIN or EXPLAIN ANALYZE. */
const stripExplain = (text) => text.replace(/^\s*EXPLAIN(\s+ANALYZE)?\b\s*/i, "");
// The least the split gives each side, as in layout.css (--editor-min, --results-min): about 2 lines, and
// the results' header with a few rows. Dragging past half of RESULTS_MIN collapses the results.
const EDITOR_MIN = 60;
const RESULTS_MIN = 160;
const STUCK_MS = 3000; // after Stop or the timeout, wait this long before offering a force stop

export function create(params = {}, api = null) {
  let set = null;   // the last run (result-set.js): set.running while a step of it is loading
  let stuck = false; // the force-stop offer is showing

  const runBtn = button({ label: "Run", icon: "play", variant: "primary", title: tip("Run", "Ctrl+Enter"), onClick: () => run() });
  const stopBtn = button({ label: "Stop", icon: "stop", variant: "danger", title: tip("Stop", "Esc"), disabled: true, onClick: () => stop() });
  const runOptsBtn = button({ icon: "chevD", variant: "primary", title: "Run options" });
  const runMenu = menu(runOptsBtn, [
    { icon: "play", label: "Run", kbd: "Ctrl+Enter", onClick: () => run() },
    { icon: "tree", label: "Explain", hint: "The plan, without running", kbd: "Alt+X", onClick: () => run("explain") },
    { icon: "gauge", label: "Explain analyze", hint: "Runs it and times each step", kbd: "Ctrl+Shift+Enter", onClick: () => run("analyze") },
  ]);
  const explainBtn = button({ label: "Explain", icon: "tree", size: "sm", title: tip("Explain: the plan, without running", "Alt+X"), onClick: () => run("explain") });
  const analyzeBtn = button({ label: "Analyze", icon: "gauge", size: "sm", title: tip("Explain analyze", "Ctrl+Shift+Enter"), onClick: () => run("analyze") });
  const dbChip = h("button", { type: "button", class: "chip", title: "Database this tab runs against" });
  const dbMenu = menu(dbChip, []);

  const saveBtn = button({ icon: "bookmark", size: "sm", title: tip("Save as snippet", "Ctrl+S"), onClick: (e) => onSaveClick(e) });
  const toolbar = h("div", { class: "toolbar" },
    h("div", { class: "split-btn" }, runBtn, runMenu),
    stopBtn,
    h("div", { class: "sep" }),
    dbMenu,
    h("div", { class: "grow" }),
    explainBtn, analyzeBtn,
    h("div", { class: "sep" }),
    saveBtn,
    button({ icon: "copy", size: "sm", title: "Copy query", onClick: copy }));

  const editor = h("div", { class: "editor" });
  const ed = createEditor(editor, {
    // A new tab starts with the most generic query: every edge, with its type and id. All selected,
    // so Ctrl+Enter runs it and typing replaces it; the placeholder shows if it is cleared.
    doc: params.text ?? DEFAULT_QUERY,
    selectAll: !params.text,
    placeholder: "MATCH (?n) RETURN ?n LIMIT 100",
    onRun: (mode) => run(mode),
    onChange: () => showSnippet(),
    schema: () => (target() ? dbs.schema(target()) : Promise.resolve(null)),
  });

  const collapseBtn = button({ icon: "chevD", size: "sm", class: "btn sm icon collapse-btn", title: "Collapse results", onClick: () => setCollapsed(!view.classList.contains("res-collapsed")) });
  const status = createTabStatus({ run: () => set, whyTimedOut: (s) => whyStopped(s) });
  const results = createResults({ headExtra: [collapseBtn], onSelect: status.setSelection });

  const hsplit = h("div", { class: "hsplit", role: "separator", "aria-orientation": "horizontal", title: "Drag to resize · double-click to reset" });
  const split = h("div", { class: "query-split" }, editor, hsplit, results.el);
  const view = h("div", { class: "query-view" }, toolbar, split, status.el);

  // ---------- Running ----------

  /** The selection if there is one, else the whole text. */
  function queryText() {
    const selected = ed.selection();
    return (selected.trim() ? selected : ed.text()).trim();
  }

  /** mode: "run" sends the text as written (a typed EXPLAIN works as usual). "explain" and "analyze"
   *  (the buttons, the menu, Ctrl+Shift+Enter) win over a typed prefix: they replace it with their own. */
  async function run(mode = "run", override = null) {
    if (set?.running) return;
    const db = target();
    if (!db) {
      toast("No database yet: import data or start an empty one first", "info");
      return;
    }
    if (dbs.trouble(db)) {
      toast(cannotRun(db), "info", 3000);
      return;
    }
    let text = override ?? queryText();
    if (!text) {
      toast("Nothing to run: write a query first", "info");
      return;
    }
    if (mode !== "run") text = `${mode === "analyze" ? "EXPLAIN ANALYZE" : "EXPLAIN"} ${stripExplain(text)}`;
    if (view.classList.contains("res-collapsed")) setCollapsed(false);

    set?.close(); // the previous result frees its stream
    stuck = false;
    const current = createResultSet(db, text, {
      cap: settings.get("maxRows"),
      timeoutMs: settings.get("timeoutSec") * 1000,
    });
    set = current;
    // Stop, Run and the status bar follow the run until every row is in (rows keep loading after the
    // first batch shows).
    current.onChange(() => {
      if (set !== current) return;
      if (current.running !== running) setRunning(current.running);
      status.draw();
    });
    status.setSelection(null);
    setRunning(true);
    results.running();
    await current.start();
    if (set !== current) return; // another run replaced it
    report(current);
  }

  /** Show what the first step of a run gave, and log it in Messages and the history (rows: once all are in). */
  function report(s) {
    const ms = s.activeMs;
    const log = (entry) => {
      results.log(entry);
      history.add({ text: s.text, db: s.db.ref, ms: entry.ms ?? ms, status: entry.status, note: entry.text });
    };
    if (s.state === "failed") {
      results.error(s.error);
      log({ status: "bad", text: s.error.message.split("\n")[0], ms, query: s.text });
    } else if (s.kind === "update") {
      dbs.schemaChanged(s.db);
      results.update(s.summary);
      log({ status: "ok", text: mutationSummary(s.summary), ms, query: s.text });
    } else if (s.kind === "explain") {
      // The engine reports a parse/optimize/execute split only for EXPLAIN.
      const r = s.report;
      const split = [`parse ${duration(r.parseTimeMs)}`, `optimize ${duration(r.optimizeTimeMs)}`,
        r.executionTimeMs != null && `execute ${duration(r.executionTimeMs)}`].filter(Boolean).join(", ");
      results.explain(r, { onAnalyze: r.analyze ? null : () => run("analyze", s.text) });
      log({ status: "ok", text: `Plan ready: ${split}`, ms, query: s.text });
    } else if (!s.rows.length && (s.state === "stopped" || s.state === "timedout")) {
      results.stopped(whyStopped(s));
      log({ status: "warn", text: whyStopped(s), ms, query: s.text });
    } else {
      results.rows(s);
      if (s.ended) log(rowsLog(s));
      else {
        const off = s.onChange(() => {
          if (!s.ended) return;
          off();
          log(rowsLog(s));
        });
      }
    }
  }

  const whyStopped = (s) => (s.state !== "timedout" ? "Stopped"
    : s.serverLimit ? `Stopped by the server's time limit after ${duration(s.activeMs)}` : `Timed out after ${settings.get("timeoutSec")} s`);

  function rowsLog(s) {
    const n = plural(s.rows.length, "row");
    const text = {
      done: n,
      capped: `${n}, stopped at the max rows setting`,
      evicted: `${n}, loading stopped by a write to ${s.db.name}`,
    }[s.state] ?? `${whyStopped(s)} after ${n}`;
    return { status: s.state === "done" ? "ok" : "warn", text, ms: s.activeMs, query: s.text };
  }

  function stop() {
    if (!set?.running || !set.stop()) return false;
    stopBtn.disabled = true;
    status.draw();
    return true;
  }

  // Without cross-origin isolation, Stop and the timeout only act between batches. If one has
  // not ended the query a few seconds later, offer to restart the engine instead.
  function watchdog() {
    if (stuck || !set?.stoppedAt || set.db.cancelMidQuery) return;
    if (performance.now() - set.stoppedAt > STUCK_MS) {
      stuck = true;
      results.stuck(() => {
        dbs.restartEngine(set.db);
        toast(set.db.storage === "saved" ? "Stopped. What the query had not finished was undone" : "Engine restarted: the temporary databases were dropped", "info", 4000);
      }, set.db.storage === "saved");
    }
  }

  /** Run and its options dropdown are usable together, or not at all. */
  function setRunEnabled(enabled) {
    for (const b of [runBtn, runOptsBtn, explainBtn, analyzeBtn]) b.disabled = !enabled;
    if (!enabled) runMenu.classList.remove("open");
  }

  let tick = 0;
  let running = false;
  function setRunning(on) {
    running = on;
    setRunEnabled(!on && !cannotRun(target()));
    stopBtn.disabled = !on;
    results.setLoading(on);
    clearInterval(tick);
    if (on) {
      tick = setInterval(() => {
        status.draw();
        watchdog();
      }, 100);
    }
    status.draw();
  }

  function copy() {
    navigator.clipboard.writeText(ed.text()).then(() => toast("Query copied"), () => toast("Copy failed", "info"));
  }

  // ---------- Target database ----------

  // Each tab runs against its own database, picked in its chip; tabs never change each other's.
  // A new tab starts on params.db (opened from the Explorer), the active tab's database, or (from Home)
  // the last one used, else the most recently loaded one.
  // A tab with no database (none loaded yet, or its own was deleted) takes the next one that is loaded.
  let mine = params.db ?? dbs.inUse() ?? dbs.all().at(-1) ?? null;
  let known = new Set(dbs.all());
  const target = () => {
    if (mine) mine = dbs.latest(mine); // it may have been saved meanwhile
    return mine && dbs.all().includes(mine) ? mine : null;
  };

  function pick(db) {
    mine = db;
    showDb();
    actions.run("syncDb"); // if this is the active tab, what is in use follows it
  }

  function onDbsChange() {
    const now = dbs.all();
    const fresh = now.find((d) => !known.has(d));
    known = new Set(now);
    if (!target() && fresh) pick(fresh);
    else showDb();
  }

  /** Why nothing can run on db now, or null if it can. */
  function cannotRun(db) {
    if (!db) return "No database yet: import data or start an empty database to run queries";
    const trouble = dbs.trouble(db);
    if (!trouble) return null;
    if (!db.server) return `${db.name} is open in another tab: choose "Use it here" in this menu or in the Explorer`;
    return db.server.state === "auth" ? `${db.server.label} needs a token: enter it in the Explorer`
      : `${db.server.label} is offline: it reconnects by itself when the server answers`;
  }

  // The chip: the place's icon (a server's has a dot, red when offline), the name and the place. The
  // place is what tells metro in memory from metro on a server.
  function showDb() {
    const db = target();
    const loaded = dbs.all();
    const reason = cannotRun(db);
    dbChip.title = !db ? "Database this tab runs against"
      : `This tab runs against ${db.name}, ${db.server ? `on ${db.server.label}` : dbs.isTemporary(db) ? "temporary: gone when you close this page" : "saved in this browser"}${reason ? `\n${reason}` : ""}`;
    dbChip.replaceChildren(...(db ? [placeMark(placeOfDb(db)), h("b", { text: db.name }), h("span", { class: "chip-place", text: dbs.placeOf(db) })]
      : [h("span", { class: "dot idle" }), "No database"]), icon("chevD"));
    dbMenu.setItems([
      ...(loaded.length
        ? loaded.map((d) => ({ icon: dbs.placeIcon(d), label: d.name, hint: [dbs.placeOf(d), dbs.trouble(d)].filter(Boolean).join(" · "), checked: d === db, onClick: () => pick(d) }))
        : [{ icon: "db", label: "No databases loaded", disabled: true }]),
      "-",
      ...(db?.away ? [{ icon: "arrowRight", label: `Use ${db.name} here`, onClick: () => takeHere(db) }] : []),
      { icon: "upload", label: "Import data…", act: "toggleImport" },
    ]);
    if (!set?.running) setRunEnabled(!reason);
    // A disabled button shows no tooltip in every browser: the wrapper carries the reason.
    runBtn.title = reason ? "" : tip("Run", "Ctrl+Enter");
    runBtn.parentElement.title = reason ?? "";
    results.setHasDb(!!db);
    status.setDb(db);
  }
  showDb();
  const offDbs = dbs.onChange(onDbsChange);

  // ---------- Layout ----------

  // Each tab has its own split, kept as the editor's share of the height, so both sides shrink and grow
  // with the pane. The last one set in any tab is only where new tabs start.
  let editorShare;
  const splitHeight = () => split.clientHeight - 1; // without the line between them

  function setShare(share) {
    editorShare = share;
    split.style.setProperty("--editor-share", share);
  }
  setShare(settings.get("editorShare"));

  function resize(share) {
    setShare(share);
    settings.set("editorShare", share);
  }
  function setCollapsed(collapsed) {
    view.classList.toggle("res-collapsed", collapsed);
    collapseBtn.title = collapsed ? "Show results" : "Collapse results";
  }

  splitter(hsplit, {
    host: split,
    size: (e) => e.clientY - split.getBoundingClientRect().top,
    min: EDITOR_MIN,
    max: () => Math.max(EDITOR_MIN, splitHeight() - RESULTS_MIN),
    collapseAbove: () => splitHeight() - RESULTS_MIN / 2,
    isCollapsed: () => view.classList.contains("res-collapsed"),
    current: () => editorShare * splitHeight(),
    apply: (px) => resize(px / splitHeight()),
    collapse: setCollapsed,
    reset: () => { setCollapsed(false); resize(settings.DEFAULTS.editorShare); },
  });

  /** Alt+R: from the editor to the results (opened if collapsed), and back. */
  function switchPane() {
    if (results.el.contains(document.activeElement)) { ed.focus(); return; }
    setCollapsed(false);
    results.focus();
  }

  // ---------- Snippet ----------

  // A tab opened from a snippet (or saved as one) is linked to it: its title is the snippet's name
  // (renaming either renames both), Save (Ctrl+S) updates it, and the tab shows a dot while its text
  // differs from the saved one. Deleting the snippet unlinks the tab.
  let snippetId = params.snippet ?? null;
  const linked = () => (snippetId ? snippets.get(snippetId) : null);

  function showSnippet() {
    const s = linked();
    if (snippetId && !s) snippetId = null; // deleted
    if (s && api && api.title !== s.name) api.setTitle(s.name); // renamed elsewhere
    saveBtn.classList.toggle("on", !!s);
    saveBtn.title = tip(s ? `Save to "${s.name}"` : "Save as snippet", "Ctrl+S");
    if (api) setTabDirty(api.id, !!s && s.text !== ed.text());
  }

  async function saveNew() {
    const text = ed.text();
    if (!text.trim()) { toast("Nothing to save: write a query first", "info"); return; }
    const named = api?.title && !/^Untitled-\d+$/.test(api.title);
    const got = await saveSnippetDialog({ name: named ? api.title : snippets.suggestName(text), db: target() });
    if (!got) return;
    const s = snippets.add({ ...got, text });
    snippetId = s.id;
    api?.setTitle(s.name);
    showSnippet();
    actions.run("showSnippets");
    toast(`Saved "${s.name}"`, "bookmark");
  }

  /** Ctrl+S: update the linked snippet, or save a new one. */
  function save() {
    const s = linked();
    if (!s) { saveNew(); return true; }
    snippets.update(s.id, { text: ed.text() });
    toast(`Saved "${s.name}"`, "bookmark");
    return true;
  }

  function onSaveClick(e) {
    if (!linked()) { saveNew(); return; }
    e.stopPropagation(); // the document's click would close the menu right away
    contextMenu(e, [
      { icon: "bookmark", label: "Save", kbd: "Ctrl+S", onClick: save },
      { icon: "plus", label: "Save as new snippet…", onClick: saveNew },
    ]);
  }

  const offSnippets = snippets.onChange(showSnippet);
  const offTitle = api?.onDidTitleChange?.(({ title }) => {
    const s = linked();
    if (s && title !== s.name) snippets.update(s.id, { name: title }); // renamed from the tab
  });
  showSnippet();

  // Opened to run right away (from the Explorer tree): run its query once the tab exists.
  if (params.run) setTimeout(() => run(), 0);

  return {
    element: view,
    run,
    stop,
    save,
    /** The database this tab runs against, or null. */
    db: target,
    /** Change it, unless a query is running: then it returns false. */
    use(db) {
      if (set?.running) return false;
      if (target() !== db) pick(db);
      return true;
    },
    text: () => ed.text(),
    snippetId: () => snippetId,
    switchPane,
    focus: () => ed.focus(),
    onShow: () => ed.focus(),
    dispose() {
      set?.close(); // frees an open result stream too
      ed.destroy();
      offDbs();
      offSnippets();
      offTitle?.dispose?.();
    },
  };
}
