// Entry point: builds the shell. Each part registers its actions in actions.js.

import * as actions from "./actions.js";
import * as dbs from "./dbs.js";
import { toast } from "./dom.js";
import { hydrateIcons } from "./icons.js";
import { initDock } from "./shell/dock.js";
import { initDrawer } from "./shell/drawer.js";
import { initFrame } from "./shell/frame.js";
import { initKeys } from "./shell/keys.js";
import { initSidebar } from "./shell/sidebar.js";
import { initStatus } from "./shell/status.js";

hydrateIcons();
initFrame();
initSidebar();
initDrawer();
initDock();
initKeys();
initStatus();

actions.register("newMemory", async () => {
  try {
    const db = await dbs.newMemory();
    toast(`Created ${db.name}, an empty in-memory database`);
  } catch (err) {
    toast(err.message, "alert");
  }
});

// Opening and importing files arrive in M6.
for (const name of ["openDb", "importQm"]) {
  actions.register(name, () => toast("Coming soon: opening and importing files arrive in M6", "info"));
}
