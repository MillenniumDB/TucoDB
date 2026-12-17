import { build } from "esbuild";
import { copyFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.dirname(fileURLToPath(import.meta.url));
const dist = path.join(root, "dist");
mkdirSync(dist, { recursive: true });

// Bundle the SPA together with the @hupaludb/client source into a single self-contained ESM file.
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

copyFileSync(path.join(root, "index.html"), path.join(dist, "index.html"));
copyFileSync(path.join(root, "style.css"), path.join(dist, "style.css"));
console.log("UI assets written to", dist);