// The panel under "Names": which properties name nodes and edges, in the order they are tried. Rows are
// dragged, or moved with the arrow keys.

import { button, h, segmented } from "../dom.js";
import { icon } from "../icons.js";
import { canName } from "./names.js";
import { keepFocus } from "./refocus.js";

const num = (n) => n.toLocaleString("en-US");

export function createNamesPanel({ graph }) {
  const { names } = graph;
  let kind = "node";
  const body = h("div");
  const el = h("div", { class: "g-panel g-names", role: "dialog", "aria-label": "Names", tabindex: -1, hidden: true }, body);

  const all = () => (kind === "node" ? graph.nodes : [...graph.edges.values()]);
  const save = (list) => { names.set(kind, list); graph.renamed(); };
  const rowOf = (key) => [...body.querySelectorAll(".mine")].find((r) => r.dataset.key === key);

  function move(key, to) {
    const list = names.list(kind).filter((k) => k !== key);
    list.splice(Math.max(0, Math.min(list.length, to)), 0, key);
    if (list.join("\0") === names.list(kind).join("\0")) return;
    save(list);
  }

  function drag(e, key) {
    if (e.button || e.target.closest("button")) return;
    e.preventDefault();
    const first = body.querySelector(".mine").getBoundingClientRect();
    const step = first.height + 3;
    const mark = () => rowOf(key)?.classList.add("drag");
    mark();
    const onMove = (ev) => { move(key, Math.floor((ev.clientY - first.top) / step)); mark(); };
    const onUp = () => {
      removeEventListener("pointermove", onMove);
      removeEventListener("pointerup", onUp);
      removeEventListener("pointercancel", onUp);
      rowOf(key)?.classList.remove("drag");
      rowOf(key)?.focus();
    };
    addEventListener("pointermove", onMove);
    addEventListener("pointerup", onUp);
    addEventListener("pointercancel", onUp);
  }

  const draw = () => keepFocus(el, redraw);

  function redraw() {
    if (el.hidden) return;
    const list = names.list(kind);
    const items = all();
    const uses = new Map(); // property -> how many are named by it (null: by none)
    const found = new Map(); // property -> { n, sample }
    for (const x of items) {
      const by = names.keyOf(kind, x);
      uses.set(by, (uses.get(by) ?? 0) + 1);
      for (const [k, v] of Object.entries(x.props)) {
        if (!canName(v)) continue;
        if (!found.has(k)) found.set(k, { n: 0, sample: String(v).slice(0, 60) });
        found.get(k).n += 1;
      }
    }
    const word = kind === "node" ? "node" : "edge";
    const fallback = kind === "node" ? "Node ID" : "Edge type";
    const some = (n) => `${num(n)} ${n === 1 ? word : `${word}s`}`;
    const free = [...found].filter(([k]) => !list.includes(k)).sort((a, b) => b[1].n - a[1].n);
    const scroll = body.querySelector(".g-free")?.scrollTop ?? 0;

    body.replaceChildren(
      h("div", { class: "g-phead" },
        segmented({ label: "Names of", value: kind, options: [{ value: "node", label: "Nodes" }, { value: "edge", label: "Edges" }], onChange: (v) => { kind = v; draw(); } }),
        h("button", { type: "button", class: "g-switch", role: "switch", "aria-checked": String(names.shown[kind]), "aria-label": `Show names on ${word}s`,
          title: `${names.shown[kind] ? "Hide" : "Show"} names on ${word}s`, onClick: () => { names.shown[kind] = !names.shown[kind]; graph.renamed(); } })),
      h("h6", {}, h("span", { text: list.length ? `Each ${word} uses the first one it has` : `Every ${word} shows its ${kind === "node" ? "ID" : "type"}` }),
        list.length > 0 && h("button", { type: "button", text: "Reset", onClick: () => save([]) })),
      ...list.map((key, i) => h("div", {
        class: "g-pr mine", tabindex: 0, data: { key }, title: "Drag, or use the arrow keys",
        onPointerdown: (e) => drag(e, key),
        onKeydown: (e) => {
          if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
          e.preventDefault();
          move(key, i + (e.key === "ArrowUp" ? -1 : 1));
          rowOf(key)?.focus();
        },
      }, icon("grip"), h("em", { text: i + 1 }), h("code", { text: key }), h("small", { text: some(uses.get(key) ?? 0) }),
        button({ icon: "x", size: "sm", title: `Take out ${key}`, onClick: () => save(list.filter((k) => k !== key)) }))),
      h("div", { class: "g-pr last" }, h("em", { text: list.length + 1 }), h("span", { text: fallback }), h("small", { text: list.length ? some(uses.get(null) ?? 0) : `every ${word}` })),
      ...(free.length ? [h("h6", { text: "Add a property" }), h("div", { class: "g-free" }, free.map(([key, { n, sample }]) =>
        h("button", { type: "button", class: "g-pr", onClick: () => { names.shown[kind] = true; save([...list, key]); } },
          icon("plus"), h("code", { text: key }), h("span", { class: "g-sample", text: sample }), h("small", { text: `${num(n)} of ${num(items.length)}` }))))] : []));
    const freeEl = body.querySelector(".g-free");
    if (freeEl) freeEl.scrollTop = scroll;
  }

  const off = graph.on((what) => { if (what === "graph" || what === "names") draw(); });
  return { el, draw, dispose: off };
}
