// Results grid: fixed-height rows, a sticky header and row numbers, and only the rows in view
// in the DOM, so a million rows scroll like ten.
//
//   const grid = createGrid({ onSelect, onCopy, onMenu });
//   grid.setData(columns, rows, db)   a new result; rows is read live, so call grid.update() as it grows
//   grid.setFilter(text)          show only loaded rows whose text contains it; returns the match count
//   grid.selection()              { columns, rows } selected: names, and an array of value arrays; or null
//   onSelect({ rows, cols })      how many are selected (null: nothing)
//   onCopy()                      Ctrl+C
//   onMenu(event)                 right-click, once what is under the pointer is selected
//
// Paths are drawn as metro lines (path-line.js), with a card of their own (path-card.js), and tensors as bars, also
// with a card (tensor.js).
// Selecting is in grid-select.js. Hovering a cell whose text is cut off shows all of it (value-card.js).
// Keys: arrows, Page Up/Down, Home/End (Ctrl for the first/last row), with Shift to stretch the
// selection; Ctrl+A, Ctrl+C; Enter shows the cell's full value.

import { h } from "../dom.js";
import { loadTypes } from "../edge-colors.js";
import { formatValue } from "../format.js";
import { hasBars, hideTensor, tensorBars } from "../tensor.js";
import { createSelection } from "./grid-select.js";
import { pathCard } from "./path-card.js";
import { createPathHover, isPath, legendChars, lineLegend, lineWidth, pathLine, sortTypes } from "./path-line.js";
import { hideValue, leaveValue, showValue } from "./value-card.js";

const OVERSCAN = 8;            // rows drawn above and below the view
const MAX_PX = 15_000_000;     // tallest scroll area browsers handle; taller results scroll scaled
const SAMPLE = 500;            // rows looked at to size columns
const COL_MIN = 64;
const COL_MAX = 420;
const PATH_MAX = 600;          // paths may take more
const TENSOR = 240;            // px of a column with tensors
const HEAD_TYPES = 6;          // edge types a column makes room for in its header
const CELL_CHARS = 300;        // a cell draws at most this much text

export function createGrid({ onSelect, onCopy, onMenu }) {
  const head = h("div", { class: "grid-head", role: "row" });
  const body = h("div", { class: "grid-rows", role: "rowgroup" });
  const inner = h("div", { class: "grid-inner" }, head, body);
  const scroller = h("div", { class: "grid-scroll", tabindex: 0, role: "grid", "aria-label": "Results", "aria-multiselectable": "true" }, inner);
  const el = h("div", { class: "grid" }, scroller);

  let columns = [];
  let db = null;              // where the rows come from: it says how edge types look
  let rows = [];
  let view = null;            // indexes of rows matching the filter, or null for all
  let filterText = "";
  let widths = [];            // px per column
  let numeric = [];           // per column: { min, max } if every value seen is a number, else null
  let statsUpTo = 0;          // rows already looked at for `numeric`
  let lines = [];             // per column: a Set of the edge types in its paths, or null if it has none
  let pool = [];              // row elements, reused while scrolling
  let rnW = 0;                // px of the row number column
  let rowH = 28;
  let charW = 7.8;
  let frame = 0;
  let drawnFirst = 0;         // the row pool[0] shows
  const pathHover = createPathHover(body);
  let typeHover = null; // { c, type }: the edge type hovered in a header, lit until the pointer leaves it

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
    if (lines[c]) {
      const widest = rows.slice(0, SAMPLE).reduce((w, row) => (isPath(row[c]) ? Math.max(w, lineWidth(row[c], charW)) : w), 0);
      const types = sortTypes(db, lines[c]);
      const header = (columns[c].length + 2 + legendChars(types.slice(0, HEAD_TYPES)) + (types.length > HEAD_TYPES ? 5 : 0)) * charW + 26;
      return Math.round(Math.min(PATH_MAX, Math.max(widest + 24, header)));
    }
    let chars = columns[c].length + 2;
    let least = COL_MIN;
    for (let i = 0; i < Math.min(rows.length, SAMPLE); i++) {
      if (hasBars(rows[i][c])) { least = TENSOR; continue; }
      chars = Math.max(chars, Math.min(formatValue(rows[i][c]).text.length, 80));
    }
    return Math.round(Math.min(COL_MAX, Math.max(least, chars * charW + 26)));
  }

  function template() {
    rnW = Math.round(Math.max(3, String(rows.length).length) * charW + 22);
    inner.style.setProperty("--tpl", `${rnW}px ${widths.map((w) => `${w}px`).join(" ")}`);
    inner.style.width = `${rnW + widths.reduce((a, b) => a + b, 0)}px`;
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

  /** Note the edge types of a path, for the header. Returns whether there was a new one. */
  function seePath(path, c) {
    if (!lines[c]) {
      lines[c] = new Set();
      // A query can be ahead of the Explorer: draw again if it had types that were not known.
      const from = rows;
      loadTypes(db).then((news) => { if (news && rows === from) redrawPaths(); }, () => {});
    }
    const before = lines[c].size;
    for (const { label } of path.steps) lines[c].add(label);
    return lines[c].size > before;
  }

  function redrawPaths() {
    for (const row of pool) for (const cell of row.children) cell._width = null;
    buildHead();
    schedule();
  }

  function seePaths() {
    lines = columns.map(() => null);
    for (const row of rows.slice(0, SAMPLE)) row.forEach((v, c) => { if (isPath(v)) seePath(v, c); });
  }

  function buildHead() {
    head.replaceChildren(h("div", { class: "gc rn", role: "columnheader", text: "#" }),
      ...columns.map((name, c) => h("div", { class: `gc${numeric[c] ? " num" : ""}`, role: "columnheader", title: name }, name,
        lines[c] && lineLegend(db, sortTypes(db, lines[c]), widths[c] / charW - name.length - 2))));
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
    const move = (ev) => { widths[c] = Math.max(40, Math.round(w0 + ev.clientX - x0)); template(); if (lines[c]) { buildHead(); schedule(); } showGuide(c); };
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
    buildHead();
    schedule();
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
    const box = select.box();
    const n = Math.min(count() - first, Math.ceil(viewH / rowH) + 2 * OVERSCAN);
    while (pool.length < n) pool.push(makeRow());
    body.style.transform = `translateY(${scroller.scrollTop + first * rowH - vTop}px)`;

    // Rows still in view keep their element, so only those that come in are drawn
    const by = first - drawnFirst;
    drawnFirst = first;
    if (by > 0 && by < pool.length) {
      const gone = pool.splice(0, by);
      pool.push(...gone);
      body.append(...gone);
    } else if (by < 0 && -by < pool.length) {
      const gone = pool.splice(by);
      pool.unshift(...gone);
      body.prepend(...gone);
    }

    let newTypes = false;
    for (let i = 0; i < pool.length; i++) {
      const rowEl = pool[i];
      const r = first + i;
      if (i >= n) { rowEl.hidden = true; continue; }
      rowEl.hidden = false;
      const index = rowAt(r);
      const data = rows[index];
      rowEl.dataset.r = r;
      rowEl.firstChild.textContent = index + 1;
      const inRow = box && r >= box.r0 && r <= box.r1;
      rowEl.firstChild.className = inRow ? "gc rn on" : "gc rn";
      for (let c = 0; c < columns.length; c++) if (isPath(data[c]) && seePath(data[c], c)) newTypes = true;
      for (let c = 0; c < columns.length; c++) fillCell(rowEl.children[c + 1], data[c], c, inRow && c >= box.c0 && c <= box.c1 ? edges(box, r, c) : null);
    }
    if (newTypes) buildHead();
    if (typeHover) pathHover.type(typeHover.c, typeHover.type);
    for (let c = 0; c < columns.length; c++) head.children[c + 1].classList.toggle("on", !!box && c >= box.c0 && c <= box.c1);
  }

  /** Classes of a selected cell: which sides are on the border of the selection. */
  const edges = (b, r, c) => ` sel${r === b.r0 ? " st" : ""}${r === b.r1 ? " sb" : ""}${c === b.c0 ? " sl" : ""}${c === b.c1 ? " sr" : ""}`;

  function fillCell(cell, value, c, selected) {
    const bars = hasBars(value);
    const { text, kind } = bars ? { text: "", kind: "tensor" } : formatValue(value); // writing all its numbers takes long
    if (cell._tensor && cell._tensor !== value) cell._tensor = null;
    if (bars) {
      if (!cell._tensor) cell.replaceChildren(tensorBars(value, columns[c]));
      cell._tensor = value;
      if (cell._path) cell.ariaLabel = cell._path = null;
    } else if (kind === "path") {
      if (cell._path !== value || cell._width !== widths[c]) { // drawn again only if it changed
        cell.replaceChildren(pathLine(value, widths[c] - 21, charW, db));
        cell._path = value;
        cell._width = widths[c];
      }
      cell.ariaLabel = text;
    } else {
      cell.textContent = text.length > CELL_CHARS ? `${text.slice(0, CELL_CHARS)}…` : text;
      if (cell._path) cell.ariaLabel = cell._path = null;
    }
    let cls = `gc v-${kind}`;
    const s = numeric[c];
    if (s) {
      cls += " num";
      const span = Math.max(Math.abs(s.min), Math.abs(s.max));
      cell.style.setProperty("--bar", value == null || !span ? "0%" : `${(Math.abs(Number(value)) / span) * 100}%`);
    }
    if (selected) cls += selected;
    cell.className = cls;
    cell.ariaSelected = selected ? "true" : null;
  }

  const schedule = () => { if (!frame) frame = requestAnimationFrame(draw); };

  // ---------- Selection, hover and keys ----------

  /** The cell nearest to a point of the page, worked out from the layout (it may be out of view). */
  function hit(x, y) {
    const rect = scroller.getBoundingClientRect();
    const r = Math.floor((y - rect.top - rowH + scroller.scrollTop * scale()) / rowH);
    let left = Math.max(x - rect.left, rnW) + scroller.scrollLeft - rnW;
    let c = 0;
    while (c < columns.length - 1 && left >= widths[c]) left -= widths[c++];
    return { r, c };
  }

  function reveal(r, c) {
    if (r != null) {
      const k = scale();
      const top = (r * rowH) / k;
      const viewH = scroller.clientHeight - rowH; // minus the header
      if (top < scroller.scrollTop) scroller.scrollTop = top;
      else if (top + rowH > scroller.scrollTop + viewH) scroller.scrollTop = top + rowH - viewH;
    }
    if (c != null) {
      const x = widths.slice(0, c).reduce((a, b) => a + b, 0);
      if (x < scroller.scrollLeft) scroller.scrollLeft = x;
      else if (x + widths[c] + rnW > scroller.scrollLeft + scroller.clientWidth) scroller.scrollLeft = Math.min(x, x + widths[c] + rnW - scroller.clientWidth);
    }
  }

  const select = createSelection({
    scroller, rowCount: count, colCount: () => columns.length, hit, reveal,
    onChange: () => { draw(); tellSelection(); },
  });

  let told = "";
  function tellSelection() {
    const b = select.box();
    const size = b && { rows: b.r1 - b.r0 + 1, cols: b.c1 - b.c0 + 1 };
    const next = JSON.stringify(size);
    if (next !== told) { told = next; onSelect?.(size); }
  }

  const cellData = (r, c) => ({ column: columns[c], value: rows[rowAt(r)][c] });

  let hovered = null;
  let stop = null;      // the stop of a path hovered: { line, path, i }
  let cardOpen = false; // its card is showing: the other rows fade
  let page = null;      // { from, to }: the stops the card shows, if not all
  function hoverType(el) {
    const type = el?.dataset.type;
    if (type === typeHover?.type && !!el === !!typeHover) return;
    pathHover.clear();
    typeHover = el && { type, c: [...head.children].indexOf(el.closest(".gc")) - 1 };
    if (typeHover) pathHover.type(typeHover.c, type);
  }
  scroller.addEventListener("pointerover", (e) => {
    hoverType(e.pointerType === "touch" ? null : e.target.closest?.(".pl-legend [data-type]") ?? null);
    const cell = e.target.closest?.(".gr .gc:not(.rn)") ?? null;
    if (cell === hovered) return;
    hovered = cell;
    stop = null; // coming back to the same stop shows its card again
    cardOpen = false;
    pathHover.clear();
    if (cell?._path) return; // pointermove takes it from here
    if (cell?._tensor) { leaveValue(); return; } // it shows its own card
    const cut = cell && (cell.scrollWidth > cell.clientWidth || cell.textContent.length > CELL_CHARS);
    if (!cut || e.buttons || e.pointerType === "touch") { leaveValue(); return; }
    showValue(cell, cellData(Number(cell.parentElement.dataset.r), [...cell.parentElement.children].indexOf(cell) - 1));
  });
  scroller.addEventListener("pointermove", (e) => {
    if (!hovered?._path || e.buttons || hot != null || e.pointerType === "touch") return;
    const line = hovered.firstChild;
    const i = pathHover.nearest(line, e.clientX);
    if (stop?.line === line && stop.i === i) return;
    const redrawn = stop && stop.line !== line && stop.path === line._path && stop.i === i;
    stop = { line, path: line._path, i };
    pathHover.at(line, i);
    if (!redrawn) showPath(hovered, i);
    else if (cardOpen) { pathHover.dim(); if (page) pathHover.page(line, page.from, page.to); }
  });
  const unhover = () => { hovered = stop = null; cardOpen = false; pathHover.clear(); };
  scroller.addEventListener("pointerleave", () => { hoverType(null); unhover(); leaveValue(); });
  scroller.addEventListener("pointerdown", () => { unhover(); hideValue(); hideTensor(); }, true);
  scroller.addEventListener("scroll", () => { unhover(); hideValue(); hideTensor(); schedule(); }, { passive: true });
  scroller.addEventListener("blur", () => { unhover(); hideValue(); });

  /** The card of a path, with stop `at` lit (-1: none). */
  function showPath(cell, at, options) {
    const path = cell._path;
    const c = [...cell.parentElement.children].indexOf(cell) - 1;
    const right = () => Math.max(...[...body.querySelectorAll(".gr:not([hidden]) .pl")].map((l) => l.lastElementChild.getBoundingClientRect().right));
    const card = {
      column: columns[c], value: path, beside: at < 0 ? null : right,
      render(room) {
        const drawn = pathCard(path, { at, db, room });
        page = drawn._page;
        if (at >= 0) {
          cardOpen = true;
          pathHover.dim();
          if (page) pathHover.page(cell.firstChild, page.from, page.to);
        }
        return drawn;
      },
    };
    showValue(cell, card, options);
  }

  scroller.addEventListener("contextmenu", (e) => {
    if (select.pick(e.target, e.clientX, e.clientY)) onMenu?.(e);
  });
  scroller.addEventListener("keydown", (e) => {
    const at = select.focus();
    if (e.key === "Enter" && at) {
      e.preventDefault();
      reveal(at.r, at.c);
      draw();
      const cell = body.querySelector(`.gr:not([hidden])[data-r="${at.r}"]`)?.children[at.c + 1];
      // Once the scroll event of reveal(), which hides the card, has gone by.
      if (cell) requestAnimationFrame(() => (cell._path ? showPath(cell, -1, { now: true }) : showValue(cell, cellData(at.r, at.c), { now: true })));
      return;
    }
    if (["Control", "Meta", "Shift", "Alt"].includes(e.key)) return;
    hideValue();
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "c" && at) {
      e.preventDefault();
      onCopy?.();
    } else if (select.key(e, Math.max(1, Math.floor(scroller.clientHeight / rowH) - 2))) {
      e.preventDefault();
    }
  });
  new ResizeObserver(schedule).observe(scroller);

  // ---------- API ----------

  return {
    el,
    setData(cols, data, from) {
      measure();
      columns = cols;
      db = from;
      rows = data;
      view = null;
      filterText = "";
      numeric = columns.map(() => ({ min: Infinity, max: -Infinity }));
      statsUpTo = 0;
      updateStats();
      seePaths();
      numeric = numeric.map((s) => (s && s.min !== Infinity ? s : null));
      widths = columns.map((_, c) => autoWidth(c));
      pool.forEach((row) => row.remove());
      pool = [];
      buildHead();
      template();
      scroller.scrollTop = 0;
      scroller.scrollLeft = 0;
      hideValue();
      hideTensor();
      typeHover = null;
      pathHover.clear();
      select.clear(); // and draws
    },
    /** More rows arrived (rows is the same array, longer). Returns how many match the filter. */
    update() {
      const before = numeric.map(Boolean).join();
      updateStats();
      if (numeric.map(Boolean).join() !== before) buildHead();
      if (filterText) applyFilter(filterText);
      template();
      schedule();
      tellSelection(); // whole columns grow with the rows
      return count();
    },
    selection() {
      const b = select.box();
      if (!b) return null;
      const out = [];
      for (let r = b.r0; r <= b.r1; r++) out.push(rows[rowAt(r)].slice(b.c0, b.c1 + 1));
      return { columns: columns.slice(b.c0, b.c1 + 1), rows: out };
    },
    setFilter(text) {
      filterText = text.trim().toLowerCase();
      applyFilter(filterText);
      scroller.scrollTop = 0;
      template();
      select.clear(); // and draws
      return count();
    },
    /** Put the keys in the grid, on its first cell if none is selected. */
    focus() {
      scroller.focus({ preventScroll: true });
      select.start();
    },
  };

  function applyFilter(needle) {
    if (!needle) { view = null; return; }
    view = [];
    for (let i = 0; i < rows.length; i++) {
      if (rows[i].some((v) => formatValue(v).text.toLowerCase().includes(needle))) view.push(i);
    }
  }
}
