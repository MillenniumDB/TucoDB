// Global keyboard shortcuts. The list shown to users is in shortcuts.js. Browsers keep Ctrl+W, Ctrl+T,
// Ctrl+N and Ctrl+Tab for themselves, so the keys for tabs use Alt.

import * as actions from "../actions.js";
import { closeDrawer, closeMenus } from "../dom.js";

const CTRL = { b: "toggleSidebar", enter: "runQuery", s: "saveQuery", ",": "openSettings" };
const CTRL_SHIFT = { enter: "analyzeQuery" };
const ALT = {
  n: "newQuery", w: "closeTab", r: "switchPane", x: "explainQuery", i: "toggleImport",
  pageup: "previousTab", pagedown: "nextTab",
};
const ALT_SHIFT = { w: "reopenTab" };
const HOLD = new Set(["previousTab", "nextTab"]); // these go on while the key is held down

/** The letter pressed: as the layout has it, or by its place where Alt or the layout types another character. */
function letter(e) {
  const key = e.key.toLowerCase();
  return /^[a-z]$/.test(key) ? key : /^Key([A-Z])$/.exec(e.code)?.[1].toLowerCase() ?? key;
}

function actionFor(e) {
  const mod = e.ctrlKey || e.metaKey;
  if (mod && e.altKey) return null; // AltGr on Windows
  if (mod) return (e.shiftKey ? CTRL_SHIFT : CTRL)[e.key.toLowerCase()];
  if (e.altKey) return (e.shiftKey ? ALT_SHIFT : ALT)[letter(e)];
  if (e.shiftKey) return null;
  if (e.key === "F1") return "showShortcuts";
  if (e.key === "F2" && !e.target.closest?.("#side, .drawer")) return "renameActiveTab"; // rows there have their own
  return null;
}

export function initKeys() {
  document.addEventListener("keydown", (e) => {
    // The editor handles its own keys (Ctrl+Enter, Esc closing completions): don't act twice.
    if (e.defaultPrevented) return;

    if (e.key === "Escape") {
      // Esc closes the innermost thing: a menu, then a drawer, then stops the query.
      if (document.querySelector(".menu-wrap.open")) closeMenus();
      else if (closeDrawer() || actions.run("stopQuery")) e.preventDefault();
      return;
    }

    const tab = e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && /^Digit([1-9])$/.exec(e.code);
    const action = tab ? "goToTab" : actionFor(e);
    if (!action) return;
    e.preventDefault();
    if (e.repeat && !HOLD.has(action)) return; // holding Alt+W must not close every tab
    closeMenus();
    if (tab) actions.run(action, Number(tab[1]));
    else actions.run(action);
  });
}
