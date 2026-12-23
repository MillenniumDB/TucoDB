// Results grid: fixed-height rows, a sticky header and row numbers, and only the rows in view
// in the DOM, so a million rows scroll like ten.
//
//   const grid = createGrid({ onMore, onDetail, onMenu });
//   grid.setData(columns, rows)   a new result; rows is read live, so call grid.update() as it grows
//   grid.setFilter(text)          show only loaded rows whose text contains it; returns the match count
//   onMore()                      the view is near the last loaded row: load more if you can
//   onDetail({ column, value })   Enter or double-click on a cell
//   onMenu(event, { column, value, row })   right-click on a cell
//
// Keys on the grid: arrows, Page Up/Down, Home/End (Ctrl for the first/last row), Enter for the
// detail panel, Ctrl+C to copy the cell.

import { h } from "../dom.js";
import { copyText, formatValue } from "../format.js";

const OVERSCAN = 8;            // rows drawn above and below the view
const MAX_PX = 15_000_000;     // tallest scroll area browsers handle; taller results scroll scaled
const SAMPLE = 500;            // rows looked at to size columns
const COL_MIN = 64;
const COL_MAX = 420;
const NEAR_END = 3;            // ask for more when this many screens from the last loaded row

export function createGrid({ onMore, onDetail, onMenu }) {
  const head = h("div", { class: "grid-head", role: "row" });
  const body = h("div", { class: "grid-rows", role: "rowgroup" });
  const inner = h("div", { class: "grid-inner" }, head, body);
  const scroller = h("div", { class: "grid-scroll", tabindex: 0, role: "grid", "aria-label": "Results" }, inner);
  const el = h("div", { class: "grid" }, scroller);

  let columns = [];
  let rows = [];
  let view = null;            // indexes of rows matching the filter, or null for all
  let filterText = "";
  let widths = [];            // px per column
  let numeric = [];           // per column: { min, max } if every value seen is a number, else null
  let statsUpTo = 0;          // rows already looked at for `numeric`
  let pool = [];              // row elements, reused while scrolling
  let sel = null;             // { r, c }: r indexes the shown rows
  let rowH = 28;
  let charW = 7.8;
  let frame = 0;

  const count = () => (view ? view.length : rows.length);
  const rowAt = (r) => (view ? view[r] : r);
  const virtualH = () => count() * rowH;
  const scale = () => {
    const total = virtualH();
    const viewH = scroller.clientHeight;
    return total > MAX_PX ? (total - viewH) / (MAX_PX - viewH) : 1;
  };

  // ---------- Layout ----------

  function measure() {
    const style = getComputedStyle(el);
    rowH = parseFloat(style.getPropertyValue("--row-h")) || 28;
    const ctx = document.createElement("canvas").getContext("2d");
    ctx.font = `${style.getPropertyValue("--fs-code") || "13px"} ${style.getPropertyValue("--font-mono") || "monospace"}`;
    charW = ctx.measureText("0123456789").width / 10 || charW;
  }

  function autoWidth(c) {
    let chars = columns[c].length + 2;
    for (let i = 0; i < Math.min(rows.length, SAMPLE); i++) {
      chars = Math.max(chars, Math.min(formatValue(rows[i][c]).text.length, 80));
    }
    return Math.round(Math.min(COL_MAX, Math.max(COL_MIN, chars * charW + 26)));
  }

  function template() {
    const rnW = Math.max(3, String(rows.length).length) * charW + 22;
    inner.style.setProperty("--tpl", `${Math.round(rnW)}px ${widths.map((w) => `${w}px`).join(" ")}`);
    inner.style.width = `${Math.round(rnW) + widths.reduce((a, b) => a + b, 0)}px`;
    inner.style.height = `${Math.min(virtualH(), MAX_PX) + rowH}px`;
  }

  /** Columns whose loaded values are all numbers get right alignment and bars, scaled to their range. */
  function updateStats() {
    for (; statsUpTo < rows.length; statsUpTo++) {
      const row = rows[statsUpTo];
      for (let c = 0; c < columns.length; c++) {
        const s = numeric[c];
        if (s === null) continue;
        const v = row[c];
        if (v == null) continue;
        if (typeof v !== "number" && typeof v !== "bigint") { numeric[c] = null; continue; }
        const n = Number(v);
        numeric[c] = { min: Math.min(s.min, n), max: Math.max(s.max, n) };
      }
    }
  }

  function buildHead() {
    head.replaceChildren(h("div", { class: "gc rn", role: "columnheader", text: "#" }),
      ...columns.map((name, c) => h("div", { class: `gc${numeric[c] ? " num" : ""}`, role: "columnheader", title: name }, name)));
  }

  // ---------- Resizing columns: from the edge of any cell, header or body ----------

  const EDGE = 5; // px either side of a column edge that grab it
  const guide = h("div", { class: "grid-guide" }); // fades in and out (.on), like every resize handle
  el.append(guide);
  let hot = null;       // column whose right edge is under the pointer
  let dragging = false;

  /** The column whose right edge is within EDGE px of x, or null. */
  function edgeAt(target, x) {
    const cell = target.closest?.(".gc:not(.rn)");
    if (!cell) return null;
    const c = [...cell.parentElement.children].indexOf(cell) - 1;
    const r = cell.getBoundingClientRect();
    if (x >= r.right - EDGE) return c;
    if (x <= r.left + EDGE && c > 0) return c - 1;
    return null;
  }

  function showGuide(c) {
    hot = c;
    scroller.classList.toggle("col-hot", c != null);
    guide.classList.toggle("on", c != null);
    if (c == null) return; // fades out where it was
    const cell = head.children[c + 1];
    const right = cell.getBoundingClientRect().right - el.getBoundingClientRect().left;
    guide.style.transform = `translateX(${Math.round(right) - 2}px)`; // 3px, centered on the 1px edge
  }

  scroller.addEventListener("pointermove", (e) => { if (!dragging) showGuide(edgeAt(e.target, e.clientX)); });
  scroller.addEventListener("pointerleave", () => { if (!dragging) showGuide(null); });
  scroller.addEventListener("pointerdown", (e) => {
    if (hot == null || e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation(); // not a cell click
    const c = hot;
    const x0 = e.clientX;
    const w0 = widths[c];
    dragging = true;
    scroller.setPointerCapture(e.pointerId);
    const move = (ev) => { widths[c] = Math.max(40, Math.round(w0 + ev.clientX - x0)); template(); showGuide(c); };
    scroller.addEventListener("pointermove", move);
    scroller.addEventListener("pointerup", () => {
      scroller.removeEventListener("pointermove", move);
      dragging = false;
    }, { once: true });
  }, true);
  // Double-click an edge: fit the column to its content.
  scroller.addEventListener("dblclick", (e) => {
    if (hot == null) return;
    e.stopPropagation();
    widths[hot] = autoWidth(hot);
    template();
    showGuide(hot);
  }, true);

  // ---------- Drawing ----------

  function makeRow() {
    const row = h("div", { class: "gr", role: "row" }, h("div", { class: "gc rn" }), columns.map(() => h("div", { class: "gc", role: "gridcell" })));
    body.append(row);
    return row;
  }

  function draw() {
    frame = 0;
    const viewH = scroller.clientHeight;
    const k = scale();
    const vTop = scroller.scrollTop * k;
    const first = Math.max(0, Math.floor(vTop / rowH) - OVERSCAN);
    const n = Math.min(count() - first, Math.ceil(viewH / rowH) + 2 * OVERSCAN);
    while (pool.length < n) pool.push(makeRow());
    body.style.transform = `translateY(${scroller.scrollTop + first * rowH - vTop}px)`;

    for (let i = 0; i < pool.length; i++) {
      const rowEl = pool[i];
      const r = first + i;
      if (i >= n) { rowEl.hidden = true; continue; }
      rowEl.hidden = false;
      const index = rowAt(r);
      const data = rows[index];
      rowEl.dataset.r = r;
      rowEl.firstChild.textContent = index + 1;
      for (let c = 0; c < columns.length; c++) fillCell(rowEl.children[c + 1], data[c], c, sel && sel.r === r && sel.c === c);
    }
    if (count() && first + n >= count() - NEAR_END * Math.ceil(viewH / rowH) && !view) onMore?.();
  }

  function fillCell(cell, value, c, selected) {
    const { text, kind } = formatValue(value);
    cell.textContent = text.length > 300 ? `${text.slice(0, 300)}…` : text;
    let cls = `gc v-${kind}`;
    const s = numeric[c];
    if (s) {
      cls += " num";
      const span = Math.max(Math.abs(s.min), Math.abs(s.max));
      cell.style.setProperty("--bar", value == null || !span ? "0%" : `${(Math.abs(Number(value)) / span) * 100}%`);
    }
    if (selected) cls += " sel";
    cell.className = cls;
  }

  const schedule = () => { if (!frame) frame = requestAnimationFrame(draw); };

  // ---------- Selection and keys ----------

  function cellAt(target) {
    const cell = target.closest?.(".gr .gc:not(.rn)");
    if (!cell) return null;
    return { r: Number(cell.parentElement.dataset.r), c: [...cell.parentElement.children].indexOf(cell) - 1 };
  }

  const valueAt = ({ r, c }) => rows[rowAt(r)][c];

  function select(next, reveal = true) {
    if (!count() || !columns.length) return;
    sel = { r: Math.max(0, Math.min(count() - 1, next.r)), c: Math.max(0, Math.min(columns.length - 1, next.c)) };
    if (reveal) {
      const k = scale();
      const top = (sel.r * rowH) / k;
      const viewH = scroller.clientHeight - rowH; // minus the header
      if (top < scroller.scrollTop) scroller.scrollTop = top;
      else if (top + rowH > scroller.scrollTop + viewH) scroller.scrollTop = top + rowH - viewH;
      const x = widths.slice(0, sel.c).reduce((a, b) => a + b, 0);
      const rn = head.firstChild.offsetWidth;
      if (x < scroller.scrollLeft) scroller.scrollLeft = x;
      else if (x + widths[sel.c] + rn > scroller.scrollLeft + scroller.clientWidth) scroller.scrollLeft = x + widths[sel.c] + rn - scroller.clientWidth;
    }
    draw();
  }

  scroller.addEventListener("scroll", schedule, { passive: true });
  scroller.addEventListener("mousedown", (e) => {
    const at = cellAt(e.target);
    if (at) select(at, false);
  });
  scroller.addEventListener("dblclick", (e) => {
    const at = cellAt(e.target);
    if (at) onDetail?.({ column: columns[at.c], value: valueAt(at) });
  });
  scroller.addEventListener("contextmenu", (e) => {
    const at = cellAt(e.target);
    if (!at) return;
    select(at, false);
    onMenu?.(e, { column: columns[at.c], value: valueAt(at), row: rows[rowAt(at.r)] });
  });
  scroller.addEventListener("keydown", (e) => {
    if (!count()) return;
    const page = Math.max(1, Math.floor(scroller.clientHeight / rowH) - 2);
    const at = sel ?? { r: 0, c: 0 };
    const mod = e.ctrlKey || e.metaKey;
    const moves = {
      ArrowUp: { r: at.r - 1, c: at.c }, ArrowDown: { r: at.r + 1, c: at.c },
      ArrowLeft: { r: at.r, c: at.c - 1 }, ArrowRight: { r: at.r, c: at.c + 1 },
      PageUp: { r: at.r - page, c: at.c }, PageDown: { r: at.r + page, c: at.c },
      Home: mod ? { r: 0, c: at.c } : { r: at.r, c: 0 }, End: mod ? { r: count() - 1, c: at.c } : { r: at.r, c: columns.length - 1 },
    };
    if (moves[e.key]) {
      e.preventDefault();
      select(sel ? moves[e.key] : at);
    } else if (e.key === "Enter" && sel) {
      e.preventDefault();
      onDetail?.({ column: columns[sel.c], value: valueAt(sel) });
    } else if (mod && e.key.toLowerCase() === "c" && sel && !getSelection().toString()) {
      e.preventDefault();
      navigator.clipboard.writeText(copyText(valueAt(sel)));
    }
  });
  new ResizeObserver(schedule).observe(scroller);

  // ---------- API ----------

  return {
    el,
    setData(cols, data) {
      measure();
      columns = cols;
      rows = data;
      view = null;
      filterText = "";
      sel = null;
      numeric = columns.map(() => ({ min: Infinity, max: -Infinity }));
      statsUpTo = 0;
      updateStats();
      numeric = numeric.map((s) => (s && s.min !== Infinity ? s : null));
      widths = columns.map((_, c) => autoWidth(c));
      pool.forEach((row) => row.remove());
      pool = [];
      buildHead();
      template();
      scroller.scrollTop = 0;
      scroller.scrollLeft = 0;
      draw();
    },
    /** More rows arrived (rows is the same array, longer). */
    update() {
      const before = numeric.map(Boolean).join();
      updateStats();
      if (numeric.map(Boolean).join() !== before) buildHead();
      if (filterText) applyFilter(filterText);
      template();
      schedule();
    },
    setFilter(text) {
      filterText = text.trim().toLowerCase();
      applyFilter(filterText);
      sel = null;
      scroller.scrollTop = 0;
      template();
      draw();
      return count();
    },
    focus: () => scroller.focus({ preventScroll: true }),
  };

  function applyFilter(needle) {
    if (!needle) { view = null; return; }
    view = [];
    for (let i = 0; i < rows.length; i++) {
      if (rows[i].some((v) => formatValue(v).text.toLowerCase().includes(needle))) view.push(i);
    }
  }
}
