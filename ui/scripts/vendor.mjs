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

// CodeMirror is many small packages that import each other, so it is bundled into one ESM file.
// ENTRY lists everything the UI imports from it; add an export here before using it.
const CODEMIRROR = {
  versions: {
    "@codemirror/state": "6.7.6",
    "@codemirror/view": "6.44.3",
    "@codemirror/commands": "6.11.2",
    "@codemirror/language": "6.13.1",
    "@codemirror/autocomplete": "6.20.4",
    "@codemirror/search": "6.7.3",
    "@lezer/highlight": "1.2.5",
  },
  esbuild: "0.28.2",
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
};

function bundleCodemirror(tmp) {
  const dir = path.join(tmp, "codemirror");
  mkdirSync(dir, { recursive: true });
  writeFileSync(path.join(dir, "package.json"), JSON.stringify({
    private: true,
    dependencies: { ...CODEMIRROR.versions, esbuild: CODEMIRROR.esbuild },
  }));
  writeFileSync(path.join(dir, "entry.js"), CODEMIRROR.entry);
  execSync("npm install --silent --no-audit --no-fund", { cwd: dir, stdio: "inherit", shell: true });

  const out = path.join(vendor, "codemirror");
  mkdirSync(out, { recursive: true });
  execSync(`npx esbuild entry.js --bundle --format=esm --minify --legal-comments=none --outfile="${path.join(out, "codemirror.js")}"`,
    { cwd: dir, stdio: "inherit", shell: true });
  const banner = `// CodeMirror 6, bundled by ui/scripts/vendor.mjs. MIT license: see LICENSE next to this file.\n// ${
    Object.entries(CODEMIRROR.versions).map(([n, v]) => `${n}@${v}`).join(" ")}\n`;
  const file = path.join(out, "codemirror.js");
  writeFileSync(file, banner + readFileSync(file, "utf8"));
  copyFileSync(path.join(dir, "node_modules/@codemirror/view/LICENSE"), path.join(out, "LICENSE"));
  console.log("codemirror -> ui/vendor/codemirror");
}

const tmp = mkdtempSync(path.join(tmpdir(), "tucodb-vendor-"));
try {
  bundleCodemirror(tmp);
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
