// The list of keyboard shortcuts, on Home and in a dialog (F1). The keys themselves are handled in
// keys.js (anywhere), editor/editor.js, views/grid.js and the Explorer's rows.

import * as actions from "../actions.js";
import { button, h } from "../dom.js";
import { keyCaps, tip } from "../platform.js";

// [what, combo, another combo, ...]
const GROUPS = [
  ["Tabs", [
    ["New query", "Alt+N"],
    ["Close", "Alt+W"],
    ["Reopen the last closed", "Alt+Shift+W"],
    ["Go to a tab (1 is Home)", "Alt+1…9"],
    ["Previous, next", "Alt+PgUp", "Alt+PgDn"],
    ["Rename", "F2"],
  ]],
  ["Query", [
    ["Run", "Ctrl+Enter"],
    ["Explain", "Alt+X"],
    ["Explain analyze", "Ctrl+Shift+Enter"],
    ["Stop", "Esc"],
    ["Save as snippet", "Ctrl+S"],
    ["Editor or results", "Alt+R"],
  ]],
  ["Editor", [
    ["Suggestions", "Control+Space"],
    ["Find and replace", "Ctrl+F"],
    ["Comment line", "Ctrl+/"],
    ["Move line", "Alt+↑", "Alt+↓"],
  ]],
  ["Results", [
    ["Filter rows", "Ctrl+F"],
    ["Stretch the selection", "Shift+arrows"],
    ["Select all", "Ctrl+A"],
    ["Copy", "Ctrl+C"],
    ["Show the full value", "Enter"],
  ]],
  ["Graph", [
    ["Search the database", "Ctrl+F"],
    ["Fit to view", "F"],
    ["Remove from view", "Del"],
  ]],
  ["General", [
    ["Import data", "Alt+I"],
    ["Sidebar", "Ctrl+B"],
    ["Rename in the Explorer", "F2"],
    ["Delete in the Explorer", "Del"],
    ["Settings", "Ctrl+,"],
    ["Shortcuts", "F1"],
  ]],
];

export function createShortcutList() {
  return h("div", { class: "keys" }, GROUPS.map(([name, rows]) => h("section", {}, h("h4", { text: name }),
    rows.map(([label, ...combos]) => h("div", { class: "key-row" }, label,
      h("span", {}, combos.map((combo) => h("span", { class: "combo" }, keyCaps(combo).map((k) => h("kbd", { text: k }))))))))));
}

let open = null;

/** Show the list in a dialog, or close it. */
function toggle() {
  if (open) { open.close(); return; }
  const close = button({ icon: "x", title: tip("Close", "Esc"), onClick: () => dlg.close() });
  const dlg = h("dialog", { class: "dialog keys-dialog", "aria-label": "Keyboard shortcuts" },
    h("div", { class: "keys-head" }, h("h2", { text: "Keyboard shortcuts" }), close), createShortcutList());
  const back = document.activeElement;
  dlg.addEventListener("close", () => { open = null; dlg.remove(); back?.focus?.({ preventScroll: true }); });
  // Other shortcuts wait while it is open; the browser closes it on Esc.
  dlg.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "F1") { e.preventDefault(); dlg.close(); }
  });
  dlg.addEventListener("click", (e) => { if (e.target === dlg) dlg.close(); }); // the backdrop
  document.body.append(dlg);
  open = dlg;
  dlg.showModal();
}

export function initShortcuts() {
  actions.register("showShortcuts", toggle);
}
