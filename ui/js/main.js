// Entry point: builds the shell. Each part registers its actions in actions.js.

import * as actions from "./actions.js";
import { h, toast } from "./dom.js";
import { hydrateIcons, icon } from "./icons.js";
import { initDock } from "./shell/dock.js";
import { initDrawer } from "./shell/drawer.js";
import { initFrame } from "./shell/frame.js";
import { initKeys } from "./shell/keys.js";
import { initSidebar } from "./shell/sidebar.js";

hydrateIcons();
initFrame();
initSidebar();
initDrawer();
initDock();
initKeys();

// Database actions arrive with the engine in M2 and import in M5.
for (const name of ["newMemory", "openDb", "importQm"]) {
  actions.register(name, () => toast("Coming soon: the engine is wired up in the next milestone", "info"));
}

const isolated = globalThis.crossOriginIsolated === true;
document.getElementById("status").append(
  h("span", {}, h("span", { class: "dot idle" }), "No database"),
  h("span", { class: "grow" }),
  h("span", { title: isolated ? "Queries can be stopped mid-run" : "Serve with --isolated to stop queries mid-run" },
    icon("zap"), isolated ? "Cancel: instant" : "Cancel: between batches"),
);
