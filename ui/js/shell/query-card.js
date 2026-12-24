// A hover card with a query, highlighted: to the right of the Explorer (over the main area, never over
// the list). Snippets and History use it. For Home's samples it sits beside the sample's card. It opens quickly (100 ms, so passing over rows doesn't flash
// it), then glides from row to row while the pointer moves along the list.

import { h } from "../dom.js";
import { createPreview } from "../editor/editor.js";

const OPEN_MS = 100;
const CLOSE_MS = 120;

let card = null;

function build() {
  const title = h("b");
  const note = h("small");
  const code = h("div", { class: "qcard-code" });
  const meta = h("div", { class: "qcard-meta" });
  const runList = h("div", { class: "qcard-runs" });
  const el = h("div", { class: "qcard", role: "tooltip", hidden: true }, h("div", { class: "qcard-head" }, title, note), code, meta, runList);
  document.body.append(el);
  let timer = 0;
  let view = null;

  function show(row, { name, when, text, details = [], runs = null }) {
    title.textContent = name;
    note.textContent = when ?? "";
    meta.replaceChildren(...details.map((d) => h("span", { class: d.cls ?? null, text: d.text })));
    meta.hidden = !details.length;
    // A list of runs: a heading, then one line each (how it went, when, what came of it, how long).
    runList.replaceChildren(...(runs ? [
      h("div", { class: "qcard-runs-head", text: runs.title }),
      ...runs.items.map((r) => h("div", { class: `qcard-run ${r.status ?? ""}` },
        h("i", { class: "dot", "aria-hidden": "true" }), h("span", { class: "when", text: r.when }),
        h("span", { class: "note", text: r.note ?? "" }), h("span", { class: "ms", text: r.ms ?? "" }))),
    ] : []));
    runList.hidden = !runs;
    view?.destroy();
    code.replaceChildren();
    view = createPreview(code, text);
    const wasOpen = !el.hidden;
    el.hidden = false;
    el.classList.toggle("moving", wasOpen); // from row to row: glide, don't pop again
    if (!wasOpen) { el.classList.remove("in"); void el.offsetWidth; el.classList.add("in"); }
    const r = row.getBoundingClientRect();
    const side = row.closest("#side, .sample-card")?.getBoundingClientRect() ?? r;
    const right = side.right + 8;
    const fits = right + el.offsetWidth <= innerWidth - 8;
    el.style.left = `${fits ? right : Math.max(8, side.left - el.offsetWidth - 8)}px`; // no room: to its left
    el.style.top = `${Math.max(8, Math.min(r.top - 6, innerHeight - el.offsetHeight - 8))}px`;
  }

  return {
    hover(row, data) {
      clearTimeout(timer);
      if (!el.hidden) show(row, data);
      else timer = setTimeout(() => show(row, data), OPEN_MS);
    },
    leave() {
      clearTimeout(timer);
      timer = setTimeout(() => { el.hidden = true; }, CLOSE_MS);
    },
    hide() {
      clearTimeout(timer);
      el.hidden = true;
    },
  };
}

/**
 * Show the card for tree rows: data(row) gives { name, when, text, details: [{ text, cls }],
 * runs: { title, items: [{ status, when, note, ms }] } }.
 * Wires hover, and hides on click, right-click and scroll.
 */
export function attachQueryCard(row, data) {
  card ??= build();
  row.addEventListener("pointerenter", () => card.hover(row, data()));
  row.addEventListener("pointerleave", () => card.leave());
  for (const ev of ["pointerdown", "contextmenu"]) row.addEventListener(ev, () => card.hide());
}

export function hideQueryCard() {
  card?.hide();
}
document.addEventListener("scroll", () => hideQueryCard(), true);

/** "just now", "5 min ago", "3 h ago", then the date. */
export function ago(at) {
  const s = (Date.now() - at) / 1000;
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  return new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });
}
