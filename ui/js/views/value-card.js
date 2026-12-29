// A hover card with the full value of a results cell whose text is cut off. Same look and timing as the
// query card of History (shell/query-card.js): it opens quickly, then glides from cell to cell. It sits
// under the cell, or over it if there is more room there (a drawing may ask for a side), and never catches the pointer.

import { h } from "../dom.js";
import { formatValue, plainValue, plural } from "../format.js";

const OPEN_MS = 100;
const CLOSE_MS = 120;
const MAX_CHARS = 20_000; // far more than fits; keeps a huge value from slowing the page

let el = null;
let title, kindEl, body, drawn, note;
let timer = 0;

function build() {
  title = h("b");
  kindEl = h("small");
  body = h("pre", { class: "vcard-body" });
  drawn = h("div", { class: "vcard-drawn" });
  note = h("div", { class: "vcard-note", text: "There is more. Copy the cell to get all of it." });
  el = h("div", { class: "qcard vcard", role: "tooltip", hidden: true }, h("div", { class: "qcard-head" }, title, kindEl), body, drawn, note);
  document.body.append(el);
}

function show(cell, data) {
  if (!cell.isConnected) return;
  const { column, value, render, beside } = data;
  const { kind, text } = formatValue(value);
  const full = render ? "" : pretty(value, kind, text);
  title.textContent = column;
  kindEl.textContent = kind === "path" ? plural(value.length, "step") : kind;
  const r = cell.getBoundingClientRect();
  const below = innerHeight - r.bottom - 14;
  const above = r.top - 14;
  const x = beside ? beside() + 18 : innerWidth;
  const drawing = render?.({
    width: innerWidth - 16, height: Math.max(below, above),
    tall: innerHeight - 16, left: beside ? r.left - 18 : 0, right: innerWidth - 8 - x,
  });
  if (!drawing) drawn.replaceChildren();
  else if (drawn.firstChild !== drawing) drawn.replaceChildren(drawing); // taking it out would stop its scrolling
  el.classList.toggle("drawing", !!render);
  drawn.hidden = !render;
  body.hidden = !!render;
  body.textContent = full.slice(0, MAX_CHARS);
  body.className = `vcard-body v-${kind}`;
  note.hidden = true;
  const wasOpen = !el.hidden;
  el.hidden = false;
  el.classList.toggle("moving", wasOpen);
  if (!wasOpen) { el.classList.remove("in"); void el.offsetWidth; el.classList.add("in"); }

  el.style.maxHeight = "none";
  if (drawing?._side) {
    note.hidden = true;
    el.style.left = `${drawing._side === "right" ? x : r.left - 10 - el.offsetWidth}px`;
    el.style.top = `${Math.max(8, Math.min(r.top - 10, innerHeight - el.offsetHeight - 8))}px`;
    return;
  }
  const under = el.offsetHeight <= below || below >= above;
  el.style.maxHeight = `${under ? below : above}px`;
  note.hidden = full.length <= MAX_CHARS && (render ? drawn : body).scrollHeight <= (render ? drawn : body).clientHeight + 1;
  el.style.left = `${Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8))}px`;
  el.style.top = `${under ? r.bottom + 6 : r.top - el.offsetHeight - 6}px`;
}

/**
 * Show the card for a cell: soon (hovering), or at once (now). cell: { column, value }, and for a value
 * with a drawing of its own, render(room) -> element and beside() -> the x where what it must not cover ends.
 * room: { width, height } under or over the cell, and { left, right, tall }, the widths at its sides and the
 * height there. The element's _side says which one it is made for: "left", "right" or none.
 */
export function showValue(cellEl, cell, { now = false } = {}) {
  if (!el) build();
  clearTimeout(timer);
  if (now || !el.hidden) show(cellEl, cell);
  else timer = setTimeout(() => show(cellEl, cell), OPEN_MS);
}

export function leaveValue() {
  clearTimeout(timer);
  if (el && !el.hidden) timer = setTimeout(hideValue, CLOSE_MS);
}

export function hideValue() {
  clearTimeout(timer);
  if (el) el.hidden = true;
}

/** The full value, laid out for reading. */
function pretty(value, kind, text) {
  if (kind === "list" || kind === "dict") return JSON.stringify(plainValue(value), null, 2);
  return text;
}
