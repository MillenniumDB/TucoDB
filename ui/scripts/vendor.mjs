// Regenerates the third-party files in ui/vendor from pinned npm versions.
// The output is committed, so nobody needs npm to work on the UI; only to upgrade a dependency.
//
//   node ui/scripts/vendor.mjs [folder...]    all of them, or only these folders of ui/vendor
//
// To upgrade, change a version below, run the script and commit the result.

import { execSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const vendor = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "vendor");

const only = process.argv.slice(2);
const wanted = (dir) => !only.length || only.includes(dir);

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

const ESBUILD = "0.28.2";

// Libraries made of many packages that import each other are bundled into one ESM file each.
// entry lists everything the UI imports from one; add an export there before using it.
const BUNDLES = [
  {
    name: "codemirror",
    title: "CodeMirror 6",
    license: "@codemirror/view/LICENSE",
    versions: {
      "@codemirror/state": "6.7.6",
      "@codemirror/view": "6.44.3",
      "@codemirror/commands": "6.11.2",
      "@codemirror/language": "6.13.1",
      "@codemirror/autocomplete": "6.20.4",
      "@codemirror/search": "6.7.3",
      "@lezer/highlight": "1.2.5",
    },
    entry: `
export { EditorState, EditorSelection, Compartment, Prec } from "@codemirror/state";
export { EditorView, keymap, lineNumbers, highlightActiveLine, highlightActiveLineGutter, drawSelection,
  dropCursor, placeholder, highlightSpecialChars, rectangularSelection, crosshairCursor } from "@codemirror/view";
export { defaultKeymap, history, historyKeymap, indentWithTab, toggleComment } from "@codemirror/commands";
export { StreamLanguage, HighlightStyle, syntaxHighlighting, bracketMatching, indentOnInput } from "@codemirror/language";
export { autocompletion, completionKeymap, closeBrackets, closeBracketsKeymap, startCompletion } from "@codemirror/autocomplete";
export { search, searchKeymap, highlightSelectionMatches, SearchQuery, setSearchQuery, getSearchQuery,
  findNext, findPrevious, selectMatches, replaceNext, replaceAll, closeSearchPanel } from "@codemirror/search";
export { tags } from "@lezer/highlight";
`,
  },
  {
    name: "sigma",
    title: "sigma.js 4 and graphology",
    license: "sigma/LICENSE.txt",
    versions: {
      sigma: "4.1.4",
      "@sigma/node-piechart": "4.0.1",
      "@sigma/node-border": "4.0.1",
      graphology: "0.26.0",
    },
    entry: `
export { default as Sigma } from "sigma";
export { extremityArrow, layerPlain, pathCurved, pathLine, pathLoop, sdfCircle } from "sigma/rendering";
export { layerPiechart } from "@sigma/node-piechart";
export { layerBorder } from "@sigma/node-border";
export { MultiDirectedGraph } from "graphology";
`,
  },
];

function bundle(tmp, { name, title, license, versions, entry }) {
  const dir = path.join(tmp, name);
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, "package.json"), JSON.stringify({ private: true, dependencies: { ...versions, esbuild: ESBUILD } }));
  writeFileSync(path.join(dir, "entry.js"), entry);
  execSync("npm install --silent --no-audit --no-fund", { cwd: dir, stdio: "inherit", shell: true });

  const out = path.join(vendor, name);
  mkdirSync(out, { recursive: true });
  const file = path.join(out, `${name}.js`);
  execSync(`npx esbuild entry.js --bundle --format=esm --minify --legal-comments=none --outfile="${file}"`,
    { cwd: dir, stdio: "inherit", shell: true });
  const banner = `// ${title}, bundled by ui/scripts/vendor.mjs. MIT license: see LICENSE next to this file.\n// ${
    Object.entries(versions).map(([n, v]) => `${n}@${v}`).join(" ")}\n`;
  writeFileSync(file, banner + readFileSync(file, "utf8"));
  copyFileSync(path.join(dir, "node_modules", license), path.join(out, "LICENSE"));
  console.log(`${name} -> ui/vendor/${name}`);
}

const tmp = mkdtempSync(path.join(tmpdir(), "tucodb-vendor-"));
try {
  for (const one of BUNDLES) if (wanted(one.name)) bundle(tmp, one);
  for (const pkg of PACKAGES) {
    if (!wanted(pkg.dir)) continue;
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
