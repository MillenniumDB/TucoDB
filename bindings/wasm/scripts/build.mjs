import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const wasmDir = path.resolve(__dirname, "..");
const repoRoot = path.resolve(wasmDir, "..", "..");

const args = process.argv.slice(2);
let release = false;
let runWasmOpt = true;
let runTsc = true;

for (const arg of args) {
  if (arg === "--release") {
    release = true;
  } else if (arg === "--no-opt") {
    runWasmOpt = false;
  } else if (arg === "--skip-tsc") {
    runTsc = false;
  } else {
    throw new Error(`Unknown option: ${arg}`);
  }
}

const profile = release ? "release" : "debug";
const cargoArgs = [
  "build",
  "-p",
  "tucodb_wasm",
  "--target",
  "wasm32-unknown-unknown",
];
if (release) {
  cargoArgs.push(
    "--release",
    "--config",
    "profile.release.opt-level=3", // speed over a smaller file: queries run 20-25% faster
    "--config",
    "profile.release.lto=true",
    "--config",
    "profile.release.codegen-units=1",
    "--config",
    'profile.release.panic="abort"',
    "--config",
    'profile.release.strip="debuginfo"',
  );
}

console.log(`Building tucodb_wasm (${profile}) for wasm32-unknown-unknown...`);
execFileSync("cargo", cargoArgs, { cwd: repoRoot, stdio: "inherit" });

const wasmArtifact = path.join(
  repoRoot,
  "target",
  "wasm32-unknown-unknown",
  profile,
  "tucodb_wasm.wasm",
);
const pkgDir = path.join(wasmDir, "pkg");
mkdirSync(pkgDir, { recursive: true });

console.log("Running wasm-bindgen (--target web)...");
const bindgenArgs = [
  "--target",
  "web",
  "--out-dir",
  pkgDir,
  "--out-name",
  "tucodb_wasm",
];
if (release) {
  bindgenArgs.push("--remove-name-section", "--remove-producers-section");
}
bindgenArgs.push(wasmArtifact);
execFileSync("wasm-bindgen", bindgenArgs, { cwd: repoRoot, stdio: "inherit" });

const generatedWasm = path.join(pkgDir, "tucodb_wasm_bg.wasm");
if (release && runWasmOpt) {
  const probe = spawnSync("wasm-opt", ["--version"], { stdio: "ignore" });
  if (probe.status === 0) {
    console.log("Optimizing WASM binary with wasm-opt -O3...");
    execFileSync(
      "wasm-opt",
      [
        "-O3",
        "--enable-bulk-memory",
        "--enable-multivalue",
        "--enable-mutable-globals",
        "--enable-nontrapping-float-to-int",
        "--enable-reference-types",
        "--enable-sign-ext",
        generatedWasm,
        "-o",
        generatedWasm,
      ],
      { cwd: wasmDir, stdio: "inherit" },
    );
  } else {
    console.log("wasm-opt not found on PATH; skipping binaryen optimization.");
  }
}

if (runTsc) {
  // Run TypeScript's JS entry point with this Node: on Windows, Node refuses to spawn the
  // `node_modules/.bin/tsc.cmd` shim without a shell (EINVAL).
  const localTsc = path.join(wasmDir, "node_modules", "typescript", "bin", "tsc");
  const [tscBin, tscPrefix] = existsSync(localTsc) ? [process.execPath, [localTsc]] : ["tsc", []];
  console.log("Compiling TypeScript SDK (js/ -> dist/)...");
  execFileSync(tscBin, [...tscPrefix, "-p", path.join(wasmDir, "tsconfig.json")], {
    cwd: wasmDir,
    stdio: "inherit",
  });
}

const rawBytes = statSync(generatedWasm).size;
const gzipBytes = gzipSync(readFileSync(generatedWasm), { level: 9 }).length;
const sizeKb = (rawBytes / 1024).toFixed(1);
const gzipKb = (gzipBytes / 1024).toFixed(1);
console.log(`Built @tucodb/wasm (${sizeKb} KB raw / ${gzipKb} KB gzip wasm) in ${wasmDir}`);
