import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const nodeDir = path.resolve(__dirname, "..");

// Prebuilt addons are published as scoped packages (@tucodb/node-<triple>) so the `tucodb` npm
// org owns their names. index.cjs loads the one matching the current platform.
const PLATFORM_SCOPE = "@tucodb";

const PLATFORMS = [
  { triple: "linux-x64-gnu", os: ["linux"], cpu: ["x64"], libc: ["glibc"] },
  { triple: "linux-arm64-gnu", os: ["linux"], cpu: ["arm64"], libc: ["glibc"] },
  { triple: "darwin-arm64", os: ["darwin"], cpu: ["arm64"] },
  { triple: "darwin-x64", os: ["darwin"], cpu: ["x64"] },
  { triple: "win32-x64-msvc", os: ["win32"], cpu: ["x64"] },
];

const args = process.argv.slice(2);
let artifactsDir = null;
let outDir = null;

for (let i = 0; i < args.length; i += 1) {
  if (args[i] === "--artifacts") {
    artifactsDir = path.resolve(process.cwd(), args[++i]);
  } else if (args[i] === "--out") {
    outDir = path.resolve(process.cwd(), args[++i]);
  } else {
    throw new Error(`Unknown option: ${args[i]}`);
  }
}

if (!artifactsDir || !outDir) {
  throw new Error(
    "Usage: node scripts/stage-npm-release.mjs --artifacts <dir> --out <dir>"
  );
}

const basePkg = JSON.parse(readFileSync(path.join(nodeDir, "package.json"), "utf8"));
const optionalDependencies = {};

for (const plat of PLATFORMS) {
  const binaryName = `tucodb.${plat.triple}.node`;
  const srcBinary = path.join(artifactsDir, binaryName);
  if (!existsSync(srcBinary)) {
    throw new Error(`Missing built native addon: ${srcBinary}`);
  }

  const pkgName = `${PLATFORM_SCOPE}/node-${plat.triple}`;
  // One folder per platform (not per package name, which contains a "/").
  const pkgDir = path.join(outDir, "platforms", plat.triple);
  mkdirSync(pkgDir, { recursive: true });

  copyFileSync(srcBinary, path.join(pkgDir, binaryName));
  copyFileSync(path.join(nodeDir, "LICENSE"), path.join(pkgDir, "LICENSE"));

  const platPkg = {
    name: pkgName,
    version: basePkg.version,
    description: `Prebuilt ${plat.triple} native addon for TucoDB`,
    license: basePkg.license,
    homepage: basePkg.homepage,
    bugs: basePkg.bugs,
    repository: basePkg.repository,
    os: plat.os,
    cpu: plat.cpu,
    ...(plat.libc ? { libc: plat.libc } : {}),
    main: `./${binaryName}`,
    files: [binaryName, "LICENSE"],
    engines: basePkg.engines,
    publishConfig: { access: "public" },
  };

  writeFileSync(
    path.join(pkgDir, "package.json"),
    `${JSON.stringify(platPkg, null, 2)}\n`,
    "utf8"
  );
  optionalDependencies[pkgName] = basePkg.version;
}

const mainDir = path.join(outDir, "main");
mkdirSync(mainDir, { recursive: true });

for (const file of ["index.cjs", "index.mjs", "index.d.ts", "LICENSE", "README.md"]) {
  copyFileSync(path.join(nodeDir, file), path.join(mainDir, file));
}

const mainPkg = {
  name: basePkg.name,
  version: basePkg.version,
  description: basePkg.description,
  license: basePkg.license,
  homepage: basePkg.homepage,
  bugs: basePkg.bugs,
  keywords: basePkg.keywords,
  repository: basePkg.repository,
  main: basePkg.main,
  module: basePkg.module,
  types: basePkg.types,
  exports: basePkg.exports,
  files: ["index.cjs", "index.mjs", "index.d.ts", "LICENSE", "README.md"],
  engines: basePkg.engines,
  optionalDependencies,
};

writeFileSync(
  path.join(mainDir, "package.json"),
  `${JSON.stringify(mainPkg, null, 2)}\n`,
  "utf8"
);

console.log(
  `Staged ${PLATFORMS.length} platform packages + main ${basePkg.name}@${basePkg.version} in ${outDir}`
);
