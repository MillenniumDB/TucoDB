// The list under one kind of edge in a node's card: its neighbors, those in view first. It scrolls on its own and
// reads more as it does.

import { h } from "../dom.js";

const PAGE = 50;

/** kind: { type, dir, count }; draw(x) gives the row of { edge, node }. */
export function createNeighbors({ graph, node, kind: { type, dir, count }, draw }) {
  const wayOf = (e) => (e.s === e.t ? "self" : e.s === node ? "out" : "in");
  const here = node.all.filter((e) => e.type === type && wayOf(e) === dir);
  const ask = { node, type, dir, limit: PAGE, seen: new Set(here.map((e) => e.id)), passed: 0 }; // source.aroundMany
  const list = h("div", { class: "g-scroll" });
  const note = h("p", { class: "g-sub", text: "Reading…" });
  const el = h("div", { class: "g-near" }, list, note);
  const items = [];
  let shown = 0; // of those in view
  let busy = false;
  let done = false;

  async function next() {
    const out = here.slice(shown, shown + PAGE).map((edge) => ({ edge, node: edge.s === node ? edge.t : edge.s }));
    shown += out.length;
    if (out.length < PAGE && ask.seen.size < count) {
      const [{ found, passed, ended }] = await graph.source.aroundMany([ask]);
      for (const x of found) ask.seen.add(x.edge.id);
      ask.passed += passed;
      out.push(...found);
      if (ended) done = true;
    }
    if (shown >= here.length && ask.seen.size >= count) done = true;
    return out;
  }

  async function more() {
    if (busy || done) return;
    busy = true;
    const found = await graph.reads(next);
    busy = false;
    if (!found) done = true; // it said why
    items.push(...(found ?? []));
    list.append(...(found ?? []).map(draw));
    note.textContent = "";
  }

  list.addEventListener("scroll", () => { if (list.scrollTop + list.clientHeight > list.scrollHeight - 200) more(); }, { passive: true });
  more();

  let top = 0;
  return {
    el,
    /** Before the card is drawn again, and after: elements that are moved lose how far they were scrolled. */
    leave() { if (list.isConnected) top = list.scrollTop; },
    back() { list.scrollTop = top; },
    /** Draw the rows again: some may be in view now, or not any more. */
    redraw() { list.replaceChildren(...items.map(draw)); },
  };
}
