// Entry point: builds the shell. Each part registers its actions in actions.js.

import { hydrateIcons } from "./icons.js";
import { initDock } from "./shell/dock.js";
import { initDrawer } from "./shell/drawer.js";
import { initFrame } from "./shell/frame.js";
import { initImport } from "./shell/import.js";
import { initKeys } from "./shell/keys.js";
import { initShortcuts } from "./shell/shortcuts.js";
import { initSidebar } from "./shell/sidebar.js";
import { initStatus } from "./shell/status.js";
import * as dbs from "./dbs.js";
import * as servers from "./servers.js";

hydrateIcons();
initFrame();
initSidebar();
initDrawer();
initImport();
initDock();
initKeys();
initShortcuts();
initStatus();
dbs.init(); // last: these find databases, which every part above shows
servers.init();
