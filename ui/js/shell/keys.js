// Global keyboard shortcuts. The list shown to users lives in views/home.js.

import * as actions from "../actions.js";
import { closeDrawer, closeMenus } from "../dom.js";

export function initKeys() {
  document.addEventListener("keydown", (e) => {
    // The editor handles its own keys (Ctrl+Enter, Esc closing completions): don't act twice.
    if (e.defaultPrevented) return;
    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();

    let action = null;
    if (mod && !e.shiftKey && !e.altKey && key === "b") action = "toggleSidebar";
    else if (mod && !e.altKey && key === ",") action = "openSettings";
    else if (e.altKey && !mod && e.code === "KeyN") action = "newQuery"; // code, so it works on any layout
    else if (mod && !e.shiftKey && !e.altKey && key === "enter") action = "runQuery";
    else if (mod && e.shiftKey && !e.altKey && key === "enter") action = "analyzeQuery";
    else if (mod && !e.shiftKey && !e.altKey && key === "s") { e.preventDefault(); actions.run("saveQuery"); return; } // never the browser's Save page
    else if (key === "escape") {
      // Esc closes the innermost thing: a menu, then a drawer, then stops the query.
      if (document.querySelector(".menu-wrap.open")) closeMenus();
      else if (closeDrawer() || actions.run("stopQuery")) e.preventDefault();
      return;
    }

    if (action) {
      e.preventDefault();
      actions.run(action);
    }
  });
}
