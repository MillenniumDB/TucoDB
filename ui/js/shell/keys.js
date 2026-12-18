// Global keyboard shortcuts. The list shown to users lives in views/home.js.

import * as actions from "../actions.js";
import { closeMenus } from "../dom.js";

export function initKeys() {
  document.addEventListener("keydown", (e) => {
    const mod = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();

    let action = null;
    if (mod && !e.shiftKey && !e.altKey && key === "b") action = "toggleSidebar";
    else if (mod && !e.altKey && key === ",") action = "openSettings";
    else if (e.altKey && !mod && e.code === "KeyN") action = "newQuery"; // code, so it works on any layout
    else if (key === "escape") {
      closeMenus();
      if (actions.run("closeSettings")) e.preventDefault();
      return;
    }

    if (action) {
      e.preventDefault();
      actions.run(action);
    }
  });
}
