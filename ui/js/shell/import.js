// Import data drawer. Opened by the upload button in the Explorer, the Home card, the "Import data…"
// item of each tab's database chip, the + of the browser's groups and the right-click menu of a server in the
// Explorer, or by dropping files anywhere on the page.
//
// Two screens: where it goes and what it is (this file; "what" shows once "where" is chosen), then the
// name of each database, where they load too (import-names.js). What it is, is one of
// four: .qm files, .db files, samples (each at most once) or one empty database. Switching keeps what was
// chosen in the others, but only the one shown is imported. Under them, a line says what will happen,
// since that depends on the place: this browser, where it is saved or temporary, or a server.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, drawer, dropZone, h, toast } from "../dom.js";
import { ACCEPT, browserLimit, check, limitOf, size } from "../files.js";
import { icon } from "../icons.js";
import { SAMPLES } from "../samples.js";
import * as servers from "../servers.js";
import { createImportNames } from "./import-names.js";
import { initPageDrop } from "./page-drop.js";
import { isServer, placeMark, placeText, placeTitle } from "./place.js";

const KINDS = [
  { id: "qm", icon: "upload", title: "Bulk import", text: ".qm or compressed" },
  { id: "db", icon: "file", title: "Load a .db", text: "A TucoDB database" },
  { id: "samples", icon: "graph", title: "Samples", text: `${SAMPLES.length} ready to use` },
  { id: "empty", icon: "db", title: "Empty", text: "One, from zero" },
];

/** What happens to each kind of data in each place. */
const EFFECTS = {
  saved: {
    qm: "Builds a new database from the text of each file, and saves it in this browser.",
    db: "Copies your file into this browser and saves it there. Changes here don't reach your original.",
    samples: "Builds each sample and saves it in this browser, with its example queries as snippets.",
    empty: "Creates a database with nothing in it, saved in this browser.",
  },
  temp: {
    qm: "Builds a new database in memory from the text of each file. It is gone when you close this page.",
    db: "Opens your file where it is, without copying it. It is never changed: your edits are lost when you close this page.",
    samples: "Builds each sample in memory, and saves its example queries as snippets. The data is gone when you close this page; the snippets stay.",
    empty: "Creates a database with nothing in it, in memory. It is gone when you close this page.",
  },
  server: {
    qm: "Builds a new database on the server from the text of each file.",
    db: "Copies your file to the server, with its indexes and tensors. Changes there don't reach your original.",
    samples: "Builds each sample on the server, and saves its example queries as snippets in this browser.",
    empty: "Creates a database with nothing in it on the server.",
  },
};

export function initImport() {
  // to: undefined until chosen, or a place (place.js). asked: the user chose it.
  let to, asked, kind, files, rejected;
  const picked = new Set(); // sample ids
  function clear() {
    to = undefined;
    asked = false;
    kind = null;
    files = []; // { file, kind }
    rejected = [];
    picked.clear();
  }
  clear();

  // ---------- Where ----------

  // The browser as two tiles, the servers as a list: they look as different as they are.
  const whereTiles = h("div", { class: "tiles places" });
  const whereServers = h("div", { class: "place-list", role: "group", "aria-label": "Servers" });
  const whereNum = h("span", { class: "step-num" });
  function drawWhere() {
    const all = servers.all();
    const home = dbs.cantSave() ? "temp" : "saved";
    if ((isServer(to) && !all.includes(to)) || (to === "saved" && home !== to)) { to = undefined; asked = false; }
    // With no server, saving it here is the obvious choice; with one, the user says where.
    if (!asked) to = all.some(servers.canCreate) ? undefined : home;
    whereTiles.replaceChildren(...["saved", "temp"].map((p) =>
      tile(placeMark(p), placeTitle(p), placeText(p), to === p, () => choose(p), { disabled: p === "saved" && !!dbs.cantSave() })));
    whereServers.replaceChildren(
      h("div", { class: "place-list-head", text: "Or on a server" }),
      ...all.map((s) => h("button", { type: "button", "aria-pressed": String(to === s), title: s.label, disabled: !!servers.noCreate(s), onClick: () => choose(s) },
        placeMark(s), h("b", { text: s.label }), h("small", { text: servers.noCreate(s) ?? "" }))),
      h("button", { type: "button", data: { act: "connectServer" } }, icon("plus"), h("span", { text: "Connect to a server…" })));
    done(whereNum, 1, to !== undefined);
  }
  function choose(place) {
    to = place;
    asked = true;
    draw();
  }

  // ---------- What ----------

  const whatTiles = h("div", { class: "tiles kinds", role: "group", "aria-label": "What to import" });
  const whatNum = h("span", { class: "step-num" });
  const dropTitle = h("span");
  const limits = h("span");
  const drop = dropZone({
    title: dropTitle, label: "Drop files or click to choose", onFiles: addFiles, lines: [limits],
  });
  const effect = h("p", { class: "imp-effect" });
  const isFiles = () => kind === "qm" || kind === "db";
  const chosen = () => files.filter((f) => f.kind === kind); // of the kind shown
  const fileRows = h("div", { class: "file-rows" });
  const rejectedBox = h("div", { class: "imp-rejected", hidden: true });
  const filesPanel = h("div", { class: "files-panel" }, drop, fileRows, rejectedBox);
  const samplesPanel = h("div", { class: "sample-list", role: "group", "aria-label": "Samples" });

  /** Why a file can't go to the chosen place, or null. */
  const fileProblem = (f) => (isServer(to) || to === undefined ? null : browserLimit(f.file));

  function drawWhat() {
    what.hidden = to === undefined && !files.length;
    whatTiles.replaceChildren(...KINDS.map((k) => tile(icon(k.icon), k.title, k.text, kind === k.id, () => { kind = k.id; draw(); })));
    done(whatNum, 2, !!items().length);
    effect.hidden = !kind || to === undefined;
    if (!effect.hidden) effect.textContent = EFFECTS[isServer(to) ? "server" : to][kind];
    filesPanel.hidden = !isFiles();
    samplesPanel.hidden = kind !== "samples";

    if (isFiles()) {
      drop.querySelector("input").accept = ACCEPT[kind];
      dropTitle.textContent = chosen().length ? "Add more files" : `Drop .${kind} files or click to choose`;
      limits.textContent = !isServer(to) ? `Up to ${limitOf(kind)}${kind === "qm" ? ", not compressed" : ""}` : kind === "qm" ? ".qm, .qm.gz, .qm.bz2, .qm.zst or .qm.xz" : "";
    }
    fileRows.replaceChildren(...chosen().map((f) => {
      const problem = fileProblem(f);
      return h("div", { class: problem ? "bad" : null }, icon("file"), h("span", {}, f.file.name, problem && h("small", { text: problem })),
        h("small", { text: size(f.file.size) }),
        button({ icon: "x", size: "sm", title: "Remove", onClick: () => { files = files.filter((x) => x !== f); draw(); } }));
    }));
    // One kind at a time: say where the files of the other kind are.
    const others = files.filter((f) => f.kind !== kind);
    rejectedBox.hidden = !rejected.length && !others.length;
    rejectedBox.replaceChildren(icon("ban"), h("div", {}, h("b", { text: "Not in this import" }),
      rejected.map(({ file, reason }) => h("span", { text: `${file.name} ${reason}` })),
      others.map((f) => h("span", { text: `${f.file.name}: import it on its own, under ${KINDS.find((k) => k.id === f.kind).title}` }))));

    samplesPanel.replaceChildren(...SAMPLES.map((s) => {
      const on = picked.has(s.id);
      return h("button", {
        type: "button", class: `sample-row${on ? " on" : ""}`, role: "checkbox", "aria-checked": String(on), title: s.text, data: { id: s.id },
        onClick: () => { if (!picked.delete(s.id)) picked.add(s.id); draw(); },
      }, h("span", { class: "sample-icon" }, icon(s.icon)), h("span", { class: "sample-title" }, h("b", { text: s.title }), h("small", { text: s.size })),
      h("span", { class: "check-box" }, on && icon("check")));
    }));
  }

  function addFiles(list) {
    const { accepted, rejected: bad } = check(list);
    const same = (a, b) => a.name === b.name && a.size === b.size && a.lastModified === b.lastModified;
    for (const f of accepted) if (!files.some((x) => same(x.file, f.file))) files.push(f);
    rejected = bad;
    if (accepted.length && !accepted.some((f) => f.kind === kind)) kind = accepted[0].kind;
    else if (!isFiles()) kind = "qm"; // to show why they were not added
    draw();
  }

  /** What to import, for the names screen: { key, kind, base, icon, from, detail, file?, sample? }. */
  function items() {
    if (isFiles()) return chosen().map(({ file, kind }) => ({ key: file, kind, file, base: dbs.baseName(file), icon: "file", from: file.name, detail: size(file.size) }));
    if (kind === "samples") return SAMPLES.filter((s) => picked.has(s.id)).map((s) => ({ key: s.id, kind: "qm", sample: s, base: s.id, icon: s.icon, from: s.title, detail: "Sample" }));
    return kind === "empty" ? [{ key: "empty", kind: "empty", base: "untitled", icon: "db", from: "Empty database", detail: "" }] : [];
  }

  // ---------- The screens ----------

  const heading = (num, text) => h("div", { class: "step-head" }, num, text);
  const what = h("div", { class: "step what" }, heading(whatNum, "What do you want to import?"), whatTiles, effect, filesPanel, samplesPanel);
  const pickScreen = h("div", { class: "imp-pick" }, h("div", { class: "step" }, heading(whereNum, "Where should it go?"), whereTiles, whereServers), what);
  const why = h("span", { class: "imp-why" });
  const next = button({ label: "Next", variant: "primary", onClick: () => names.start(to, items()) });
  const pickFoot = h("div", { class: "imp-foot" }, why, next);

  const names = createImportNames({
    onChange: draw,
    isOpen: () => panel.el.classList.contains("on"),
    onClose: () => panel.close(),
    onAgain: () => { names.reset(); clear(); draw(); },
  });

  const sub = h("small");
  const panel = drawer({ title: "Import data", toggles: '[data-act="toggleImport"]', body: [pickScreen, names.el], foot: [pickFoot, names.foot] });
  const title = panel.el.querySelector("h2");
  title.after(sub);

  /** What is missing to go on, or null. */
  function missing() {
    if (to === undefined) return "Choose a place";
    if (isServer(to) && !servers.canCreate(to)) return `${to.label}: ${servers.noCreate(to)}`;
    if (!kind) return "Choose one of the four";
    if (!items().length) return isFiles() ? "Add a file" : "Tick a sample";
    return isFiles() && chosen().some(fileProblem) ? "Some files can't go there" : null;
  }

  function draw() {
    const picking = names.phase === "off";
    title.textContent = names.phase === "finished" ? "Import finished" : "Import data";
    sub.textContent = picking ? "1 of 2" : names.phase === "review" ? "Names · 2 of 2" : "";
    pickScreen.hidden = pickFoot.hidden = !picking;
    names.el.hidden = names.foot.hidden = picking;
    if (!picking) return;
    keepFocus(pickScreen, () => { drawWhere(); drawWhat(); });
    const m = missing();
    why.textContent = m ?? "";
    next.disabled = !!m;
  }
  draw();
  dbs.onChange(() => { if (names.phase === "off") draw(); else names.placesChanged(); }); // servers too

  // ---------- Opening ----------

  /** place: where to import to, already chosen. */
  function open(place) {
    if (names.phase === "finished") { names.reset(); clear(); }
    if (place && names.phase === "running") toast("Wait for the current import to finish", "alert");
    else if (place) { names.reset(); choose(place); }
    draw();
    panel.open();
  }
  actions.register("openImport", open);
  actions.register("toggleImport", () => (panel.el.classList.contains("on") ? panel.close() : open()));

  function takeFiles(list, place) {
    open(place);
    if (names.phase === "running") { toast("Wait for the current import to finish", "alert"); return; }
    names.reset();
    addFiles(list);
  }
  // Files dropped on the open drawer join the list (the drop zone handles its own drops first).
  panel.el.addEventListener("dragover", (e) => e.preventDefault());
  panel.el.addEventListener("drop", (e) => {
    if (e.defaultPrevented || !e.dataTransfer?.files.length) return;
    e.preventDefault();
    takeFiles([...e.dataTransfer.files]);
  });
  initPageDrop(takeFiles);
}

/** A choice among a few, as a tile: its icon, its name and a line about it. */
function tile(ic, title, text, on, onClick, { disabled } = {}) {
  return h("button", { type: "button", class: "tile", "aria-pressed": String(on), title, disabled, onClick },
    ic, h("span", {}, h("b", { text: title }), h("small", { text })));
}

/** A step's number, or a check once it is answered. */
function done(el, n, ok) {
  el.classList.toggle("ok", ok);
  el.replaceChildren(ok ? icon("check") : String(n));
}

/** Redraw what is in el and put the focus back on the same button, by its place among them. */
function keepFocus(el, redraw) {
  const at = [...el.querySelectorAll("button")].indexOf(document.activeElement);
  redraw();
  if (at >= 0) el.querySelectorAll("button")[at]?.focus({ preventScroll: true });
}
