// Graph tab: nodes and edges of one database, drawn. It starts with what a query found, or with nothing, and
// what is added to it adds up. This file only puts the parts together (js/graph/): each is created with the
// graph and the stage, gives an element, and follows the graph on its own. To add one, add it to PARTS.
//
// params: { db, rows (of a query, to take nodes and edges from), contents (of another graph) }

import * as dbs from "../dbs.js";
import { h, toast } from "../dom.js";
import { loadTypes } from "../edge-colors.js";
import { plural } from "../format.js";
import { removeEdges } from "../graph/ask.js";
import { createCard, CARD_WIDTH } from "../graph/card.js";
import { learnLabels } from "../graph/colors.js";
import { collect, read } from "../graph/from-rows.js";
import { createGraph } from "../graph/graph.js";
import { createLegend } from "../graph/legend.js";
import { stageMenu } from "../graph/menus.js";
import { createSource } from "../graph/source.js";
import { createStage } from "../graph/stage.js";
import { createSuggestions } from "../graph/suggestions.js";
import { createToolbar } from "../graph/toolbar.js";
import { createZoom } from "../graph/zoom.js";

/** What goes over the stage. */
const PARTS = [createLegend, createZoom, createSuggestions, createCard];

export function create(params = {}) {
  let db = params.db ?? dbs.inUse() ?? dbs.all().at(-1) ?? null;
  const getDb = () => {
    if (db) db = dbs.latest(db); // it may have been saved meanwhile
    return db && dbs.all().includes(db) ? db : null;
  };

  const source = createSource(getDb);
  const graph = createGraph({ source, ref: db?.ref ?? "", onError: (err) => toast(err.message.split("\n")[0], "alert", 5000) });
  const parts = [];
  const stage = createStage({
    graph,
    getDb: () => db, // its colors stay, even if it is gone
    covered: () => (graph.selected ? CARD_WIDTH : 0),
    beside: () => (graph.nodes.length ? view.querySelector(".g-legend").offsetWidth : 0),
    onExpand: (n) => graph.expand(n),
    onMenu: (e, x) => stageMenu(e, x, { graph, stage, getDb: () => db }),
    onError: (err) => toast(`The graph can't be drawn: ${err.message}`, "alert", 6000),
  });
  const ctx = { graph, stage, getDb: () => db, show: stage.show };
  const toolbar = createToolbar(ctx);
  parts.push(toolbar, ...PARTS.map((make) => make(ctx)));

  const note = h("div", { class: "g-note" });
  const reading = h("div", { class: "g-reading g-glass", hidden: true, text: "Reading…" });
  stage.el.append(note, ...parts.slice(1).map((p) => p.el), reading);
  const place = h("span", { class: "st-db" });
  const facts = h("span", { class: "st-facts" });
  const status = h("footer", { class: "status" }, place, facts, h("div", { class: "grow" }), h("span", { class: "g-hint", text: "Double-click to expand · right-click for more · drag to place" }));
  const view = h("div", { class: "query-view g-view", onKeydown: onKey }, toolbar.el, stage.el, status);

  // ---------- What it says ----------

  function drawNote() {
    const none = !graph.nodes.length;
    const hidden = !none && graph.nodes.every((n) => n.off);
    note.hidden = !(hidden || (none && !graph.reading));
    if (note.hidden) return;
    note.replaceChildren(...(hidden ? [h("b", { text: "Everything is hidden" }), h("span", { text: "Bring it back from the legend." })]
      : [h("b", { text: "Nothing here yet" }), h("span", { text: "Search the database, or run a query and press Graph over its results." })]));
  }

  function drawStatus() {
    const now = getDb();
    const trouble = now && dbs.trouble(now);
    place.replaceChildren(h("span", { class: !now ? "dot idle" : trouble ? "dot bad" : "dot" }),
      now ? [now.name, dbs.placeOf(now), trouble].filter(Boolean).join(" · ") : db ? `${db.name} is not here any more` : "No database");
    const hiddenNodes = graph.nodes.filter((n) => n.off).length;
    const hiddenEdges = graph.edges.size - graph.links.length;
    const hidden = [hiddenNodes && plural(hiddenNodes, "node"), hiddenEdges && plural(hiddenEdges, "edge")].filter(Boolean);
    facts.replaceChildren(...(graph.nodes.length ? [
      h("span", { class: "st-main", text: plural(graph.nodes.length, "node") }), h("span", { class: "st-main", text: plural(graph.edges.size, "edge") }),
      hidden.length > 0 && h("span", { text: `${hidden.join(" and ")} hidden` }),
    ].filter(Boolean) : []));
  }

  let wait = 0;
  const off = [
    graph.on((what) => {
      if (what === "reading" || what === "placing") {
        clearTimeout(wait);
        reading.textContent = graph.reading ? "Reading…" : "Arranging…";
        if (!graph.reading && !graph.placing) reading.hidden = true;
        else if (reading.hidden) wait = setTimeout(() => { reading.hidden = false; }, 250); // quick ones don't flash
      }
      if (what === "reading" || what === "graph") drawNote();
      if (what === "graph") drawStatus();
    }),
    dbs.onChange(() => { drawStatus(); drawNote(); }),
  ];

  // ---------- Keys ----------

  function onKey(e) {
    if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      toolbar.search();
      return;
    }
    if (e.target.matches("input") || e.ctrlKey || e.metaKey || e.altKey) return;
    const { selected } = graph;
    if (e.key === "Escape" && selected && !document.querySelector(".menu-wrap.open")) { graph.select(null); stage.focus(); }
    else if (e.key.toLowerCase() === "f") stage.fit();
    else if ((e.key === "Delete" || e.key === "Backspace") && selected && !e.target.closest("button")) {
      if (selected.node) graph.removeNode(selected.node);
      else removeEdges(graph, () => graph.removeEdge(selected.edge));
    } else return;
    e.preventDefault();
    e.stopPropagation();
  }

  // ---------- Start ----------

  async function start() {
    if (!db) return;
    await graph.reads(() => Promise.all([learnLabels(db), loadTypes(db)]));
    if (params.contents) graph.add(params.contents);
    else if (params.rows) {
      const found = await graph.reads(() => read(source, collect(params.rows)));
      if (!found) return;
      if (found.more) toast(`Only the first ${plural(found.nodes.length, "node")} of the result: more don't fit yet`, "info", 5000);
      graph.add(found);
    }
    params.rows = null; // so a big result can go
  }
  drawNote();
  drawStatus();
  start();

  return {
    element: view,
    db: getDb,
    /** What opens a copy of this tab. */
    contents: graph.contents,
    focus: stage.focus,
    onShow() { stage.setLive(true); },
    onHide() { stage.setLive(false); },
    dispose() {
      clearTimeout(wait);
      graph.stopPlacing();
      graph.stopCounting();
      stage.dispose();
      for (const p of parts) p.dispose?.();
      for (const fn of off) fn();
    },
  };
}
