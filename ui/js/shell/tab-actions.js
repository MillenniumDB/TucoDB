// What the keys do to tabs: move between them, close and reopen, rename. Registered by dock.js.
// Closed tabs are remembered (until the page reloads) so closing never loses a query.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import * as snippets from "../snippets.js";
import { toast } from "../dom.js";
import { renameTab } from "./tab.js";

const KEEP = 20;

/**
 * instances: Map of panel id to view; newQuery(group, db, opts) opens a tab.
 * Returns { closed(api) }, to call when a tab closes, while its view is still alive.
 */
export function initTabActions({ dock, instances, newQuery }) {
  const closed = []; // { title, text, db, snippet, group }, the latest last

  /** Every tab as seen: panes from left to right and top to bottom, and the tabs of each in order. */
  function inOrder() {
    const at = (g) => g.element.getBoundingClientRect();
    return [...dock.groups].sort((a, b) => at(a).left - at(b).left || at(a).top - at(b).top).flatMap((g) => g.panels);
  }

  /** Make a tab active, and put the keys in it. */
  function goTo(panel) {
    if (!panel) return;
    panel.api.setActive();
    focusActive();
  }

  function focusActive() {
    const view = instances.get(dock.activePanel?.id);
    if (view?.focus) view.focus();
    else document.activeElement?.blur?.();
  }

  function step(by) {
    const all = inOrder();
    goTo(all[(all.indexOf(dock.activePanel) + by + all.length) % all.length]);
  }

  actions.register("goToTab", (n) => goTo(inOrder()[n - 1]));
  actions.register("previousTab", () => step(-1));
  actions.register("nextTab", () => step(1));
  actions.register("focusActiveTab", focusActive);
  actions.register("renameActiveTab", () => { if (dock.activePanel) renameTab(dock.activePanel.id); });

  actions.register("closeTab", () => {
    const panel = dock.activePanel;
    if (!panel || panel.params?.pinned) return;
    // On to the tab at its right, or else its left, so the key can be pressed again.
    const { panels } = panel.group;
    const i = panels.indexOf(panel);
    (panels[i + 1] ?? panels[i - 1])?.api.setActive();
    panel.api.close();
    focusActive();
  });

  actions.register("reopenTab", () => {
    const tab = closed.pop();
    if (!tab) { toast("No closed tabs to reopen", "info"); return; }
    // Still linked to its snippet, unless that is gone or open in another tab.
    const linked = snippets.get(tab.snippet) && ![...instances.values()].some((v) => v.snippetId?.() === tab.snippet);
    newQuery(
      dock.groups.includes(tab.group) ? tab.group : undefined,
      dbs.all().includes(tab.db) ? tab.db : undefined,
      { text: tab.text, title: tab.title, snippet: linked ? tab.snippet : undefined },
    );
  });

  return {
    closed(api, view) {
      if (!view.text) return; // Home, or a graph
      closed.push({ title: api.title, text: view.text(), db: view.db(), snippet: view.snippetId(), group: api.group });
      if (closed.length > KEEP) closed.shift();
    },
  };
}
