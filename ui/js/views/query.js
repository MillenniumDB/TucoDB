// Query tab: toolbar, editor on top, results below, with a resizable split between them.
// Run sends the editor text (or the selection) to the current database; Stop cancels it.
// The textarea is replaced by CodeMirror in M3, and the plain table by the grid in M4.

import * as dbs from "../dbs.js";
import { button, h, menu, toast } from "../dom.js";
import { duration, mutationSummary, plural } from "../format.js";
import { icon } from "../icons.js";
import * as settings from "../settings.js";
import { splitter } from "../shell/split.js";
import { createResults } from "./results.js";

const EDITOR_MIN = 60;
const RESULTS_MIN = 90; // dragging the split closer than this to the bottom collapses the results
const TABLE_CAP = 1000; // rows the plain table shows, until the grid (M4) scrolls through all of them
const LATER = "Arrives with the plan view (M5)";
const STUCK_MS = 3000; // after Stop or the timeout, wait this long before offering a force stop

export function create() {
  let job = null; // the running query: { controller, start, stoppedAt, stuck }

  const runBtn = button({ label: "Run", icon: "play", variant: "primary", title: "Run (Ctrl+Enter)", onClick: () => run() });
  const stopBtn = button({ label: "Stop", icon: "stop", variant: "danger", title: "Stop (Esc)", disabled: true, onClick: () => stop() });
  const runOptsBtn = button({ icon: "chevD", variant: "primary", title: "Run options" });
  const runMenu = menu(runOptsBtn, [
    { icon: "play", label: "Run", kbd: "Ctrl ↵", onClick: () => run() },
    { icon: "tree", label: "Explain", hint: LATER, disabled: true },
    { icon: "gauge", label: "Explain analyze", kbd: "Ctrl ⇧ ↵", hint: LATER, disabled: true },
  ]);
  const timerText = h("span", { text: "—" });
  const timer = h("span", { class: "timer", title: "Total query time" }, icon("clock"), timerText);
  const dbChip = h("button", { type: "button", class: "chip", title: "Database this tab runs against" });
  const dbMenu = menu(dbChip, []);

  const toolbar = h("div", { class: "toolbar" },
    h("div", { class: "split-btn" }, runBtn, runMenu),
    stopBtn, timer,
    h("div", { class: "sep" }),
    dbMenu,
    h("div", { class: "grow" }),
    button({ label: "Explain", icon: "tree", size: "sm", title: LATER, disabled: true }),
    button({ label: "Analyze", icon: "gauge", size: "sm", title: LATER, disabled: true }),
    h("div", { class: "sep" }),
    button({ icon: "bookmark", size: "sm", title: "Save as snippet (M7)", disabled: true }),
    button({ icon: "copy", size: "sm", title: "Copy query", onClick: copy }));

  const textarea = h("textarea", { spellcheck: "false", "aria-label": "MQL editor", placeholder: "// Write MQL here, then press Ctrl+Enter\nMATCH (?n) RETURN ?n LIMIT 10" });
  textarea.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation(); // the global shortcut would run it a second time
      run();
    }
  });
  const editor = h("div", { class: "editor" }, textarea);

  const collapseBtn = button({ icon: "chevD", size: "sm", class: "btn sm icon collapse-btn", title: "Collapse results", onClick: () => setCollapsed(!view.classList.contains("res-collapsed")) });
  const results = createResults({ headExtra: [collapseBtn] });

  const hsplit = h("div", { class: "hsplit", role: "separator", "aria-orientation": "horizontal", title: "Drag to resize · double-click to reset" });
  const view = h("div", { class: "query-view" }, toolbar, editor, hsplit, results.el);

  // ---------- Running ----------

  /** The selection if there is one, else the whole text. */
  function queryText() {
    const { selectionStart: a, selectionEnd: b, value } = textarea;
    const selected = value.slice(a, b);
    return (selected.trim() ? selected : value).trim();
  }

  async function run() {
    if (job) return;
    const db = target();
    if (!db) {
      toast("No database yet: import data or start an empty one first", "info");
      return;
    }
    const text = queryText();
    if (!text) {
      toast("Nothing to run: write a query first", "info");
      return;
    }
    if (view.classList.contains("res-collapsed")) setCollapsed(false);

    job = { controller: new AbortController(), start: performance.now() };
    const { signal } = job.controller;
    setRunning(true);
    results.running();

    const rows = [];
    let res = null;
    let columns = [];
    try {
      const batchSize = settings.get("batchSize");
      res = await db.run(text, { timeoutMs: settings.get("timeoutSec") * 1000, batchSize, signal });

      if (res.kind === "rows") {
        columns = res.columns;
        const cap = Math.min(TABLE_CAP, settings.get("maxRows"));
        let done = false;
        while (!done && rows.length < cap) {
          const batch = await res.next(Math.min(batchSize, cap - rows.length));
          for (const r of batch.rows) rows.push(r);
          done = batch.done || batch.rows.length === 0;
        }
        const ms = elapsed();
        results.rows(columns, rows, done ? null : `Showing the first ${plural(rows.length, "row")}. The full results grid arrives in M4.`);
        results.log({ status: "ok", text: `${plural(rows.length, "row")}${done ? "" : ", more not loaded"}`, ms });
      } else if (res.kind === "update") {
        results.update(res.summary);
        results.log({ status: "ok", text: mutationSummary(res.summary), ms: elapsed() });
      } else {
        // The engine reports a parse/optimize/execute split only for EXPLAIN.
        const r = res.report;
        const split = [`parse ${duration(r.parseTimeMs)}`, `optimize ${duration(r.optimizeTimeMs)}`,
          r.executionTimeMs != null && `execute ${duration(r.executionTimeMs)}`].filter(Boolean).join(", ");
        results.explain(r);
        results.log({ status: "ok", text: `Plan ready: ${split}`, ms: elapsed() });
      }
    } catch (err) {
      const ms = elapsed();
      if (err.cancelled || err.timedOut) {
        const why = err.code === "ERR_UI_TERMINATED" ? "Force stopped, the engine was restarted"
          : err.timedOut ? `Timed out after ${settings.get("timeoutSec")} s` : "Stopped";
        results.stopped(columns, rows, why);
        results.log({ status: "warn", text: rows.length ? `${why} after ${plural(rows.length, "row")}` : why, ms });
      } else {
        results.error(err);
        results.log({ status: "bad", text: err.message.split("\n")[0], ms });
      }
    } finally {
      if (res?.kind === "rows") await res.close().catch(() => {});
      setRunning(false);
      job = null;
    }
  }

  function stop() {
    if (!job || job.controller.signal.aborted) return false;
    job.controller.abort();
    job.stoppedAt = performance.now();
    stopBtn.disabled = true;
    timerText.textContent = "Stopping…";
    return true;
  }

  function elapsed() {
    return performance.now() - job.start;
  }

  // Without cross-origin isolation, Stop and the timeout only act between batches. If one has
  // not ended the query a few seconds later, offer to restart the engine instead.
  function watchdog() {
    if (job.stuck || dbs.connection()?.cancelMidQuery !== false) return;
    const timeoutMs = settings.get("timeoutSec") * 1000;
    const now = performance.now();
    if ((job.stoppedAt && now - job.stoppedAt > STUCK_MS) || (timeoutMs && elapsed() > timeoutMs + STUCK_MS)) {
      job.stuck = true;
      results.stuck(() => {
        dbs.restartEngine();
        toast("Engine restarted: the in-memory databases were dropped", "info");
      });
    }
  }

  /** Run and its options dropdown are usable together, or not at all. */
  function setRunEnabled(enabled) {
    runBtn.disabled = !enabled;
    runOptsBtn.disabled = !enabled;
    if (!enabled) runMenu.classList.remove("open");
  }

  let tick = 0;
  function setRunning(on) {
    setRunEnabled(!on && !!target());
    stopBtn.disabled = !on;
    timer.classList.toggle("running", on);
    clearInterval(tick);
    if (on) {
      tick = setInterval(() => {
        if (!job.stoppedAt) timerText.textContent = duration(elapsed());
        watchdog();
      }, 100);
    }
    timerText.textContent = duration(elapsed());
  }

  function copy() {
    navigator.clipboard.writeText(textarea.value).then(() => toast("Query copied"), () => toast("Copy failed", "info"));
  }

  // ---------- Target database ----------

  // A tab runs against the database picked in its chip; until one is picked (or if the picked one
  // is gone), it follows the current database chosen in the Explorer.
  let picked = null;
  function target() {
    return picked && dbs.all().includes(picked) ? picked : dbs.getCurrent();
  }

  function showDb() {
    const db = target();
    const loaded = dbs.all();
    dbChip.replaceChildren(h("span", { class: db ? "dot" : "dot idle" }), db ? db.name : "No database", icon("chevD"));
    dbMenu.setItems([
      ...(loaded.length
        ? loaded.map((d) => ({ icon: "db", label: d.name, hint: "In memory", checked: d === db, onClick: () => { picked = d; showDb(); } }))
        : [{ icon: "db", label: "No databases loaded", disabled: true }]),
      "-",
      { icon: "upload", label: "Import data…", act: "toggleImport" },
    ]);
    if (!job) setRunEnabled(!!db);
    runBtn.title = db ? "Run (Ctrl+Enter)" : "Import data or start an empty database to run queries";
  }
  showDb();
  const offDbs = dbs.onChange(showDb);

  // ---------- Layout ----------

  function setHeight(px) {
    view.style.setProperty("--editor-h", px + "px");
    settings.set("editorHeight", px);
  }
  function setCollapsed(collapsed) {
    view.classList.toggle("res-collapsed", collapsed);
    collapseBtn.title = collapsed ? "Show results" : "Collapse results";
    settings.set("resultsCollapsed", collapsed);
  }

  splitter(hsplit, {
    host: view,
    size: (e) => e.clientY - editor.getBoundingClientRect().top,
    min: EDITOR_MIN,
    max: () => view.clientHeight - toolbar.offsetHeight - RESULTS_MIN,
    collapseAbove: () => view.clientHeight - toolbar.offsetHeight - RESULTS_MIN / 2,
    isCollapsed: () => view.classList.contains("res-collapsed"),
    current: () => settings.get("editorHeight"),
    apply: setHeight,
    collapse: setCollapsed,
    reset: () => { setCollapsed(false); setHeight(settings.DEFAULTS.editorHeight); },
  });

  // All query tabs share one split, so a change in one shows in the others.
  const sync = () => {
    view.style.setProperty("--editor-h", settings.get("editorHeight") + "px");
    view.classList.toggle("res-collapsed", settings.get("resultsCollapsed"));
  };
  sync();
  const offSettings = settings.onChange((key) => {
    if (key === "editorHeight" || key === "resultsCollapsed") sync();
  });

  return {
    element: view,
    run,
    stop,
    onShow: () => textarea.focus(),
    dispose() {
      stop();
      offDbs();
      offSettings();
    },
  };
}
