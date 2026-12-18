// Query tab: toolbar, editor on top, results below, with a resizable split between them.
// M1 is the layout only: the engine (M2), the editor (M3) and the results grid (M4) plug in here.

import { button, empty, h, menu, tabs } from "../dom.js";
import { icon } from "../icons.js";
import * as settings from "../settings.js";
import { splitter } from "../shell/split.js";

const EDITOR_MIN = 60;
const RESULTS_MIN = 90; // dragging the split closer than this to the bottom collapses the results

const SOON = "Arrives with the engine (M2)";

export function create() {
  const runMenu = menu(button({ icon: "chevD", variant: "primary", title: "Run options", disabled: true }), [
    { icon: "play", label: "Run", kbd: "Ctrl ↵", disabled: true },
    { icon: "tree", label: "Explain", disabled: true },
    { icon: "gauge", label: "Explain analyze", kbd: "Ctrl ⇧ ↵", disabled: true },
  ]);

  const toolbar = h("div", { class: "toolbar" },
    h("div", { class: "split-btn" }, button({ label: "Run", icon: "play", variant: "primary", title: SOON, disabled: true }), runMenu),
    button({ label: "Stop", icon: "stop", variant: "danger", title: "Stop (Esc)", disabled: true }),
    h("span", { class: "timer" }, icon("clock"), h("span", { text: "—" })),
    h("div", { class: "sep" }),
    h("button", { type: "button", class: "chip", title: "Target database", disabled: true },
      h("span", { class: "dot idle" }), "No database", icon("chevD")),
    h("div", { class: "grow" }),
    button({ label: "Explain", icon: "tree", size: "sm", title: SOON, disabled: true }),
    button({ label: "Analyze", icon: "gauge", size: "sm", title: SOON, disabled: true }),
    h("div", { class: "sep" }),
    button({ icon: "bookmark", size: "sm", title: "Save as snippet", disabled: true }),
    button({ icon: "copy", size: "sm", title: "Copy query", disabled: true }));

  const editor = h("div", { class: "editor" },
    h("textarea", { spellcheck: "false", "aria-label": "MQL editor", placeholder: "// Write MQL here\nMATCH (?n) RETURN ?n LIMIT 10" }));

  const resultTabs = tabs({
    items: [
      { id: "table", label: "Results", icon: "table", badge: "0", badgeVariant: "acc" },
      { id: "plan", label: "Plan", icon: "tree" },
      { id: "msgs", label: "Messages", icon: "msg", badge: "0" },
    ],
  });
  const collapseBtn = button({ icon: "chevD", size: "sm", class: "btn sm icon collapse-btn", title: "Collapse results", onClick: () => setCollapsed(!view.classList.contains("res-collapsed")) });
  const results = h("div", { class: "results" },
    h("div", { class: "res-head" }, resultTabs.el, h("div", { class: "grow" }), collapseBtn),
    h("div", { class: "res-body" }, empty({ icon: "play", title: "No results yet", text: "Run a query to see rows, its plan and messages here.", big: true })));

  const hsplit = h("div", { class: "hsplit", role: "separator", "aria-orientation": "horizontal", title: "Drag to resize · double-click to reset" });
  const view = h("div", { class: "query-view" }, toolbar, editor, hsplit, results);

  function setHeight(px) {
    view.style.setProperty("--editor-h", px + "px");
    settings.set("editorHeight", px);
  }
  function setCollapsed(collapsed) {
    view.classList.toggle("res-collapsed", collapsed);
    collapseBtn.title = collapsed ? "Show results" : "Collapse results";
    settings.set("resultsCollapsed", collapsed);
  }

  splitter(hsplit, {
    host: view,
    size: (e) => e.clientY - editor.getBoundingClientRect().top,
    min: EDITOR_MIN,
    max: () => view.clientHeight - toolbar.offsetHeight - RESULTS_MIN,
    collapseAbove: () => view.clientHeight - toolbar.offsetHeight - RESULTS_MIN / 2,
    isCollapsed: () => view.classList.contains("res-collapsed"),
    current: () => settings.get("editorHeight"),
    apply: setHeight,
    collapse: setCollapsed,
    reset: () => { setCollapsed(false); setHeight(settings.DEFAULTS.editorHeight); },
  });

  // All query tabs share one split, so a change in one shows in the others.
  const sync = () => {
    view.style.setProperty("--editor-h", settings.get("editorHeight") + "px");
    view.classList.toggle("res-collapsed", settings.get("resultsCollapsed"));
  };
  sync();
  const unsubscribe = settings.onChange((key) => {
    if (key === "editorHeight" || key === "resultsCollapsed") sync();
  });

  return {
    element: view,
    onShow: () => editor.querySelector("textarea").focus(),
    dispose: unsubscribe,
  };
}
