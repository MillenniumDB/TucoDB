// Tabs and panes (dockview). Home is pinned: always first in its group, never closed.
// A view is a module that exports create(params) -> { element, dispose?, onShow?, onHide? }.

import { createDockview } from "../../vendor/dockview/dockview-core.js";
import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, toast } from "../dom.js";
import { tip } from "../platform.js";
import * as graph from "../views/graph.js";
import * as home from "../views/home.js";
import * as query from "../views/query.js";
import { Tab } from "./tab.js";
import { initTabActions } from "./tab-actions.js";

const VIEWS = { home, query, graph };
const HOME = "home";
// The least height of a pane when they are stacked: tabs, toolbar, status bar, and the minimums of the editor and the
// results (views/query.js). So dragging the line between two panes never hides the results of one.
const PANE_MIN = 330;

class ViewRenderer {
  constructor(name) {
    this.view = VIEWS[name];
    this.element = document.createElement("div");
    this.element.style.height = "100%";
  }
  init({ params, api }) {
    this.instance = this.view.create(params, api);
    this.element.append(this.instance.element);
    instances.set(api.id, this.instance);
    this.api = api;
  }
  onShow() { this.instance?.onShow?.(); }
  onHide() { this.instance?.onHide?.(); }
  dispose() {
    if (!this.instance) return;
    tabActions.closed(this.api, this.instance);
    instances.delete(this.api.id);
    this.instance.dispose?.();
  }
}

// "+" after the tabs of every group.
class AddTabAction {
  constructor(group) {
    // Full control size, so it is as easy to hit as a tab.
    this.element = button({ icon: "plus", title: tip("New query", "Alt+N"), class: "btn icon add-tab", onClick: () => newQuery(group) });
  }
  init() {}
  dispose() {}
}

let dock;
let tabActions;
let counter = 0;  // panel ids
let untitled = 0; // "Untitled-N" titles
const instances = new Map(); // panel id -> view instance
const limits = new WeakMap(); // group -> the minimum height it has

/** The view instance of the active tab, if it has the method `name`. */
function activeWith(name) {
  const instance = instances.get(dock.activePanel?.id);
  return typeof instance?.[name] === "function" ? instance : null;
}

export function initDock() {
  dock = createDockview(document.getElementById("dock"), {
    theme: { name: "tuco", className: "dockview-theme-tuco", gap: 0 },
    createComponent: ({ name }) => new ViewRenderer(name),
    createTabComponent: () => new Tab(),
    defaultTabComponent: "tab",
    createLeftHeaderActionComponent: (group) => new AddTabAction(group),
    disableFloatingGroups: true,
    // Many tabs: the strip scrolls (wheel, and the active tab is kept in view), no "more tabs" list.
    disableTabsOverflowList: true,
  });

  dock.addPanel({ id: HOME, component: "home", title: "Home", params: { icon: "home", pinned: true } });

  // Keep Home first: it cannot be dragged, and anything dropped before it is put back after it.
  dock.onWillDragPanel((e) => {
    if (e.panel.id === HOME) e.nativeEvent.preventDefault();
  });
  const keepHomeFirst = () => {
    const panel = dock.getPanel(HOME);
    if (panel && panel.group.panels[0] !== panel) panel.api.moveTo({ group: panel.group, index: 0 });
  };
  dock.onDidMovePanel(keepHomeFirst);
  dock.onDidAddPanel(keepHomeFirst);

  tabActions = initTabActions({ dock, instances, newQuery });
  actions.register("newQuery", () => newQuery());
  actions.register("goHome", () => dock.getPanel(HOME)?.api.setActive());
  // The Explorer's ▷ buttons: a new query tab on db; opts: { text, run, title } opens it with that
  // query (titled after what it is on), and runs it if run is set.
  actions.register("openQueryOn", (db, opts) => newQuery(undefined, db, opts));
  // A snippet: its tab if one is open (focused), else a new tab linked to it. db: the database to be on
  // (default: the tab's own, or the active tab's for a new one); run: runs it too.
  actions.register("openSnippet", (snippet, { run, db } = {}) => {
    const id = [...instances].find(([, inst]) => inst.snippetId?.() === snippet.id)?.[0];
    const panel = id && dock.getPanel(id);
    if (!panel) return newQuery(undefined, db ?? undefined, { text: snippet.text, run, title: snippet.name, snippet: snippet.id });
    panel.api.setActive();
    const tab = instances.get(id);
    if (db && !tab.use(db)) toast("Its tab is still running a query: stop it first", "info", 3000);
    else if (run) tab.run();
  });
  // A graph tab. opts: { db, rows, title }: with the nodes and edges in the rows of a query, or empty.
  actions.register("openGraph", (opts) => newGraph(undefined, opts));
  actions.register("newGraph", () => newGraph());
  // A copy of a tab: a graph with the same nodes and edges, or a query unlinked from its snippet if it had one.
  actions.register("duplicateTab", (id) => {
    const inst = instances.get(id);
    const panel = dock.getPanel(id);
    if (!inst || !panel) return;
    if (inst.contents) { newGraph(panel.group, { db: inst.db(), contents: inst.contents(), title: `${panel.title} (copy)` }); return; }
    newQuery(panel.group, inst.db(), { text: inst.text(), title: `${panel.title} (copy)` });
  });
  actions.register("saveQuery", () => !!activeWith("save")?.save());
  // For a tab's tooltip: the name of the database it runs against.
  actions.register("tabDbName", (id) => instances.get(id)?.db?.()?.name ?? null);

  // The database in use is the active tab's (none on Home): new tabs and snippets start on it.
  const syncDb = () => dbs.setCurrent(instances.get(dock.activePanel?.id)?.db?.() ?? null);
  actions.register("syncDb", syncDb); // a tab whose database changed
  dock.onDidActivePanelChange(syncDb);
  dock.onDidAddPanel(syncDb);
  // Return whether a tab handled it, so the key is left alone otherwise.
  actions.register("runQuery", () => !!activeWith("run")?.run());
  actions.register("explainQuery", () => !!activeWith("run")?.run("explain"));
  actions.register("switchPane", () => activeWith("switchPane")?.switchPane());
  actions.register("analyzeQuery", () => !!activeWith("run")?.run("analyze"));
  actions.register("stopQuery", () => !!activeWith("stop")?.stop());
  dock.onDidLayoutChange(limitPanes);
  new ResizeObserver(limitPanes).observe(document.getElementById("dock"));
  return dock;
}

/** How many panes the tallest stack has, one over another. */
function stacked() {
  const rects = dock.groups.map((g) => g.element.getBoundingClientRect()).sort((a, b) => a.top - b.top);
  const depth = [];
  rects.forEach((r, i) => {
    const above = depth.filter((_, j) => rects[j].bottom <= r.top + 1 && rects[j].left < r.right - 1 && r.left < rects[j].right - 1);
    depth[i] = 1 + Math.max(0, ...above);
  });
  return Math.max(1, ...depth);
}

/** Keep every pane at PANE_MIN or more, or at an equal part of the height if they don't all fit. */
function limitPanes() {
  const height = document.getElementById("dock").clientHeight;
  if (!height) return;
  const minimumHeight = Math.min(PANE_MIN, Math.floor(height / stacked()));
  for (const group of dock.groups) {
    if (limits.get(group) === minimumHeight) continue;
    limits.set(group, minimumHeight);
    group.api.setConstraints({ minimumHeight });
  }
}

/** title, or "title 2", "title 3"... if a tab already has it. */
function uniqueTitle(title) {
  const taken = new Set(dock.panels.map((p) => p.title));
  if (!taken.has(title)) return title;
  let n = 2;
  while (taken.has(`${title} ${n}`)) n += 1;
  return `${title} ${n}`;
}

/** A new graph tab in `group` (default: the active one). opts: what views/graph.js takes, and title (made unique). */
function newGraph(group, { title = "Graph", ...params } = {}) {
  counter += 1;
  const target = group ?? dock.activeGroup;
  dock.addPanel({
    id: `graph-${counter}`, component: "graph", title: uniqueTitle(title), params: { icon: "graph", ...params },
    position: target ? { referenceGroup: target } : undefined,
  });
}

/**
 * A new query tab in `group` (default: the active one), on `db` (default: the active tab's).
 * opts: text, run (right away), title (default "Untitled-N"; made unique), snippet (the id it is linked to).
 */
function newQuery(group, db, { text, run, title, snippet } = {}) {
  counter += 1;
  const target = group ?? dock.activeGroup;
  dock.addPanel({
    id: `query-${counter}`,
    component: "query",
    title: title ? (snippet ? title : uniqueTitle(title)) : `Untitled-${(untitled += 1)}`,
    params: { icon: "terminal", db, text, run, snippet },
    position: target ? { referenceGroup: target } : undefined,
  });
}
