// Entry point. M0: apply the theme and check that the vendored engine loads.
// M1 replaces the placeholder with the app shell.

import { initTheme, toggleTheme } from "./theme.js";

initTheme();

document.getElementById("toggle-theme").addEventListener("click", () => {
  document.getElementById("theme-name").textContent = toggleTheme();
});

const status = document.getElementById("engine");
try {
  const { createClient } = await import("../vendor/hupaludb/dist/index.js");
  const client = await createClient();
  await client.close();
  status.textContent = "Engine loaded from vendor/hupaludb.";
} catch (err) {
  status.textContent = "Engine not found. Run: node ui/scripts/vendor-wasm.mjs";
  console.error(err);
}
