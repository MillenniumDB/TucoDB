// Selecting in the results grid, like a spreadsheet. A selection is a block of cells:
//   click, or drag         a cell, or a block of them
//   on the row numbers     whole rows          on the header   whole columns
//   on the # corner        everything (also Ctrl+A)
//   Shift + click, arrows  stretch the block to there
// Whole columns also take the rows that load later. Dragging past an edge scrolls.
//
//   const select = createSelection({ scroller, rowCount, colCount, hit, reveal, onChange });
//   hit(x, y)      the { r, c } nearest to a point of the page
//   reveal(r, c)   scroll so that cell is in view (c null: only the row; r null: only the column)

export function createSelection({ scroller, rowCount, colCount, hit, reveal, onChange }) {
  let sel = null; // { kind: "cells" | "rows" | "cols" | "all", a: { r, c } where it began, f: { r, c } where it ends }

  const clamp = ({ r, c }) => ({ r: Math.max(0, Math.min(rowCount() - 1, r)), c: Math.max(0, Math.min(colCount() - 1, c)) });
  const empty = () => !rowCount() || !colCount();

  /** The block selected: { r0, r1, c0, c1 }, both ends included, or null. */
  function box() {
    if (!sel || empty()) return null;
    const { kind, a, f } = sel;
    const allRows = kind === "cols" || kind === "all";
    const allCols = kind === "rows" || kind === "all";
    return {
      r0: allRows ? 0 : Math.min(a.r, f.r), r1: allRows ? rowCount() - 1 : Math.max(a.r, f.r),
      c0: allCols ? 0 : Math.min(a.c, f.c), c1: allCols ? colCount() - 1 : Math.max(a.c, f.c),
    };
  }

  function set(kind, a, f = a) {
    if (empty()) return;
    sel = { kind, a: clamp(a), f: clamp(f) };
    onChange();
  }

  const show = () => reveal(sel.kind === "cols" ? null : sel.f.r, sel.kind === "rows" ? null : sel.f.c);

  /** What a press on target would select: a kind, or null outside the cells. */
  function kindAt(target) {
    const cell = target.closest?.(".gc");
    if (!cell) return null;
    const number = cell.classList.contains("rn");
    if (cell.closest(".grid-head")) return number ? "all" : "cols";
    return number ? "rows" : "cells";
  }

  // ---------- Pointer ----------

  let stopDrag = null;

  scroller.addEventListener("pointerdown", (e) => {
    const kind = kindAt(e.target);
    if (e.button !== 0 || !kind || empty()) return;
    const at = hit(e.clientX, e.clientY);
    if (e.shiftKey && sel && kind !== "all") set(kind === sel.kind ? kind : "cells", sel.a, at);
    else set(kind, at);
    if (e.pointerType !== "touch" && kind !== "all") drag(e); // a finger's drag scrolls
  });

  function drag(e) {
    stopDrag?.();
    let { clientX: x, clientY: y } = e;
    let moved = false;
    let frame = 0;
    const follow = () => {
      const f = clamp(hit(x, y));
      if (f.r !== sel.f.r || f.c !== sel.f.c) set(sel.kind, sel.a, f);
    };
    // Past an edge: keep scrolling, faster the farther out.
    const scroll = () => {
      const r = scroller.getBoundingClientRect();
      const past = (v, lo, hi) => (v < lo ? v - lo : v > hi ? v - hi : 0);
      const step = (d) => Math.sign(d) * Math.min(60, Math.ceil(Math.abs(d) / 4));
      const head = scroller.querySelector(".grid-head").firstChild.getBoundingClientRect(); // the # corner
      const dx = sel.kind === "rows" ? 0 : step(past(x, head.right, r.left + scroller.clientWidth));
      const dy = sel.kind === "cols" ? 0 : step(past(y, head.bottom, r.top + scroller.clientHeight));
      if (dx || dy) { scroller.scrollBy(dx, dy); follow(); }
      frame = requestAnimationFrame(scroll);
    };
    const move = (ev) => {
      if (!moved) { // only a real drag captures the pointer, so a plain click stays one
        moved = true;
        scroller.setPointerCapture(e.pointerId);
        frame = requestAnimationFrame(scroll);
      }
      x = ev.clientX;
      y = ev.clientY;
      follow();
    };
    stopDrag = () => {
      cancelAnimationFrame(frame);
      scroller.removeEventListener("pointermove", move);
      for (const end of ["pointerup", "pointercancel"]) scroller.removeEventListener(end, stopDrag);
      stopDrag = null;
    };
    scroller.addEventListener("pointermove", move);
    for (const end of ["pointerup", "pointercancel"]) scroller.addEventListener(end, stopDrag);
  }

  // ---------- Keys ----------

  /** Handle a key; returns true if it was one of ours. page: rows in a Page Up/Down. */
  function key(e, page) {
    if (empty() || e.altKey) return false; // Alt+Page Up/Down change tabs
    const mod = e.ctrlKey || e.metaKey;
    if (mod && e.key.toLowerCase() === "a") { set("all", { r: 0, c: 0 }); return true; }
    const at = sel?.f ?? { r: 0, c: 0 };
    const last = { r: rowCount() - 1, c: colCount() - 1 };
    const to = {
      ArrowUp: { r: at.r - 1, c: at.c }, ArrowDown: { r: at.r + 1, c: at.c },
      ArrowLeft: { r: at.r, c: at.c - 1 }, ArrowRight: { r: at.r, c: at.c + 1 },
      PageUp: { r: at.r - page, c: at.c }, PageDown: { r: at.r + page, c: at.c },
      Home: mod ? { r: 0, c: at.c } : { r: at.r, c: 0 }, End: mod ? { r: last.r, c: at.c } : { r: at.r, c: last.c },
    }[e.key];
    if (!to) return false;
    if (!sel) set("cells", at);
    else if (e.shiftKey && sel.kind !== "all") set(sel.kind, sel.a, to);
    else set("cells", to);
    show();
    return true;
  }

  return {
    box,
    key,
    /** The cell the selection ends at (the one keys move), or null. */
    focus: () => (box() ? sel.f : null),
    /** For a right-click: keep the selection if target is in it, else select what is there. */
    pick(target, x, y) {
      const kind = kindAt(target);
      if (!kind || empty()) return false;
      const { r, c } = clamp(hit(x, y));
      const b = box();
      const inRows = b && r >= b.r0 && r <= b.r1;
      const inCols = b && c >= b.c0 && c <= b.c1;
      const inside = { cells: inRows && inCols, rows: sel?.kind === "rows" && inRows, cols: sel?.kind === "cols" && inCols, all: false }[kind];
      if (!inside && sel?.kind !== "all") set(kind, { r, c });
      return true;
    },
    start() { if (!sel) set("cells", { r: 0, c: 0 }); },
    clear() { stopDrag?.(); sel = null; onChange(); },
    get dragging() { return !!stopDrag; },
  };
}
