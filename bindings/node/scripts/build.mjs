import { execFileSync } from "node:child_process";
import { copyFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const nodeDir = path.resolve(__dirname, "..");
const repoRoot = path.resolve(nodeDir, "..", "..");
const release = process.argv.includes("--release");
const profile = release ? "release" : "debug";

const cargoArgs = [
  "build",
  "-p",
  "hupaludb_node",
  "--target-dir",
  path.join("target", "node-build"),
];
if (release) {
  cargoArgs.push("--release");
}

execFileSync("cargo", cargoArgs, { cwd: repoRoot, stdio: "inherit" });

const libName =
  process.platform === "win32"
    ? "hupaludb_node.dll"
    : process.platform === "darwin"
      ? "libhupaludb_node.dylib"
      : "libhupaludb_node.so";

const builtPath = path.join(repoRoot, "target", "node-build", profile, libName);
const outPath = path.join(nodeDir, "hupaludb.node");
copyFileSync(builtPath, outPath);
console.log(`Built native addon: ${outPath}`);
