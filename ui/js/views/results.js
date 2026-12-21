// Results area of a query tab: Results, Plan and Messages, each in its own pane.
// The table is a plain one, capped in rows, until the virtualized grid arrives (M4).

import { button, empty, h, notice, tabs } from "../dom.js";
import { icon } from "../icons.js";
import { clock, duration, formatValue, mutationSummary, plural } from "../format.js";

const CELL_TITLE_MAX = 2000; // longer values are cut in the hover tooltip

/** headExtra: elements added at the right of the tab bar (the collapse button). */
export function createResults({ headExtra = [] } = {}) {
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

  const el = h("div", { class: "results" },
    h("div", { class: "res-head" }, bar.el, h("div", { class: "grow" }), headExtra),
    h("div", { class: "res-body" }, Object.values(panes)));

  function show(id) {
    bar.select(id);
    for (const [key, pane] of Object.entries(panes)) pane.hidden = key !== id;
  }

  function setTable(...children) {
    panes.table.replaceChildren(...children.filter(Boolean));
    show("table");
  }

  panes.table.append(empty({ icon: "play", title: "No results yet", text: "Run a query to see rows, its plan and messages here.", big: true }));
  panes.plan.append(empty({ icon: "tree", title: "No plan yet", text: "Run a query that starts with EXPLAIN to see its plan here.", big: true }));
  panes.msgs.append(msgList, empty({ icon: "msg", text: "Each run is logged here." }));
  show("table");

  return {
    el,

    running() {
      setTable(empty({ icon: "clock", title: "Running…", text: "Press Esc or Stop to cancel.", big: true }));
    },

    /** Stop has not reached the query: offer to restart the engine. */
    stuck(onForce) {
      setTable(notice({
        variant: "warn", title: "The query is still running",
        text: "This page is not cross-origin isolated, so Stop only takes effect between batches. " +
          "Force stop restarts the engine and drops every in-memory database.",
        actions: [button({ label: "Force stop", icon: "stop", variant: "danger", size: "sm", onClick: onForce })],
      }), empty({ icon: "clock", title: "Running…", big: true }));
    },

    /** The query was stopped or timed out; rows holds what arrived before. */
    stopped(columns, rows, why) {
      bar.setBadge("table", rows.length.toLocaleString("en-US"));
      setTable(notice({ variant: "warn", text: rows.length ? `${why} after ${plural(rows.length, "row")}.` : `${why}.` }),
        rows.length > 0 && table(columns, rows));
    },

    /** columns: names; rows: value arrays; note: a line shown above the table, or null. */
    rows(columns, rows, note) {
      bar.setBadge("table", rows.length.toLocaleString("en-US"));
      if (!columns.length) {
        setTable(empty({ icon: "check", title: "Done", text: "The query returns no columns.", big: true }));
        return;
      }
      setTable(note && notice({ variant: "info", text: note }),
        rows.length ? table(columns, rows) : empty({ icon: "table", title: "No rows", text: "The query ran and matched nothing.", big: true }));
    },

    update(summary) {
      bar.setBadge("table", "0");
      setTable(empty({ icon: "check", title: "Committed", text: mutationSummary(summary), big: true }));
    },

    explain(report) {
      panes.plan.replaceChildren(h("pre", { class: "plan-text", text: report.text }));
      setTable(empty({ icon: "tree", title: "Plan ready", text: "See the Plan tab.", big: true }));
      show("plan");
    },

    error(err) {
      bar.setBadge("table", "0");
      setTable(notice({ variant: "bad", title: errorTitle(err), detail: err.message }));
    },

    /** Add an entry to Messages. status: "ok" | "bad" | "warn". */
    log({ status, text, ms }) {
      msgCount += 1;
      bar.setBadge("msgs", String(msgCount));
      msgList.prepend(h("div", { class: `msg ${status}` },
        icon({ ok: "check", bad: "alert", warn: "ban" }[status]),
        h("time", { text: clock() }),
        h("span", { class: "grow", text, title: text }),
        ms != null && h("span", { class: "took", text: duration(ms) })));
      panes.msgs.querySelector(".empty")?.remove();
    },
  };
}

function errorTitle(err) {
  if (err.code === "ERR_UI_NO_ENGINE") return "Engine not found";
  if (err.code?.includes("PARSE") || err.code?.includes("SYNTAX")) return "Syntax error";
  return "Query failed";
}

function table(columns, rows) {
  return h("table", { class: "tbl" },
    h("thead", {}, h("tr", {}, h("th", { class: "rn", text: "#" }), columns.map((c) => h("th", { text: c })))),
    h("tbody", {}, rows.map((row, i) => h("tr", {}, h("td", { class: "rn", text: String(i + 1) }), row.map(cell)))));
}

function cell(value) {
  const { text, kind } = formatValue(value);
  return h("td", { class: `v-${kind}`, text, title: text.length > 40 ? text.slice(0, CELL_TITLE_MAX) : null });
}
