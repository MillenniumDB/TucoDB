// The status bar of a query tab: its database, the facts of its last run (exact rows, columns, time, and
// why it stopped early), and how much is selected in the grid.

import * as dbs from "../dbs.js";
import { h } from "../dom.js";
import { duration, mutationSummary, plural } from "../format.js";

// Why there may be more rows than these. The timeout's text comes from query.js, which knows the limit.
const CUT = {
  stopped: "Stopped",
  capped: "Stopped at the max rows setting",
  evicted: "A write to this database stopped the loading: run again for all rows",
  moved: "The database moved while loading: run again for all rows",
};

/** run() gives the tab's last run (result-set.js) or null; whyTimedOut(run) says which limit it hit. */
export function createTabStatus({ run, whyTimedOut }) {
  const place = h("span", { class: "st-db" });
  const facts = h("span", { class: "st-facts" });
  const selected = h("span", { class: "st-sel" });
  const el = h("footer", { class: "status" }, place, facts, h("div", { class: "grow" }), selected);
  let db = null;

  /** The facts of a run, in order: [text, class]. */
  function factsOf(s) {
    const time = [duration(s.elapsed())];
    if (s.state === "failed") return [["Failed", "st-bad"], time];
    if (s.kind === "update") return [[mutationSummary(s.summary)], time];
    if (s.kind === "explain") return [["Plan ready"], time];
    // Stop was pressed (or the time ran out) and the query has not ended yet.
    const cut = s.running ? s.stoppedAt && "Stopping…" : s.state === "timedout" ? whyTimedOut(s) : CUT[s.state];
    if (s.kind !== "rows") return [cut ? [cut, "st-warn"] : ["Running"], time];
    return [
      cut && [cut, "st-warn"],
      [`${plural(s.rows.length, "row")}${s.running ? " so far" : ""}`, "st-main"],
      [plural(s.columns.length, "column")],
      time,
    ].filter(Boolean);
  }

  function draw() {
    const s = run();
    const list = s ? factsOf(s) : [];
    // The tab may be on another database by now: say which one these are from.
    if (s && dbs.latest(s.db) !== db) list.push([`from ${s.db.name}`]);
    facts.replaceChildren(...list.map(([text, cls]) => h("span", { class: cls, text })));
    facts.title = list.map(([text]) => text).join(" · "); // it is cut off in a narrow tab
  }

  return {
    el,
    draw,
    setDb(next) {
      db = next;
      const trouble = db && dbs.trouble(db);
      place.replaceChildren(h("span", { class: !db ? "dot idle" : trouble ? "dot bad" : "dot" }),
        db ? [db.name, dbs.placeOf(db), trouble].filter(Boolean).join(" · ") : "No database");
      draw();
    },
    /** size: { rows, cols } selected in the grid, or null. One cell says nothing. */
    setSelection(size) {
      selected.textContent = size && size.rows * size.cols > 1 ? `${plural(size.rows, "row")} × ${plural(size.cols, "column")} selected` : "";
    },
  };
}
