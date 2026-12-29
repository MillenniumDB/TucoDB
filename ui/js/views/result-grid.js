// The Results pane for rows: a status bar (row count, selection, filter, CSV export) and the grid, and
// copying what is selected in it. show(set) binds it to a result set (result-set.js).

import { button, contextMenu, h, toast } from "../dom.js";
import { plainValue, plural, toTsv } from "../format.js";
import { icon } from "../icons.js";
import { exportCsv } from "./export.js";
import { createGrid } from "./grid.js";

const STATUS = {
  done: (n) => n,
  capped: (n) => `${n} · stopped at the max rows setting`,
  stopped: (n) => `Stopped after ${n}`,
  timedout: (n) => `Timed out after ${n}`,
  evicted: (n) => `${n} · a write to this database stopped the loading. Run again for all of them`,
  moved: (n) => `${n} · the database moved while they were loading. Run again for all of them`,
};

export function createResultGrid() {
  let set = null;
  let off = null;
  let exporting = null; // AbortController while an export runs

  const grid = createGrid({
    onSelect: (size) => {
      const many = size && size.rows * size.cols > 1;
      selected.textContent = many ? `${plural(size.rows, "row")} × ${plural(size.cols, "column")} selected` : "";
    },
    onCopy: () => copy(),
    onMenu: (e) => contextMenu(e, [
      { icon: "copy", label: "Copy", kbd: "Ctrl+C", onClick: () => copy() },
      { icon: "table", label: "Copy with column names", onClick: () => copy({ names: true }) },
      { icon: "copy", label: "Copy as JSON", onClick: () => copy({ json: true }) },
    ]),
  });

  const status = h("span", { class: "rg-status" });
  const spinner = h("span", { class: "spinner", hidden: true });
  const filterInput = h("input", { class: "input sm", type: "search", placeholder: "Filter loaded rows", "aria-label": "Filter loaded rows" });
  const selected = h("span", { class: "rg-matches" });
  const matches = h("span", { class: "rg-matches" });
  const exportBtn = button({ label: "Export CSV", icon: "download", size: "sm", onClick: () => runExport() });
  const bar = h("div", { class: "rg-bar" }, spinner, status, h("div", { class: "grow" }), selected, matches,
    h("label", { class: "input-ic rg-filter" }, icon("search"), filterInput), exportBtn);

  const el = h("div", { class: "rg" }, bar, h("div", { class: "rg-main" }, grid.el));
  // Ctrl+F filters: the browser's own search would only see the rows on screen.
  el.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey || e.metaKey) || e.shiftKey || e.altKey || e.key.toLowerCase() !== "f") return;
    e.preventDefault();
    filterInput.focus();
    filterInput.select();
  });

  let filterTimer = 0;
  let filtered = ""; // the filter applied
  function applyFilter() {
    clearTimeout(filterTimer);
    if (filterInput.value === filtered) return;
    filtered = filterInput.value;
    const n = grid.setFilter(filtered);
    matches.textContent = filtered.trim() ? `${n.toLocaleString("en-US")} ${n === 1 ? "match" : "matches"}` : "";
  }
  filterInput.addEventListener("input", () => {
    clearTimeout(filterTimer);
    filterTimer = setTimeout(applyFilter, 120);
  });
  filterInput.addEventListener("keydown", (e) => { // on to the rows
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

  function draw() {
    const n = plural(set.rows.length, "row");
    status.textContent = (STATUS[set.state] ?? (() => (set.rows.length ? `Loading… ${n}` : "Running…")))(n);
    status.className = `rg-status ${["stopped", "timedout", "evicted", "moved", "capped"].includes(set.state) ? "warn" : ""}`;
    spinner.hidden = !set.running;
  }

  async function runExport() {
    if (exporting) { exporting.abort(); return; }
    exporting = new AbortController();
    const label = exportBtn.lastChild;
    try {
      const n = await exportCsv(set, { signal: exporting.signal, onProgress: (rows) => { label.textContent = `Exporting ${rows.toLocaleString("en-US")}… (click to cancel)`; } });
      if (n != null) toast(`Exported ${plural(n, "row")}`, "check", 3000);
    } catch (err) {
      toast(err.name === "AbortError" || err.cancelled ? "Export cancelled" : `Export failed: ${err.message}`, "alert", 4000);
    } finally {
      exporting = null;
      label.textContent = "Export CSV";
    }
  }

  return {
    el,
    focus: grid.focus,
    /** Show set's rows; the grid follows it as more rows load. */
    show(next) {
      off?.();
      set = next;
      filterInput.value = filtered = "";
      matches.textContent = "";
      grid.setData(set.columns, set.rows, set.db);
      let shown = set.rows.length;
      off = set.onChange(() => {
        if (set.rows.length !== shown) { shown = set.rows.length; grid.update(); }
        draw();
      });
      draw();
    },
    dispose: () => off?.(),
  };
}
