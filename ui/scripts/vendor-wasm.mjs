// Copies the @tucodb/wasm build into the UI:
//
// - ui/vendor/tucodb (not in git): the engine and its client, with the dist/ and pkg/ folders side by
//   side: the client loads worker.js next to itself, and the engine through ../pkg/. The .wasm.gz is
//   what the tucodb binary embeds (build.rs).
// - ui/vendor/tipc (in git): only the decoder of TIPC results, which a UI without the engine needs
//   too. Commit it when it changes.
//
//   node ui/scripts/vendor-wasm.mjs            copy the existing build
//   node ui/scripts/vendor-wasm.mjs --build    run `npm run build:release` in bindings/wasm first

import { execSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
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
const engine = path.join(out, "pkg", "tucodb_wasm_bg.wasm");
writeFileSync(`${engine}.gz`, gzipSync(readFileSync(engine), { level: 9 }));

const tipc = path.join(ui, "vendor", "tipc");
mkdirSync(tipc, { recursive: true });
for (const file of ["ipc.js", "types.js"]) {
  const text = readFileSync(path.join(wasm, "dist", file), "utf8").replaceAll("\r\n", "\n").replace(/\n\/\/# sourceMappingURL=.*\s*$/, "\n");
  writeFileSync(path.join(tipc, file), `// Generated from bindings/wasm/js by ui/scripts/vendor-wasm.mjs. Do not edit.\n${text}`);
}
console.log(`Copied the WASM build to ${path.relative(process.cwd(), out) || out} (${(bytes / 1048576).toFixed(1)} MB)`);
