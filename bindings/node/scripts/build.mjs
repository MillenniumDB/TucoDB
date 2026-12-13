import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const nodeDir = path.resolve(__dirname, "..");
const repoRoot = path.resolve(nodeDir, "..", "..");

const args = process.argv.slice(2);
let release = false;
let target = null;
let outPath = path.join(nodeDir, "hupaludb.node");

for (let i = 0; i < args.length; i += 1) {
  const arg = args[i];
  if (arg === "--release") {
    release = true;
  } else if (arg === "--target") {
    target = args[++i];
    if (!target) throw new Error("--target requires a Rust target triple");
  } else if (arg === "--out") {
    const raw = args[++i];
    if (!raw) throw new Error("--out requires a file path");
    outPath = path.resolve(process.cwd(), raw);
  } else {
    throw new Error(`Unknown option: ${arg}`);
  }
}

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
if (target) {
  cargoArgs.push("--target", target);
}

execFileSync("cargo", cargoArgs, { cwd: repoRoot, stdio: "inherit" });

const targetPlatform = target
  ? target.includes("windows")
    ? "win32"
    : target.includes("apple-darwin")
      ? "darwin"
      : "linux"
  : process.platform;

const libName =
  targetPlatform === "win32"
    ? "hupaludb_node.dll"
    : targetPlatform === "darwin"
      ? "libhupaludb_node.dylib"
      : "libhupaludb_node.so";

const builtPath = target
  ? path.join(repoRoot, "target", "node-build", target, profile, libName)
  : path.join(repoRoot, "target", "node-build", profile, libName);

mkdirSync(path.dirname(outPath), { recursive: true });
copyFileSync(builtPath, outPath);
console.log(`Built native addon: ${outPath}`);
