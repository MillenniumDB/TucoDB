// Results area of a query tab: Results, Plan and Messages, each in its own pane.
// Rows go to the grid (result-grid.js), plans to the plan view (plan.js).

import { button, empty, h, notice, tabs } from "../dom.js";
import { icon } from "../icons.js";
import { clock, duration, mutationSummary, plural, shortCount } from "../format.js";
import { createPlanView } from "./plan.js";
import { createResultGrid } from "./result-grid.js";

/** headExtra: elements added at the right of the tab bar (the collapse button); onSelect: see result-grid.js. */
export function createResults({ headExtra = [], onSelect } = {}) {
  const panes = {
    table: h("div", { class: "pane" }),
    plan: h("div", { class: "pane" }),
    msgs: h("div", { class: "pane" }),
  };
  const msgList = h("div", { class: "msgs" });
  let msgCount = 0;

  const bar = tabs({
    items: [
      { id: "table", label: "Results", icon: "table", badge: "0", badgeVariant: "acc" },
      { id: "plan", label: "Plan", icon: "tree" },
      { id: "msgs", label: "Messages", icon: "msg", badge: "0" },
    ],
    onChange: show,
  });

  const grid = createResultGrid({ onSelect });
  let hasGrid = false; // the Results tab shows rows (or did, while the next run has none yet)
  let offSet = null; // stops following the result set shown before

  // The ray runs along the line under the tabs while a query runs or its rows load.
  const el = h("div", { class: "results" },
    h("div", { class: "res-head" }, bar.el, h("div", { class: "grow" }), grid.tools, headExtra, h("div", { class: "ray" }, h("i"))),
    h("div", { class: "res-body" }, Object.values(panes)));

  function show(id) {
    bar.select(id);
    for (const [key, pane] of Object.entries(panes)) pane.hidden = key !== id;
    grid.tools.hidden = id !== "table" || !hasGrid;
  }

  // Ctrl+F filters: the browser's own search would only see the rows on screen.
  el.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "f" || grid.tools.hidden) return;
    e.preventDefault();
    grid.openFilter();
  });

  /** Stop following the last result. */
  function letGo() {
    offSet?.();
    offSet = null;
    grid.dispose();
  }

  function setTable(...children) {
    hasGrid = children.includes(grid.el);
    if (!hasGrid) letGo();
    panes.table.replaceChildren(...children.filter(Boolean));
    panes.table.classList.toggle("has-grid", hasGrid);
    show("table");
  }

  // Before the first run: what to do next. With no database yet, that is getting one (Run is off).
  const noResults = empty({ icon: "play", title: "No results yet", text: "Run a query to see rows, its plan and messages here.", big: true });
  const noDb = empty({ icon: "db", title: "No database yet", text: "Import a file or start an empty database to run queries.", big: true,
    action: button({ label: "Import data", icon: "upload", variant: "primary", data: { act: "toggleImport" } }) });
  panes.table.append(noResults);
  panes.plan.append(empty({ icon: "tree", title: "No plan yet", text: "Run a query that starts with EXPLAIN to see its plan here.", big: true }));
  const msgsEmpty = empty({ icon: "msg", title: "No messages yet", text: "Each run is logged here: when, how it went, and how long it took.", big: true });
  const clearBtn = button({ label: "Clear", icon: "x", size: "sm", hidden: true, onClick: () => {
    msgList.replaceChildren();
    msgCount = 0;
    bar.setBadge("msgs", "0");
    msgsEmpty.hidden = false;
    clearBtn.hidden = true;
  } });
  panes.msgs.append(h("div", { class: "msgs-bar" }, h("div", { class: "grow" }), clearBtn), msgList, msgsEmpty);
  show("table");

  return {
    el,

    /** Put the keys in what is showing: the rows, the plan, or else the pane's tab. */
    focus() {
      const pane = Object.values(panes).find((p) => !p.hidden);
      if (pane.contains(grid.el)) grid.focus();
      else (pane.querySelector("[role=tree]") ?? bar.el.querySelector("[aria-selected=true]")).focus();
    },

    /** Whether the tab has a database: before the first run, says so (and offers Import data) if not. */
    setHasDb(has) {
      const first = panes.table.firstElementChild;
      if (first === noResults || first === noDb) setTable(has ? noResults : noDb);
    },

    /** A run starts: nothing in the pane until it gives something. The buttons stay, so they don't blink. */
    running() {
      letGo();
      panes.table.replaceChildren();
      bar.setBadge("table", "");
      show("table");
    },

    /** Whether a query is running or its rows are loading: the ray. */
    setLoading(on) {
      el.classList.toggle("loading", on);
      el.setAttribute("aria-busy", String(on));
    },

    /** Stop has not reached the query: offer to restart the engine. */
    stuck(onForce, saved) {
      setTable(notice({
        variant: "warn", title: "The query is still running",
        text: "This page is not cross-origin isolated, so Stop only takes effect between batches. " +
          (saved ? "Force stop restarts its engine. The database is saved: only what this query had not finished is undone."
            : "Force stop restarts the engine and drops every temporary database."),
        actions: [button({ label: "Force stop", icon: "stop", variant: "danger", size: "sm", onClick: onForce })],
      }));
    },

    /** The query was stopped or timed out before any row arrived. */
    stopped(why) {
      bar.setBadge("table", "0");
      setTable(notice({ variant: "warn", text: `${why}.` }));
    },

    /** A rows result (result-set.js): the grid shows it and follows it as more rows load. */
    rows(set) {
      offSet?.();
      // Not done: there are, or may be, more rows than these (still loading, stopped, at the max rows...).
      const badge = () => bar.setBadge("table", shortCount(set.rows.length, set.state !== "done"), plural(set.rows.length, "row"));
      badge();
      offSet = set.onChange(badge);
      if (!set.columns.length) {
        setTable(empty({ icon: "check", title: "Done", text: "The query returns no columns.", big: true }));
      } else if (!set.rows.length && set.state === "done") {
        setTable(empty({ icon: "table", title: "No rows", text: "The query ran and matched nothing.", big: true }));
      } else {
        setTable(grid.el);
        grid.show(set);
      }
    },

    update(summary) {
      bar.setBadge("table", "0");
      setTable(empty({ icon: "check", title: "Committed", text: mutationSummary(summary), big: true }));
    },

    /** onAnalyze: offered on a plain EXPLAIN, to run it again with ANALYZE. */
    explain(report, { onAnalyze } = {}) {
      panes.plan.replaceChildren(createPlanView(report, { onAnalyze }));
      bar.setBadge("table", "0");
      setTable(empty({ icon: "tree", title: "Plan ready", text: report.analyze
        ? `The query ran and returned ${plural(report.resultRows ?? 0, "row")}; EXPLAIN shows the plan, not the rows.`
        : "See the Plan tab.", big: true }));
      show("plan");
    },

    error(err) {
      bar.setBadge("table", "0");
      setTable(notice({ variant: "bad", title: errorTitle(err), detail: err.message }));
    },

    /** Add an entry to Messages. status: "ok" | "bad" | "warn". */
    log({ status, text, ms, query }) {
      msgCount += 1;
      bar.setBadge("msgs", String(msgCount));
      const firstLine = query?.split("\n").find((l) => l.trim()) ?? "";
      msgList.prepend(h("div", { class: `msg ${status}` },
        icon({ ok: "check", bad: "alert", warn: "ban" }[status]),
        h("time", { text: clock() }),
        h("div", { class: "grow msg-main" },
          h("span", { text, title: text }),
          query && h("code", { text: firstLine + (query.trim() !== firstLine.trim() ? " …" : ""), title: query })),
        ms != null && h("span", { class: "took", text: duration(ms) })));
      msgsEmpty.hidden = true;
      clearBtn.hidden = false;
    },
  };
}

function errorTitle(err) {
  if (err.code === "ERR_UI_NO_ENGINE") return "Engine not found";
  if (err.code?.includes("PARSE") || err.code?.includes("SYNTAX")) return "Syntax error";
  return "Query failed";
}
