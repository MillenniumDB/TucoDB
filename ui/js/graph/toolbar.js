// The toolbar of a graph tab.

import { button, h, menu } from "../dom.js";
import { icon } from "../icons.js";
import { typeColor } from "./colors.js";
import { holdButton } from "./hold.js";
import { createNamesPanel } from "./names-panel.js";
import { createSearchBox } from "./search-box.js";

const upTo = (n) => `+${n.toLocaleString("en-US")}`;

/** Expand from every node in view: entries for a menu (dom.js). The counts are what is left, at most. */
function expandItems(graph, db) {
  const left = graph.uncounted();
  if (left) return [{ note: `Counting edges: ${(graph.nodes.length - left).toLocaleString("en-US")} of ${graph.nodes.length.toLocaleString("en-US")} nodes` }];
  const types = graph.beyondAll();
  if (!types.length) return [{ note: "Every edge of these nodes is in view" }];
  const total = types.reduce((sum, [, n]) => sum + n, 0);
  return [
    { heading: "From every node" },
    { icon: "plus", strong: true, label: "All types", count: upTo(total), onClick: () => graph.expandAll() }, "-",
    ...types.map(([type, n]) => ({ icon: "edge", ink: typeColor(db, type), label: type, count: upTo(n), onClick: () => graph.expandAll(type) })),
  ];
}

export function createToolbar({ graph, getDb, show }) {
  const search = createSearchBox({ graph, getDb, show });
  const panel = createNamesPanel({ graph });
  const namesBtn = h("button", { type: "button", class: "btn sm", title: "What nodes and edges are called", "aria-haspopup": "dialog", "aria-expanded": "false", onClick: () => openNames(panel.el.hidden) },
    icon("tag"), "Names", icon("chevD", "small"));
  const namesWrap = h("div", { class: "menu-wrap" }, namesBtn, panel.el);
  const arrangeBtn = button({ icon: "graph", label: "Arrange", size: "sm", title: "Find a new place for every node", onClick: () => graph.arrange() });
  const expandBtn = h("button", { type: "button", class: "btn sm", title: "Add the edges of every node in view" }, icon("plus"), "Expand", icon("chevD", "small"));
  const expandMenu = menu(expandBtn, []);
  expandBtn.addEventListener("click", () => { drawExpand(); if (graph.uncounted()) graph.reads(graph.countAll); });
  const looseBtn = button({ icon: "broom", label: "Remove unconnected nodes", size: "sm", onClick: () => graph.removeUnconnected() });
  const clearBtn = holdButton({ icon: "x", label: "Clear view", title: "Hold to take everything out of view. The database doesn't change.", onDone: () => graph.clear() });
  const el = h("div", { class: "toolbar g-tools" }, search.el, namesWrap, expandMenu, arrangeBtn, looseBtn, h("div", { class: "grow" }), clearBtn);

  function openNames(on) {
    panel.el.hidden = !on;
    namesBtn.setAttribute("aria-expanded", String(on));
    if (on) panel.draw();
  }
  const onDown = (e) => { if (!panel.el.hidden && !namesWrap.contains(e.target)) openNames(false); };
  document.addEventListener("pointerdown", onDown, true);
  namesWrap.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || panel.el.hidden) return;
    e.preventDefault();
    e.stopPropagation();
    openNames(false);
    namesBtn.focus();
  });

  const drawExpand = () => expandMenu.setItems(expandItems(graph, getDb()));

  function draw() {
    const none = !graph.nodes.length;
    for (const b of [namesBtn, expandBtn, arrangeBtn, clearBtn]) b.disabled = none;
    const loose = graph.unconnected().length;
    looseBtn.disabled = !loose;
    looseBtn.title = loose ? `${loose.toLocaleString("en-US")} in view. The database doesn't change.` : "Every node in view has an edge";
    if (none) openNames(false);
  }
  const off = graph.on((what) => { if (what === "graph") draw(); if (what === "counts" && expandMenu.classList.contains("open")) drawExpand(); });
  draw();
  return { el, search: search.focus, dispose() { search.dispose(); document.removeEventListener("pointerdown", onDown, true); panel.dispose(); off(); } };
}

