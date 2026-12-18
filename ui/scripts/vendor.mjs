// Regenerates the third-party files in ui/vendor from pinned npm versions.
// The output is committed, so nobody needs npm to work on the UI; only to upgrade a dependency.
//
//   node ui/scripts/vendor.mjs
//
// To upgrade, change a version below, run the script and commit the result.

import { execSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const vendor = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "vendor");

const PACKAGES = [
  {
    name: "dockview-core",
    version: "8.11.1",
    dir: "dockview",
    files: {
      "dist/package/main.esm.min.mjs": "dockview-core.js",
      "LICENCE.md": "LICENSE.md",
    },
    // The ESM build ships without styles; the UMD build injects them from a string literal.
    extra: (pkg, out) => {
      const umd = readFileSync(path.join(pkg, "dist/dockview-core.js"), "utf8");
      const literal = umd.match(/s\.textContent = ("(?:[^"\\]|\\.)*");/);
      if (!literal) throw new Error("dockview-core: could not find the CSS in the UMD build");
      writeFileSync(path.join(out, "dockview.css"), JSON.parse(literal[1]));
    },
  },
  {
    name: "@fontsource-variable/manrope",
    version: "5.3.2",
    dir: "fonts",
    files: {
      "files/manrope-latin-wght-normal.woff2": "manrope.woff2",
      LICENSE: "LICENSE-manrope.txt",
    },
  },
  {
    name: "@fontsource-variable/jetbrains-mono",
    version: "5.3.1",
    dir: "fonts",
    files: {
      "files/jetbrains-mono-latin-wght-normal.woff2": "jetbrains-mono.woff2",
      "files/jetbrains-mono-latin-wght-italic.woff2": "jetbrains-mono-italic.woff2",
      LICENSE: "LICENSE-jetbrains-mono.txt",
    },
  },
];

const tmp = mkdtempSync(path.join(tmpdir(), "tucodb-vendor-"));
try {
  for (const pkg of PACKAGES) {
    const spec = `${pkg.name}@${pkg.version}`;
    const tgz = execSync(`npm pack ${spec} --silent`, { cwd: tmp, shell: true }).toString().trim().split("\n").pop();
    const unpacked = path.join(tmp, pkg.dir + "-" + pkg.version);
    mkdirSync(unpacked, { recursive: true });
    execSync(`tar -xzf ../${tgz}`, { cwd: unpacked, shell: true });
    const root = path.join(unpacked, "package");

    const out = path.join(vendor, pkg.dir);
    mkdirSync(out, { recursive: true });
    for (const [from, to] of Object.entries(pkg.files)) copyFileSync(path.join(root, from), path.join(out, to));
    pkg.extra?.(root, out);
    console.log(`${spec} -> ui/vendor/${pkg.dir}`);
  }
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
