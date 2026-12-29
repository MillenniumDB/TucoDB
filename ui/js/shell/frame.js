// The frame around the tabs: rail buttons, sidebar width and collapse, theme toggle.

import * as actions from "../actions.js";
import { icon } from "../icons.js";
import { tip } from "../platform.js";
import * as settings from "../settings.js";
import { currentTheme, onThemeChange, toggleTheme } from "../theme.js";
import { splitter } from "./split.js";

const SIDE_MIN = 200;
const SIDE_MAX = 560;
const SIDE_SNAP = 150; // dragging narrower than this collapses the sidebar
const SIDE_OPEN = 40;  // dragging a collapsed sidebar this far opens it

export function initFrame() {
  const app = document.getElementById("app");
  const rail = app.querySelector(".rail");

  const setWidth = (px) => {
    app.style.setProperty("--side-w", px + "px");
    settings.set("sideWidth", px);
  };
  const setCollapsed = (collapsed) => {
    app.classList.toggle("side-collapsed", collapsed);
    settings.set("sideCollapsed", collapsed);
  };
  setWidth(settings.get("sideWidth"));
  setCollapsed(settings.get("sideCollapsed"));

  splitter(document.getElementById("vsplit"), {
    host: app,
    size: (e) => e.clientX - rail.offsetWidth,
    min: SIDE_MIN,
    max: () => SIDE_MAX,
    collapseBelow: SIDE_SNAP,
    openAbove: SIDE_OPEN,
    isCollapsed: () => app.classList.contains("side-collapsed"),
    current: () => settings.get("sideWidth"),
    apply: setWidth,
    collapse: setCollapsed,
    reset: () => { setCollapsed(false); setWidth(settings.DEFAULTS.sideWidth); },
  });

  actions.register("toggleSidebar", () => setCollapsed(!app.classList.contains("side-collapsed")));
  actions.register("toggleTheme", toggleTheme);

  // Any element with data-act runs that action on click (rail, static markup).
  document.addEventListener("click", (e) => {
    const el = e.target.closest("[data-act]");
    if (el && el.getAttribute("aria-disabled") !== "true") actions.run(el.dataset.act);
  });

  rail.querySelector('[data-act="toggleSidebar"]').dataset.tip = tip("Query workspace", "Ctrl+B");
  rail.querySelector('[data-act="openSettings"]').dataset.tip = tip("Settings", "Ctrl+,");

  const themeBtn = rail.querySelector('[data-act="toggleTheme"]');
  const showTheme = () => {
    const now = currentTheme();
    const next = now === "dark" ? "light" : "dark";
    themeBtn.replaceChildren(icon(now === "dark" ? "moon" : "sun"));
    themeBtn.dataset.tip = `Switch to ${next} theme`;
    themeBtn.setAttribute("aria-label", `Switch to ${next} theme`);
  };
  onThemeChange(showTheme);
  showTheme();
}
