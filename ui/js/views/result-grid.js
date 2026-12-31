// The Results pane for rows: the grid, a floating filter over it, copying what is selected and exporting to
// CSV. `tools` are its buttons, which results.js puts in the tab row. show(set) binds it to a result set
// (result-set.js). How many rows there are is in the tab's status bar (tab-status.js).

import * as actions from "../actions.js";
import { button, contextMenu, h, toast } from "../dom.js";
import { plainValue, plural, shortCount, toTsv } from "../format.js";
import { hasGraph } from "../graph/from-rows.js";
import { icon } from "../icons.js";
import { tip } from "../platform.js";
import { exportCsv } from "./export.js";
import { createGrid } from "./grid.js";

/** onSelect({ rows, cols }): how many are selected (null: nothing). */
export function createResultGrid({ onSelect } = {}) {
  let set = null;
  let off = null;
  let exporting = null; // AbortController while an export runs

  const grid = createGrid({
    onSelect,
    onCopy: () => copy(),
    onMenu: (e) => contextMenu(e, [
      { icon: "copy", label: "Copy", kbd: "Ctrl+C", onClick: () => copy() },
      { icon: "table", label: "Copy with column names", onClick: () => copy({ names: true }) },
      { icon: "copy", label: "Copy as JSON", onClick: () => copy({ json: true }) },
    ]),
  });

  const filterInput = h("input", { type: "search", placeholder: "Filter loaded rows", "aria-label": "Filter loaded rows" });
  const matches = h("span", { class: "find-count", "aria-live": "polite" });
  const filterBar = h("div", { class: "find-bar rg-filter", hidden: true },
    h("label", { class: "find-field" }, icon("search"), filterInput), matches,
    button({ icon: "x", size: "sm", title: "Close (Esc)", onClick: () => closeFilter() }));
  const filterBtn = button({ icon: "search", size: "sm", title: tip("Filter loaded rows", "Ctrl+F"), onClick: () => (filterBar.hidden ? openFilter() : closeFilter()) });
  const exportText = h("span", { hidden: true });
  const exportBtn = button({ icon: "download", size: "sm", title: "Export CSV", onClick: () => runExport() });
  exportBtn.append(exportText);
  // Only for results with nodes, edges or paths in them
  const graphBtn = button({ icon: "graph", label: "Graph", size: "sm", title: "Open the nodes and edges of these rows as a graph", hidden: true,
    onClick: () => { if (el.isConnected) actions.run("openGraph", { db: set.db, rows: set.rows }); } });
  const tools = h("div", { class: "rg-tools" }, graphBtn, filterBtn, exportBtn);

  const el = h("div", { class: "rg" }, h("div", { class: "rg-main" }, grid.el), filterBar);

  function openFilter() {
    if (!el.isConnected) return; // a query is running and has no rows yet
    filterBar.hidden = false;
    filterBtn.setAttribute("aria-expanded", "true");
    filterInput.focus();
    filterInput.select();
  }

  /** Close it and show every row again. */
  function closeFilter({ focus = true } = {}) {
    if (filterBar.hidden) return;
    filterBar.hidden = true;
    filterBtn.setAttribute("aria-expanded", "false");
    filterInput.value = "";
    applyFilter();
    if (focus) grid.focus();
  }

  function showMatches(n) {
    const on = !!filtered.trim();
    matches.textContent = on ? `${shortCount(n)} ${n === 1 ? "match" : "matches"}` : "";
    matches.title = on ? plural(n, "matching row") : "";
    matches.classList.toggle("none", on && !n);
  }

  let filterTimer = 0;
  let filtered = ""; // the filter applied
  function applyFilter() {
    clearTimeout(filterTimer);
    if (filterInput.value === filtered) return;
    filtered = filterInput.value;
    showMatches(grid.setFilter(filtered));
  }
  filterInput.addEventListener("input", () => {
    clearTimeout(filterTimer);
    filterTimer = setTimeout(applyFilter, 120);
  });
  filterInput.addEventListener("keydown", (e) => {
    if (e.key === "Escape") { // closes this, and does not stop the query
      e.preventDefault();
      e.stopPropagation();
      closeFilter();
      return;
    }
    // On to the rows
    if (e.key !== "Enter" && e.key !== "ArrowDown") return;
    e.preventDefault();
    applyFilter();
    grid.focus();
  });

  /** Copy the selection: tab-separated, which spreadsheets paste as cells; or as JSON. */
  async function copy({ names = false, json = false } = {}) {
    const sel = grid.selection();
    if (!sel) return;
    const { columns, rows } = sel;
    const one = rows.length === 1 && columns.length === 1;
    try {
      const objects = () => rows.map((row) => Object.fromEntries(columns.map((c, i) => [c, plainValue(row[i])])));
      await navigator.clipboard.writeText(json
        ? JSON.stringify(one ? plainValue(rows[0][0]) : objects(), null, 2)
        : toTsv(names ? [columns, ...rows] : rows));
      toast(one ? "Value copied" : `Copied ${plural(rows.length, "row")} × ${plural(columns.length, "column")}`);
    } catch (err) {
      toast(err instanceof RangeError ? "Too much to copy at once. Export CSV instead" : "Copy failed", "alert");
    }
  }

  async function runExport() {
    if (exporting) { exporting.abort(); return; }
    if (!el.isConnected) return; // a query is running and has no rows yet
    exporting = new AbortController();
    const progress = (rows) => {
      exportBtn.classList.remove("icon");
      exportBtn.title = `${plural(rows, "row")} exported. Click to cancel`;
      exportText.hidden = false;
      exportText.textContent = `Exporting ${shortCount(rows)}… Cancel`;
    };
    try {
      const n = await exportCsv(set, { signal: exporting.signal, onProgress: progress });
      if (n != null) toast(`Exported ${plural(n, "row")}`, "check", 3000);
    } catch (err) {
      toast(err.name === "AbortError" || err.cancelled ? "Export cancelled" : `Export failed: ${err.message}`, "alert", 4000);
    } finally {
      exporting = null;
      exportBtn.classList.add("icon");
      exportBtn.title = "Export CSV";
      exportText.hidden = true;
    }
  }

  return {
    el,
    tools,
    openFilter,
    focus: grid.focus,
    /** Show set's rows; the grid follows it as more rows load. */
    show(next) {
      off?.();
      set = next;
      closeFilter({ focus: false });
      grid.setData(set.columns, set.rows, set.db);
      graphBtn.hidden = !hasGraph(set.rows);
      let shown = set.rows.length;
      off = set.onChange(() => {
        if (set.rows.length !== shown) { shown = set.rows.length; showMatches(grid.update()); }
      });
    },
    dispose: () => off?.(),
  };
}
