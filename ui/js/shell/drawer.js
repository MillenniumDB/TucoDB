// Settings drawer: theme, plus the engine settings that later milestones read from settings.js.

import * as actions from "../actions.js";
import { button, h, segmented, toast } from "../dom.js";
import * as settings from "../settings.js";
import { onThemeChange, setTheme, themeChoice } from "../theme.js";

const NUMBERS = [
  { key: "maxRows", label: "Max rows in memory", min: 1000, max: 10_000_000, step: 1000,
    help: "A result stops loading at this many rows. Higher values use more memory." },
  { key: "batchSize", label: "Batch size", min: 50, max: 100_000, step: 50,
    help: "Rows fetched from the engine at a time." },
  { key: "timeoutSec", label: "Query timeout (seconds)", min: 0, max: 3600, step: 1,
    help: "Stop a query after this long. 0 means no limit." },
];

export function initDrawer() {
  const drawer = document.getElementById("drawer");

  const theme = segmented({
    label: "Theme",
    value: themeChoice(),
    options: [
      { value: "system", label: "System", icon: "monitor" },
      { value: "light", label: "Light", icon: "sun" },
      { value: "dark", label: "Dark", icon: "moon" },
    ],
    onChange: setTheme,
  });
  onThemeChange(() => theme.set(themeChoice()));

  const inputs = {};
  const fields = NUMBERS.map((f) => {
    const input = inputs[f.key] = h("input", {
      class: "input mono", type: "number", id: `set-${f.key}`, min: f.min, max: f.max, step: f.step,
      value: settings.get(f.key),
      onChange: () => {
        const n = Math.round(Number(input.value));
        const clamped = Number.isFinite(n) ? Math.min(Math.max(n, f.min), f.max) : settings.DEFAULTS[f.key];
        input.value = clamped;
        settings.set(f.key, clamped);
      },
    });
    return h("div", { class: "field" }, h("label", { for: input.id, text: f.label }), input, h("small", { text: f.help }));
  });

  drawer.append(
    h("div", { class: "drawer-head" }, h("h2", { text: "Settings" }), button({ icon: "x", title: "Close (Esc)", onClick: close })),
    h("div", { class: "drawer-body" },
      h("div", { class: "dsec", text: "Appearance" }),
      h("div", { class: "field" }, h("label", { text: "Theme" }), theme),
      h("div", { class: "dsec", text: "Engine" }),
      fields),
    h("div", { class: "drawer-foot" },
      button({ label: "Reset engine settings", icon: "undo", variant: "outline", onClick: () => {
        settings.resetEngine();
        for (const f of NUMBERS) inputs[f.key].value = settings.get(f.key);
        toast("Engine settings reset");
      } })),
  );

  let opener = null;
  function open() {
    opener = document.activeElement;
    drawer.inert = false;
    drawer.classList.add("on");
    drawer.querySelector(".drawer-head .btn").focus();
  }
  function close() {
    if (!drawer.classList.contains("on")) return false;
    drawer.classList.remove("on");
    drawer.inert = true;
    opener?.focus?.();
    return true;
  }

  actions.register("openSettings", () => (drawer.classList.contains("on") ? close() : open()));
  actions.register("closeSettings", close);

  // Clicking outside closes it.
  document.addEventListener("pointerdown", (e) => {
    if (drawer.classList.contains("on") && !drawer.contains(e.target) && !e.target.closest('[data-act="openSettings"]')) close();
  });
}
