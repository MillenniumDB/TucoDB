// Entry point: builds the shell. Each part registers its actions in actions.js.

import * as actions from "./actions.js";
import * as dbs from "./dbs.js";
import { toast } from "./dom.js";
import { hydrateIcons } from "./icons.js";
import { initDock } from "./shell/dock.js";
import { initDrawer } from "./shell/drawer.js";
import { initFrame } from "./shell/frame.js";
import { initImport } from "./shell/import.js";
import { initKeys } from "./shell/keys.js";
import { initSidebar } from "./shell/sidebar.js";
import { initStatus } from "./shell/status.js";

hydrateIcons();
initFrame();
initSidebar();
initDrawer();
initImport();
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
