// Tabs and panes (dockview). Home is pinned: always first in its group, never closed.
// A view is a module that exports create(params) -> { element, dispose?, onShow?, onHide? }.

import { createDockview } from "../../vendor/dockview/dockview-core.js";
import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button } from "../dom.js";
import * as home from "../views/home.js";
import * as query from "../views/query.js";
import { Tab } from "./tab.js";

const VIEWS = { home, query };
const HOME = "home";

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
    this.id = api.id;
  }
  onShow() { this.instance?.onShow?.(); }
  onHide() { this.instance?.onHide?.(); }
  dispose() {
    instances.delete(this.id);
    this.instance?.dispose?.();
  }
}

// "+" after the tabs of every group.
class AddTabAction {
  constructor(group) {
    // Full control size, so it is as easy to hit as a tab.
    this.element = button({ icon: "plus", title: "New query (Alt+N)", class: "btn icon add-tab", onClick: () => newQuery(group) });
  }
  init() {}
  dispose() {}
}

let dock;
let counter = 0;
const instances = new Map(); // panel id -> view instance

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

  actions.register("newQuery", () => newQuery());
  actions.register("goHome", () => dock.getPanel(HOME)?.api.setActive());
  // A database chosen in the Explorer: the active query tab runs against it, or a new one if
  // no query tab is active (Home is).
  actions.register("useDb", (db) => {
    dbs.setCurrent(db);
    if (!activeWith("run")) newQuery();
  });
  // Return whether a tab handled it, so the key is left alone otherwise.
  actions.register("runQuery", () => !!activeWith("run")?.run());
  actions.register("analyzeQuery", () => !!activeWith("run")?.run("analyze"));
  actions.register("stopQuery", () => !!activeWith("stop")?.stop());
  return dock;
}

function newQuery(group) {
  counter += 1;
  const target = group ?? dock.activeGroup;
  dock.addPanel({
    id: `query-${counter}`,
    component: "query",
    title: `Query ${counter}`,
    params: { icon: "terminal" },
    position: target ? { referenceGroup: target } : undefined,
  });
}
