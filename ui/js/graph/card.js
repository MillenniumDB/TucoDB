// The card of the selected node or edge, over the right side of the stage: what it is, its properties, its
// edges by type (read when they are opened), and what can be done with it.

import * as dbs from "../dbs.js";
import { button, h } from "../dom.js";
import { icon } from "../icons.js";
import { removeEdges } from "./ask.js";
import { fade, inOrder, labelColor, slices, typeColor } from "./colors.js";
import { holdButton } from "./hold.js";
import { createNeighbors } from "./neighbors.js";
import { keepFocus } from "./refocus.js";
import { hideTensor } from "./tensor.js";
import { copyWith, propertyRows } from "./values.js";

const FILTER = 12; // properties before there is a filter for them
const num = (n) => n.toLocaleString("en-US");
const WAY = { out: ["arrowRight", "out, to others"], in: ["arrowLeft", "in, from others"], self: ["refresh", "to itself"] };

export const CARD_WIDTH = 338; // of the stage that it covers, with its margins

export function createCard({ graph, getDb, show }) {
  const el = h("aside", { class: "g-card g-glass", "aria-label": "Selected", tabindex: -1, hidden: true, data: { beside: "" } });
  let of = null;            // the node or edge it shows
  let opened = new Set();   // values shown whole
  let groups = new Map();   // "type|dir" opened -> its list (neighbors.js)
  const before = [];        // what it showed before, to go back: { x, opened, groups, filter, top }
  let going = false;        // whether the card itself chooses what is next
  let siblings = null;      // the edges that join the same nodes as an edge
  let missing = [];         // properties that most others like it have
  let filter = "";

  // ---------- Pieces ----------

  function glyph(node, big = false) {
    const colors = slices(getDb(), node).map((c) => fade(c));
    const part = 360 / colors.length;
    const gap = big ? 5 : 0;
    const wheel = colors.map((c, i) => `${c} ${i * part + gap}deg ${(i + 1) * part - gap}deg, var(--s1) ${(i + 1) * part - gap}deg ${(i + 1) * part + gap}deg`);
    return h("i", { class: big ? "g-glyph big" : "g-glyph", "aria-hidden": "true", style: { background: colors.length < 2 ? colors[0] : `conic-gradient(from ${45 - part / 2}deg, ${wheel.join(", ")})` } });
  }

  const chip = (text, color) => h("span", { class: "g-chip", style: { "--c": color }, text });
  const closeBtn = () => button({ icon: "x", size: "sm", title: "Close (Esc)", onClick: () => graph.select(null) });
  /** What is pointed at in the card is shown on the graph. */
  const points = (x) => ({ onPointerenter: () => graph.hover({ ...x, spot: true }), onPointerleave: () => graph.hover(null) });
  const there = (x) => (x.node ? graph.node(x.node.id) === x.node : graph.edges.get(x.edge.id) === x.edge);

  function select(x) {
    going = true;
    graph.hover(null);
    graph.select(x);
    show(x, true);
    going = false;
  }
  /** Go to a node or edge of the card, which can be come back from. */
  function go(x) {
    before.push({ x: graph.selected, opened, groups, filter, top: el.querySelector(".g-body").scrollTop });
    for (const list of groups.values()) list.leave();
    groups = new Map(); // these are kept
    select(x);
  }
  function goBack() {
    const { x, top, ...was } = before.pop();
    select(x);
    ({ opened, groups, filter } = was);
    draw();
    el.querySelector(".g-body").scrollTop = top;
    for (const list of groups.values()) { list.redraw(); list.back(); }
  }
  function backRow() {
    while (before.length && !there(before.at(-1).x)) before.pop();
    if (!before.length) return null;
    const { x } = before.at(-1);
    return h("button", { type: "button", class: "g-back", onClick: goBack }, icon("arrowLeft"), h("span", { text: `Back to ${x.node ? graph.names.node(x.node) : graph.names.edge(x.edge)}` }));
  }

  function properties(x, kind) {
    const count = Object.keys(x.props).length;
    const rows = propertyRows(x.props, {
      opened, redraw: draw, called: graph.names.keyOf(kind, x),
    });
    const apply = () => {
      const q = filter.trim().toLowerCase();
      for (const r of rows) r.hidden = !!q && !r.textContent.toLowerCase().includes(q);
    };
    apply();
    return [
      h("h4", {}, "Properties", count > 0 && h("small", { text: num(count) })),
      count > FILTER && h("input", { class: "input g-filter", type: "search", placeholder: "Filter properties…", "aria-label": "Filter properties", value: filter, onInput: (e) => { filter = e.target.value; apply(); } }),
      count ? rows : h("p", { text: "No properties" }),
      missing.length > 0 && h("p", { title: "Most others like it have them" }, "Not set: ", missing.map((k, i) => [i > 0 && ", ", h("code", { text: k })])),
    ];
  }

  // ---------- A node ----------

  function nodeCard(n) {
    const named = graph.names.keyOf("node", n) != null;
    const title = graph.names.node(n);
    const labels = inOrder(getDb(), n);
    return [
      h("header", {}, glyph(n, true),
        h("div", { class: "g-title" }, h("h3", { class: named ? null : "id", title, text: title }), named && h("div", { class: "g-id", title: n.name, text: n.name }),
          h("div", { class: "g-chips" }, (labels.length ? labels : [""]).map((l) => chip(l || "No label", labelColor(getDb(), l))))),
        button({ icon: "copy", size: "sm", title: "Copy node ID", onClick: (e) => copyWith(e.currentTarget, n.name) }), closeBtn()),
      h("div", { class: "g-body" }, properties(n, "node"), edgesOf(n)),
      h("footer", {},
        h("button", { type: "button", onClick: () => { graph.keepNear(n); show({ node: n }); } }, icon("graph"), "Only its neighbors"),
        h("button", { type: "button", class: "bad", title: "The database doesn't change (Del)", onClick: () => graph.removeNode(n) }, icon("trash"), "Remove from view")),
    ];
  }

  function edgesOf(n) {
    if (!n.counts) return [h("h4", {}, "Edges"), h("p", { text: "Counting…" })];
    const total = n.counts.reduce((sum, c) => sum + c.count, 0);
    const left = graph.missing(n);
    return [
      h("h4", {}, "Edges", h("small", { text: num(total) }), left > 0 && add("Show all", left, () => graph.expand(n))),
      total ? n.counts.map((c) => group(n, c)) : h("p", { text: "No edges" }),
    ];
  }

  /** A small button that adds edges: "+12", or "Show all +12". */
  const add = (text, left, onClick) => h("button", { type: "button", class: "g-mini", title: `Add ${num(left)} to view`, onClick }, `${text ? `${text} ` : ""}+${num(left)}`);

  const wayOf = (e, n) => (e.s === e.t ? "self" : e.s === n ? "out" : "in");

  function group(n, { type, dir, count }) {
    const key = `${type}|${dir}`;
    const here = n.all.filter((e) => e.type === type && wayOf(e, n) === dir).length;
    const left = Math.max(0, count - here);
    const open = groups.has(key);
    return [
      h("div", { class: "g-row", style: { "--c": typeColor(getDb(), type) } },
        h("button", { type: "button", class: "g-open", "aria-expanded": String(open), title: WAY[dir][1], onClick: () => toggle(n, key, { type, dir, count }) },
          icon("chevR", "chev"), icon(WAY[dir][0]), h("span", { text: type }), h("small", { text: left ? `${num(here)} of ${num(count)}` : num(count) })),
        left > 0 && add("", left, () => graph.expand(n, { type, dir }))),
      open && groups.get(key).el,
    ];
  }

  /** A neighbor: a click opens it, and "Edge" the edge to it. If it is not in view, it is added. */
  function neighbor(n, { edge, node }) {
    const other = graph.node(node.id) ?? node;
    const shown = graph.edges.get(edge.id);
    const put = () => graph.add({ nodes: [node], edges: [edge] }, { from: n });
    const name = graph.names.node(other);
    if (!shown) {
      return h("div", { class: "g-row g-sub away" }, h("button", { type: "button", class: "g-open", title: `Add ${name} to view`, onClick: put }, glyph(other), h("span", { text: name }), h("em", { text: "+ Add" })));
    }
    return h("div", { class: "g-row g-sub" },
      h("button", { type: "button", class: "g-open", title: `Open ${name}`, ...points({ node: other, edge: shown }), onClick: () => go({ node: other }) }, glyph(other), h("span", { text: name })),
      h("button", { type: "button", class: "g-toedge", title: "Open the edge between them", ...points({ edge: shown }), onClick: () => go({ edge: shown }) }, "Edge"));
  }

  function toggle(n, key, kind) {
    const list = groups.get(key);
    if (list) groups.delete(key);
    else groups.set(key, createNeighbors({ graph, node: n, kind, draw: (x) => neighbor(n, x) }));
    draw();
  }

  // ---------- An edge ----------

  function edgeCard(e) {
    const color = typeColor(getDb(), e.type);
    const end = (n) => h("button", { type: "button", class: "g-end", title: `Open ${graph.names.node(n)}`, ...points({ node: n }), onClick: () => go({ node: n }) },
      glyph(n), h("span", { text: graph.names.node(n) }), h("small", { text: inOrder(getDb(), n)[0] ?? "No label" }));
    const like = [...graph.edges.values()].reduce((sum, x) => sum + (x.type === e.type), 0);
    const others = (siblings ?? []).filter((x) => x.id !== e.id);
    return [
      h("header", { class: "edge" },
        h("div", { class: "g-ends" }, end(e.s), h("div", { class: "g-between", style: { "--c": color } }, icon("arrowDown"), chip(e.type, color)), end(e.t)), closeBtn()),
      h("div", { class: "g-body" }, properties(e, "edge"),
        others.length > 0 && [h("h4", {}, "Also between them", h("small", { text: others.length })), others.map((x) => sibling(e, x))]),
      h("footer", {},
        h("button", { type: "button", class: "bad", title: "From view: the database doesn't change (Del)", onClick: () => removeEdges(graph, () => graph.removeEdge(e)) }, icon("trash"), "Remove"),
        like > 1 && holdButton({ icon: "trash", cls: "bad", label: `Hold to remove all ${num(like)} ${e.type}`, title: "From view: the database doesn't change", onDone: () => removeEdges(graph, () => graph.removeType(e.type)) })),
    ];
  }

  function sibling(e, x) {
    const shown = graph.edges.get(x.id);
    const use = () => (shown ? go({ edge: shown }) : graph.add({ edges: [x] }));
    return h("div", { class: shown ? "g-row" : "g-row away", style: { "--c": typeColor(getDb(), x.type) } },
      h("button", { type: "button", class: "g-open", title: shown ? "Open it" : "Add to view", ...(shown ? points({ edge: shown }) : {}), onClick: use },
        icon(x.from === e.from ? "arrowDown" : "arrowUp"), h("span", { text: graph.names.edge(x) })),
      !shown && button({ icon: "plus", size: "sm", title: "Add to view", onClick: use }));
  }

  // ---------- Which one, and what is read for it ----------

  function turnTo(x) {
    if (!going) before.length = 0; // chosen on the graph: a new start
    of = x;
    opened = new Set();
    groups = new Map();
    siblings = null;
    missing = [];
    filter = "";
    if (!x) return;
    readMissing(x);
    if (graph.selected.edge) {
      graph.reads(() => graph.source.betweenTwo(x.s, x.t)).then((list) => { if (of === x) { siblings = list; draw(); } });
    }
  }

  /** The properties that at least half of the others with its label (or type) have, and it lacks. */
  async function readMissing(x) {
    const [kind, list] = graph.selected.edge ? ["edge", [x.type]] : ["node", x.labels];
    try {
      const all = await Promise.all(list.map((l) => dbs.sampleProperties(getDb(), kind, l)));
      if (of !== x) return;
      missing = [...new Set(all.flat().filter((p) => p.share >= 0.5 && !(p.key in x.props)).map((p) => p.key))];
      if (missing.length) draw();
    } catch {
      // Only a hint: the card is fine without it.
    }
  }

  const draw = () => keepFocus(el, redraw);

  function redraw() {
    const { selected } = graph;
    const next = selected?.node ?? selected?.edge ?? null;
    if (next !== of) turnTo(next);
    hideTensor();
    el.hidden = !next;
    if (!next) { el.replaceChildren(); return; }
    const old = el.querySelector(".g-body");
    const top = old && el.dataset.of === next.id ? old.scrollTop : 0;
    el.dataset.of = next.id;
    for (const list of groups.values()) list.leave();
    el.replaceChildren(...[backRow(), ...(selected.node ? nodeCard(next) : edgeCard(next))].filter(Boolean));
    el.querySelector(".g-body").scrollTop = top;
    for (const list of groups.values()) list.back();
  }

  el.addEventListener("scroll", hideTensor, true);
  const off = graph.on((what) => {
    if (!["graph", "counts", "names", "select", "colors"].includes(what)) return;
    if (what !== "select" && what !== "counts") for (const list of groups.values()) list.redraw();
    draw();
  });
  return { el, dispose() { hideTensor(); off(); } };
}
