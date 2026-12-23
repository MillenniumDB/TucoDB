import { build } from "esbuild";
import { copyFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.dirname(fileURLToPath(import.meta.url));
const dist = path.join(root, "dist");
const serverAssets = path.resolve(root, "..", "server", "assets", "ui");
mkdirSync(dist, { recursive: true });
mkdirSync(serverAssets, { recursive: true });

// Bundle the SPA together with the @tucodb/client source into a single self-contained ESM file.
await build({
  entryPoints: [path.join(root, "src", "main.ts")],
  bundle: true,
  outfile: path.join(dist, "app.js"),
  format: "esm",
  target: "es2022",
  minify: true,
  sourcemap: false,
  logLevel: "info",
});

for (const file of ["index.html", "style.css"]) {
  copyFileSync(path.join(root, file), path.join(dist, file));
}
for (const file of ["index.html", "style.css", "app.js"]) {
  copyFileSync(path.join(dist, file), path.join(serverAssets, file));
}
console.log("UI assets written to", dist, "and", serverAssets);
