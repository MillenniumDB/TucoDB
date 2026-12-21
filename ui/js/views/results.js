// Results area of a query tab: Results, Plan and Messages, each in its own pane.
// Rows go to the grid (result-grid.js); the plan is text until the plan view (M5).

import { button, empty, h, notice, tabs } from "../dom.js";
import { icon } from "../icons.js";
import { clock, duration, mutationSummary } from "../format.js";
import { createResultGrid } from "./result-grid.js";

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

  const grid = createResultGrid();
  let offSet = null; // stops following the result set shown before

  function setTable(...children) {
    if (!children.includes(grid.el)) { offSet?.(); offSet = null; grid.dispose(); }
    panes.table.replaceChildren(...children.filter(Boolean));
    panes.table.classList.toggle("has-grid", children.includes(grid.el));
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

    /** The query was stopped or timed out before any row arrived. */
    stopped(why) {
      bar.setBadge("table", "0");
      setTable(notice({ variant: "warn", text: `${why}.` }));
    },

    /** A rows result (result-set.js): the grid shows it and follows it as more rows load. */
    rows(set) {
      offSet?.();
      const badge = () => bar.setBadge("table", `${set.rows.length.toLocaleString("en-US")}${set.state === "more" ? "+" : ""}`);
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
