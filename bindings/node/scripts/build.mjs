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
let glibc = null;
let outPath = path.join(nodeDir, "tucodb.node");

for (let i = 0; i < args.length; i += 1) {
  const arg = args[i];
  if (arg === "--release") {
    release = true;
  } else if (arg === "--target") {
    target = args[++i];
    if (!target) throw new Error("--target requires a Rust target triple");
  } else if (arg === "--glibc") {
    // Link against an older glibc (e.g. "2.17") with cargo-zigbuild, so the addon loads on older
    // Linux distributions. Requires `cargo-zigbuild` and Zig on PATH, and a Linux gnu --target.
    glibc = args[++i];
    if (!glibc) throw new Error("--glibc requires a version, such as 2.17");
  } else if (arg === "--out") {
    const raw = args[++i];
    if (!raw) throw new Error("--out requires a file path");
    outPath = path.resolve(process.cwd(), raw);
  } else {
    throw new Error(`Unknown option: ${arg}`);
  }
}

if (glibc && !(target && target.endsWith("-linux-gnu"))) {
  throw new Error("--glibc requires a Linux gnu --target, such as x86_64-unknown-linux-gnu");
}

const profile = release ? "release" : "debug";
const cargoArgs = [
  glibc ? "zigbuild" : "build",
  "-p",
  "tucodb_node",
  "--target-dir",
  path.join("target", "node-build"),
];
if (release) {
  cargoArgs.push("--release");
}
if (target) {
  // cargo-zigbuild reads the glibc version from a suffix on the triple; it still writes the output
  // under target/<triple>/ without the suffix.
  cargoArgs.push("--target", glibc ? `${target}.${glibc}` : target);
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
    ? "tucodb_node.dll"
    : targetPlatform === "darwin"
      ? "libtucodb_node.dylib"
      : "libtucodb_node.so";

const builtPath = target
  ? path.join(repoRoot, "target", "node-build", target, profile, libName)
  : path.join(repoRoot, "target", "node-build", profile, libName);

mkdirSync(path.dirname(outPath), { recursive: true });
copyFileSync(builtPath, outPath);
console.log(`Built native addon: ${outPath}`);
