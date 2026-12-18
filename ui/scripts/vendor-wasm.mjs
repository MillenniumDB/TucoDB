// Copies the @tucodb/wasm build into ui/vendor/tucodb, keeping its dist/ and pkg/ folders
// side by side: the client loads worker.js next to itself, and the engine through ../pkg/.
//
//   node ui/scripts/vendor-wasm.mjs            copy the existing build
//   node ui/scripts/vendor-wasm.mjs --build    run `npm run build:release` in bindings/wasm first

import { execSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readdirSync, rmSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ui = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const wasm = path.resolve(ui, "..", "bindings", "wasm");
const out = path.join(ui, "vendor", "tucodb");

// Only what the browser loads: no type declarations, no TypeScript sources.
const wanted = {
  dist: (f) => f.endsWith(".js") || f.endsWith(".js.map"),
  pkg: (f) => f === "tucodb_wasm.js" || f === "tucodb_wasm_bg.wasm",
};

if (process.argv.includes("--build")) {
  try {
    execSync("npm run build:release", { cwd: wasm, stdio: "inherit", shell: true });
  } catch {
    console.error("\nThe WASM build failed (see above). Its prerequisites are listed in bindings/wasm/README.md.");
    process.exit(1);
  }
}

for (const dir of Object.keys(wanted)) {
  const from = path.join(wasm, dir);
  if (!existsSync(from) || !readdirSync(from).some(wanted[dir])) {
    console.error(`bindings/wasm/${dir}/ is missing or out of date. Build the WASM package first:`);
    console.error("  node ui/scripts/vendor-wasm.mjs --build");
    process.exit(1);
  }
}

rmSync(out, { recursive: true, force: true });
let bytes = 0;
for (const [dir, keep] of Object.entries(wanted)) {
  mkdirSync(path.join(out, dir), { recursive: true });
  for (const file of readdirSync(path.join(wasm, dir)).filter(keep)) {
    const from = path.join(wasm, dir, file);
    cpSync(from, path.join(out, dir, file));
    bytes += statSync(from).size;
  }
}
console.log(`Copied the WASM build to ${path.relative(process.cwd(), out) || out} (${(bytes / 1048576).toFixed(1)} MB)`);
