// The search of a graph tab: a box in the toolbar, and under it a list that stays open while results are picked.
// Picking one adds it to view and goes to it. What matches is in search.js.

import { button, h, menu, segmented } from "../dom.js";
import { shortCount } from "../format.js";
import { icon } from "../icons.js";
import * as dbs from "../dbs.js";
import { labelColor, typeColor } from "./colors.js";
import { glyph } from "./glyph.js";
import { createJoins } from "./joins.js";
import { canFind, createSearch, isEmpty, PAGE, reasonOf } from "./search.js";

const TYPING = 180; // ms without a key before it looks
const num = (n) => n.toLocaleString("en-US");
const FILTERS = [["labels", "Label", "tag", "nodeLabels"], ["types", "Edge type", "edge", "edgeLabels"], ["keys", "Property", "contents", "keys"]];
const nothing = () => ({ node: { hits: [], more: false }, edge: { hits: [], more: false } });

export function createSearchBox({ graph, getDb, show }) {
  const search = createSearch({ source: graph.source, getDb });
  const joins = createJoins(graph);
  let what = "both";
  let regex = false;
  const filters = { labels: [], types: [], keys: [] };
  let names = [];        // labels and types with that name
  let found = nothing();
  let asked = null;      // what `found` answers
  let partial = false;   // whether it is only what is found at once in a large database
  let trouble = "";
  let stopped = false;
  let arriving = null;   // what was picked, until it has its place
  let active = -1;       // the result the arrow keys are on
  let running = null;    // AbortController of the search going on
  let last = Promise.resolve();

  // ---------- Pieces ----------

  const input = h("input", { type: "text", placeholder: "Search the database", role: "combobox", "aria-expanded": "false", "aria-controls": "g-hits", "aria-label": "Search nodes and edges of the database", spellcheck: false, autocomplete: "off" });
  const regexBtn = h("button", { type: "button", class: "g-regex", title: "Read the text as a regular expression", "aria-pressed": "false", text: "Regex", onClick: () => { regex = !regex; regexBtn.setAttribute("aria-pressed", String(regex)); input.focus(); look(); } });
  const field = h("label", { class: "find-field g-search" }, icon("search"), input, regexBtn);
  const kinds = segmented({ label: "What to look for", value: what, options: [{ value: "both", label: "Both" }, { value: "node", label: "Nodes" }, { value: "edge", label: "Edges" }], onChange: (v) => { what = v; look(); } });
  const filterBtn = h("button", { type: "button", class: "btn sm" }, icon("plus"), "Filter", icon("chevD", "small"));
  const filterMenu = menu(filterBtn, [], { align: "right" });
  const chips = h("div", { class: "g-fchips" });
  const list = h("div", { class: "g-hits", id: "g-hits", role: "listbox", "aria-label": "Results" });
  const foot = h("footer");
  const panel = h("div", { class: "g-panel g-find", hidden: true }, h("div", { class: "g-phead" }, kinds, filterMenu), chips, list, foot);
  const el = h("div", { class: "menu-wrap g-searchbox" }, field, panel);
  // Clicking in the list leaves the keys in the box
  list.addEventListener("pointerdown", (e) => e.preventDefault());

  function open(on) {
    if (panel.hidden === !on) return;
    panel.hidden = !on;
    input.setAttribute("aria-expanded", String(on));
    if (on) { drawFilters(); draw(); } else graph.hover(null);
  }

  // ---------- Filters ----------

  /** What a label or type looks like in the legend; properties have nothing. */
  const mark = (kind, name) => kind !== "keys" && h("i", { class: kind === "labels" ? "g-key" : "g-key line", style: { "--c": (kind === "labels" ? labelColor : typeColor)(getDb(), name) } });

  function setFilter(kind, name, on) {
    filters[kind] = on ? [...filters[kind], name] : filters[kind].filter((x) => x !== name);
    drawFilters();
    input.focus();
    look();
  }

  async function drawFilters() {
    chips.replaceChildren(...FILTERS.flatMap(([kind, label]) => filters[kind].map((name) => h("button", { type: "button", class: "g-fchip", title: `${label}: remove this filter`, onClick: () => setFilter(kind, name, false) }, mark(kind, name) || h("small", { text: label }), h("span", { text: name }), icon("x")))));
    const db = getDb();
    if (!db) return;
    const schema = await dbs.schema(db).catch(() => null);
    if (!schema) return;
    filterMenu.setItems(FILTERS.map(([kind, label, symbol, from]) => ({
      icon: symbol, label, disabled: !schema[from].length,
      items: schema[from].map(({ name, count }) => ({ mark: mark(kind, name) || null, label: name, count: shortCount(count), checked: filters[kind].includes(name), onClick: () => setFilter(kind, name, !filters[kind].includes(name)) })),
    })));
  }

  // ---------- Looking ----------

  const current = () => ({ text: input.value, regex, labels: [...filters.labels], types: [...filters.types], keys: [...filters.keys] });
  const wanted = (ask) => ["node", "edge"].filter((k) => (what === "both" || what === k) && canFind(ask, k));

  let timer = 0;
  /** Search for what the box says now. whole: in everything, even if that takes long. */
  function look({ wait = 0, whole = false } = {}) {
    clearTimeout(timer);
    running?.abort();
    running = null;
    stopped = false;
    open(true);
    timer = setTimeout(() => go(whole), wait);
  }

  async function go(whole) {
    const ask = current();
    const mine = running = new AbortController();
    const { signal } = mine;
    const old = () => mine !== running;
    draw(); // says that it is looking
    // Not all browsers can stop a query: this one waits for the one before, and only the last of those that wait goes on
    await last;
    if (old()) return;
    let done;
    last = new Promise((r) => { done = r; });
    const next = nothing();
    const put = () => { found = next; asked = ask; active = -1; trouble = ""; draw(true); };
    try {
      if (!getDb()) throw new Error("This graph's database is not here any more");
      if (isEmpty(ask)) { names = []; partial = false; put(); return; }
      const titles = await search.names(ask);
      const large = !whole && ask.text.trim() && await search.isLarge();
      if (old()) return;
      names = titles.filter((x) => what === "both" || x.kind === what);
      partial = !!large;
      if (large) {
        const kindsNow = wanted(ask);
        for (const hit of await search.quick(ask, { signal })) if (kindsNow.includes(hit.kind)) next[hit.kind].hits.push(hit);
        if (!old()) put();
        return;
      }
      for (const kind of wanted(ask)) {
        next[kind] = await search.page(kind, ask, { signal });
        if (old()) return;
        put();
      }
      put();
    } catch (err) {
      if (old() || err.cancelled) return;
      found = nothing();
      asked = ask;
      names = [];
      trouble = /regular expression|regex/i.test(err.message) ? "This is not a valid regular expression" : err.message.split("\n")[0];
    } finally {
      done();
      if (!old()) { running = null; draw(); }
    }
  }

  async function more(kind) {
    const mine = running = new AbortController();
    const group = found[kind];
    draw();
    try {
      const next = await search.page(kind, asked, { offset: group.hits.length, signal: mine.signal });
      if (mine !== running) return;
      group.hits.push(...next.hits);
      group.more = next.more;
    } catch (err) {
      if (mine === running && !err.cancelled) trouble = err.message.split("\n")[0];
    } finally {
      if (mine === running) { running = null; draw(); }
    }
  }

  function stop() {
    clearTimeout(timer);
    running?.abort();
    running = null;
    stopped = true;
    draw();
  }

  // ---------- Picking ----------

  const idOf = (hit) => (hit.kind === "node" ? hit.node.id : hit.edge.id);
  /** The node or edge in view, or null. */
  const inView = (hit) => (hit.kind === "node" ? graph.node(hit.node.id) : graph.edges.get(hit.edge.id)) ?? null;
  const recordsOf = (hits) => ({ nodes: hits.flatMap((x) => (x.kind === "node" ? [x.node] : x.nodes)), edges: hits.filter((x) => x.kind === "edge").map((x) => x.edge) });

  function pick(hit) {
    const added = inView(hit) ? 0 : graph.add(recordsOf([hit])).nodes;
    const x = inView(hit);
    if (!x) return; // no room: it was said
    const at = hit.kind === "node" ? { node: x } : { edge: x };
    if (x.off) graph.say("It is hidden in the legend");
    else { graph.hover(null); graph.select(at); show(at, true); }
    if (added) { arriving = x; joins.offer(); }
  }

  function addAll() {
    const { nodes, edges } = graph.add(recordsOf(all()));
    graph.say(nodes ? `${num(nodes)} ${nodes === 1 ? "node" : "nodes"} added` : `${num(edges)} ${edges === 1 ? "edge" : "edges"} added`);
    if (nodes) joins.offer();
  }

  /** A label or type found by its name: from then on it is a filter. */
  function useName({ kind, name }) {
    input.value = "";
    setFilter(kind === "node" ? "labels" : "types", name, true);
  }

  // ---------- The list ----------

  const all = () => [...found.node.hits, ...found.edge.hits];
  const nameOfNode = (n) => graph.names.node(n);

  function reason(x) {
    const why = asked && reasonOf(asked, x);
    return why && h("small", { class: "g-why" }, `${why.key}: `, why.before, why.match && h("mark", { text: why.match }), why.after);
  }

  function row(hit, i) {
    const { kind, node, edge, nodes } = hit;
    const x = inView(hit);
    const point = () => { const now = inView(hit); if (now && !now.off) graph.hover({ [kind]: now, spot: true }); };
    const text = kind === "node"
      ? h("span", { class: "g-hit" }, h("b", { text: nameOfNode(node) }), reason(node))
      : h("span", { class: "g-hit" }, h("b", {}, nameOfNode(nodes[0]), h("i", { style: { color: typeColor(getDb(), edge.type) }, text: ` ${edge.type} → ` }), nameOfNode(nodes[1])), reason(edge));
    return h("button", { type: "button", role: "option", id: `g-hit-${i}`, class: "g-hitrow", tabindex: -1, "aria-selected": String(i === active), onPointerenter: point, onPointerleave: () => graph.hover(null), onClick: () => pick(hit) },
      kind === "node" ? glyph(getDb(), node) : h("i", { class: "g-key line", style: { "--c": typeColor(getDb(), edge.type) } }), text,
      h("em", { class: x ? "in" : null, text: x ? "In view" : kind === "node" ? node.labels[0] ?? "" : "" }));
  }

  const nameRow = (x) => h("button", { type: "button", class: "g-hitrow", tabindex: -1, onClick: () => useName(x) },
    mark(x.kind === "node" ? "labels" : "types", x.name),
    h("span", { class: "g-hit" }, h("b", { text: x.name })), h("em", { text: `${x.kind === "node" ? "Label" : "Edge type"} · ${shortCount(x.count)}` }));

  const upTo = ({ hits, more: others }) => `${num(hits.length)}${others ? "+" : ""}`;

  function section(kind, title, from) {
    const group = found[kind];
    if (!group.hits.length) return [];
    return [
      title && h("h6", {}, title, h("small", { text: upTo(group) })),
      ...group.hits.map((hit, i) => row(hit, from + i)),
      group.more && h("button", { type: "button", class: "g-hitmore", disabled: !!running, text: `Show ${PAGE} more`, onClick: () => more(kind) }),
    ];
  }

  /** top: show the start of the list, as it is a new one. */
  function draw(top = false) {
    if (panel.hidden) return;
    const hits = all();
    const both = found.node.hits.length > 0 && found.edge.hits.length > 0;
    const at = list.scrollTop;
    field.classList.toggle("bad", !!trouble);
    list.replaceChildren(...[...names.map(nameRow), ...section("node", both && "Nodes", 0), ...section("edge", both && "Edges", found.node.hits.length)].filter(Boolean));
    list.scrollTop = top ? 0 : at;
    input.setAttribute("aria-activedescendant", active >= 0 ? `g-hit-${active}` : "");

    const away = hits.filter((x) => !inView(x)).length;
    const says = trouble || (running ? "Searching…" : stopped ? "Stopped" : !asked || isEmpty(asked) ? "Type an ID, a word or a value, or add a filter."
      : partial ? (hits.length ? "Press Enter to look in every property." : "Press Enter to search this large database.")
        : !hits.length ? (names.length ? "" : "Nothing found")
          : `${num(hits.length)}${found.node.more || found.edge.more ? "+" : ""} ${hits.length === 1 ? "result" : "results"}`);
    foot.replaceChildren(...[
      h("span", { class: trouble ? "bad" : null, role: "status", text: says }),
      running && h("button", { type: "button", class: "g-mini", text: "Stop", onClick: stop }),
      !running && away > 1 && h("button", { type: "button", class: "g-mini", title: "Add the results listed to view", text: `Add all ${num(away)}`, onClick: addAll }),
    ].filter(Boolean));
  }

  // ---------- Keys and the rest ----------

  function step(by) {
    const count = all().length;
    if (!count) return;
    active = Math.max(-1, Math.min(count - 1, active + by));
    draw();
    const x = list.querySelector(`#g-hit-${active}`);
    x?.scrollIntoView({ block: "nearest" });
    const hit = all()[active];
    const now = hit && inView(hit);
    graph.hover(now && !now.off ? { [hit.kind]: now, spot: true } : null);
  }

  input.addEventListener("input", () => look({ wait: TYPING }));
  input.addEventListener("focus", () => open(true));
  input.addEventListener("click", () => open(true));
  input.addEventListener("keydown", (e) => {
    if (e.isComposing) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { open(true); step(e.key === "ArrowDown" ? 1 : -1); }
    else if (e.key === "Enter") {
      const same = asked && JSON.stringify(asked) === JSON.stringify(current());
      const hit = same && !running ? all()[active >= 0 ? active : partial ? -1 : 0] : null;
      if (hit) pick(hit);
      else look({ whole: true });
    } else return;
    e.preventDefault();
  });
  el.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || panel.hidden || el.querySelector(".menu-wrap.open")) return;
    e.preventDefault();
    e.stopPropagation();
    if (running) stop();
    else { open(false); input.blur(); show(null); }
  });
  const onDown = (e) => { if (!el.contains(e.target)) open(false); };
  document.addEventListener("pointerdown", onDown, true);
  const off = graph.on((event) => {
    if (event === "placed" && arriving) {
      const at = graph.selected;
      if (at && (at.node ?? at.edge) === arriving) show(at, true);
      arriving = null;
    }
    if (["graph", "names", "colors"].includes(event)) draw(); });

  return {
    el,
    focus() { input.focus(); input.select(); },
    dispose() {
      clearTimeout(timer);
      running?.abort();
      running = null;
      joins.dispose();
      document.removeEventListener("pointerdown", onDown, true);
      off();
    },
  };
}
