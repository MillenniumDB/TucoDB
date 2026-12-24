// A hover card with the full value of a results cell whose text is cut off. Same look and timing as the
// query card of History (shell/query-card.js): it opens quickly, then glides from cell to cell. It sits
// under the cell, or over it if there is more room there, and never catches the pointer.

import { h } from "../dom.js";
import { formatValue, plainValue } from "../format.js";

const OPEN_MS = 100;
const CLOSE_MS = 120;
const MAX_CHARS = 20_000; // far more than fits; keeps a huge value from slowing the page

let el = null;
let title, kindEl, body, note;
let timer = 0;

function build() {
  title = h("b");
  kindEl = h("small");
  body = h("pre", { class: "vcard-body" });
  note = h("div", { class: "vcard-note", text: "There is more. Copy the cell to get all of it." });
  el = h("div", { class: "qcard vcard", role: "tooltip", hidden: true }, h("div", { class: "qcard-head" }, title, kindEl), body, note);
  document.body.append(el);
}

function show(cell, { column, value }) {
  if (!cell.isConnected) return;
  const { kind, text } = formatValue(value);
  const full = pretty(value, kind, text);
  title.textContent = column;
  kindEl.textContent = kind;
  body.textContent = full.slice(0, MAX_CHARS);
  body.className = `vcard-body v-${kind}`;
  note.hidden = true;
  const wasOpen = !el.hidden;
  el.hidden = false;
  el.classList.toggle("moving", wasOpen);
  if (!wasOpen) { el.classList.remove("in"); void el.offsetWidth; el.classList.add("in"); }

  const r = cell.getBoundingClientRect();
  const below = innerHeight - r.bottom - 14;
  const above = r.top - 14;
  el.style.maxHeight = "none";
  const under = el.offsetHeight <= below || below >= above;
  el.style.maxHeight = `${under ? below : above}px`;
  note.hidden = full.length <= MAX_CHARS && body.scrollHeight <= body.clientHeight + 1;
  el.style.left = `${Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8))}px`;
  el.style.top = `${under ? r.bottom + 6 : r.top - el.offsetHeight - 6}px`;
}

/** Show the card for a cell: soon (hovering), or at once (now). cell: { column, value }. */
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
  if (kind === "path") return [`(${value.start})`, ...value.steps.map((s, i) => {
    const next = value.nodes[i + 1];
    return s.from.id === value.nodes[i].id ? `  -[:${s.label}]->(${next})` : `  <-[:${s.label}]-(${next})`;
  })].join("\n");
  if (kind === "list" || kind === "dict") return JSON.stringify(plainValue(value), null, 2);
  return text;
}
