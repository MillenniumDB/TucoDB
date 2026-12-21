// The Results pane for rows: a status bar (row count, filter, CSV export), the grid, and a detail
// panel at its right for one value. show(set) binds it to a result set (result-set.js).

import { button, contextMenu, h, toast } from "../dom.js";
import { copyText, formatValue, plainValue, plural } from "../format.js";
import { icon } from "../icons.js";
import { exportCsv } from "./export.js";
import { createGrid } from "./grid.js";

const STATUS = {
  more: (n) => `${n} loaded · more as you scroll`,
  done: (n) => n,
  capped: (n) => `${n} · stopped at the max rows setting`,
  stopped: (n) => `Stopped after ${n}`,
  timedout: (n) => `Timed out after ${n}`,
  evicted: (n) => `${n} · a write to this database closed the rest. Run again to load more`,
};

export function createResultGrid() {
  let set = null;
  let off = null;
  let exporting = null; // AbortController while an export runs

  const grid = createGrid({
    onMore: () => set?.more(),
    onDetail: (cell) => showDetail(cell),
    onMenu: (e, cell) => contextMenu(e, [
      { icon: "copy", label: "Copy value", kbd: "Ctrl C", onClick: () => copy(copyText(cell.value), "Value") },
      { icon: "copy", label: "Copy row", hint: "Tab-separated", onClick: () => copy(cell.row.map(copyText).join("\t"), "Row") },
      { icon: "copy", label: "Copy row as JSON", onClick: () => copy(JSON.stringify(rowObject(cell.row), null, 2), "Row") },
      "-",
      { icon: "info", label: "Show details", kbd: "Enter", onClick: () => showDetail(cell) },
    ]),
  });

  const status = h("span", { class: "rg-status" });
  const spinner = h("span", { class: "spinner", hidden: true });
  const filterInput = h("input", { class: "input sm", type: "search", placeholder: "Filter loaded rows", "aria-label": "Filter loaded rows" });
  const matches = h("span", { class: "rg-matches" });
  const exportBtn = button({ label: "Export CSV", icon: "download", size: "sm", onClick: () => runExport() });
  const bar = h("div", { class: "rg-bar" }, spinner, status, h("div", { class: "grow" }), matches,
    h("label", { class: "input-ic rg-filter" }, icon("search"), filterInput), exportBtn);

  const detailTitle = h("b");
  const detailKind = h("span", { class: "badge" });
  const detailBody = h("pre", { class: "rg-detail-body" });
  let detailValue = null;
  const detail = h("aside", { class: "rg-detail", hidden: true, "aria-label": "Value details" },
    h("div", { class: "rg-detail-head" }, detailTitle, detailKind, h("div", { class: "grow" }),
      button({ icon: "copy", size: "sm", title: "Copy value", onClick: () => copy(copyText(detailValue), "Value") }),
      button({ icon: "x", size: "sm", title: "Close (Esc)", onClick: () => closeDetail() })),
    detailBody);
  detail.addEventListener("keydown", (e) => { if (e.key === "Escape") { e.stopPropagation(); closeDetail(); } });

  const el = h("div", { class: "rg" }, bar, h("div", { class: "rg-main" }, grid.el, detail));

  let filterTimer = 0;
  filterInput.addEventListener("input", () => {
    clearTimeout(filterTimer);
    filterTimer = setTimeout(() => {
      const n = grid.setFilter(filterInput.value);
      matches.textContent = filterInput.value.trim() ? `${n.toLocaleString("en-US")} ${n === 1 ? "match" : "matches"}` : "";
    }, 120);
  });

  function rowObject(row) {
    return Object.fromEntries(set.columns.map((c, i) => [c, plainValue(row[i])]));
  }

  function copy(text, what) {
    navigator.clipboard.writeText(text).then(() => toast(`${what} copied`), () => toast("Copy failed", "alert"));
  }

  function showDetail({ column, value }) {
    detailValue = value;
    detailTitle.textContent = column;
    const { kind, text } = formatValue(value);
    detailKind.textContent = kind;
    detailBody.textContent = pretty(value, kind, text);
    detailBody.className = `rg-detail-body v-${kind}`;
    detail.hidden = false;
  }

  function closeDetail() {
    detail.hidden = true;
    grid.focus();
  }

  function draw() {
    const n = plural(set.rows.length, "row");
    status.textContent = (STATUS[set.state] ?? (() => (set.rows.length ? `${n} so far` : "Running…")))(n);
    status.className = `rg-status ${["stopped", "timedout", "evicted", "capped"].includes(set.state) ? "warn" : ""}`;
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
    /** Show set's rows; the grid follows it as more rows load. */
    show(next) {
      off?.();
      set = next;
      filterInput.value = "";
      matches.textContent = "";
      detail.hidden = true;
      grid.setData(set.columns, set.rows);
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

/** The full value, laid out for reading. */
function pretty(value, kind, text) {
  if (kind === "path") return [`(${value.start})`, ...value.steps.map((s, i) => {
    const next = value.nodes[i + 1];
    return s.from.id === value.nodes[i].id ? `  -[:${s.label}]->(${next})` : `  <-[:${s.label}]-(${next})`;
  })].join("\n");
  if (kind === "node") return `${text}\nid ${value.id}`;
  if (kind === "list" || kind === "dict") return JSON.stringify(plainValue(value), null, 2);
  if (kind === "tensor") return `${text}\n\n${[...value].length} values`;
  return text;
}
