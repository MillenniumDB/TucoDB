// What can be done to a whole database from the Explorer's menu: save a temporary one in this browser,
// download it (as .db or .qm), check its integrity, use here one that another tab has open, and delete it,
// with the dialogs that ask first.
//
// Deleting lists every collection of snippets made for the database, to delete with it: ticked if it is
// a sample's, just as it came, since importing the sample again brings it back. Deleting from a server asks for its name, since others
// use it; deleting all of a place asks to hold the button. In the dialogs, a way to keep the data is a row
// inside the message, not one of its two answers.

import * as dbs from "../dbs.js";
import { button, h, modal, toast } from "../dom.js";
import { size } from "../files.js";
import { plural } from "../format.js";
import { icon } from "../icons.js";
import { isUntouched } from "../samples.js";
import * as servers from "../servers.js";
import * as snippets from "../snippets.js";
import { placeTitle } from "./place.js";
import { task } from "./tasks.js";

const HOLD_MS = 1500, HOLD_SERVER_MS = 3000; // to delete all: longer where others use them

// Checking a database reads all its records into memory: measured, 1.3 GB for a file of 370 MB.
const CHECK_TIMES = 3.5, PAGE = 4096;
const CHECK_ASK = 1024 ** 3; // bytes: a server that would need more than this is asked about first

const failed = (what) => (err) => (err.cancelled ? toast("Cancelled", "x") : toast(`Could not ${what}: ${err.message}`, "alert", 5000));

/** What its downloads are called: a server's name may have folders. */
const fileName = (db, ext = "db") => `${db.name.split("/").pop()}.${ext}`;

/** Give the user its .db or .qm file. options: { signal, onProgress }. Resolves to its size. */
async function download(db, ext, options) {
  const blob = await (ext === "qm" ? dbs.exportQm(db, options) : db.exportFile(options));
  const url = URL.createObjectURL(blob);
  h("a", { href: url, download: fileName(db, ext) }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  return blob.size;
}

export async function downloadNow(db, ext) {
  const file = fileName(db, ext);
  try {
    const bytes = await task(`Downloading ${file}`, (options) => download(db, ext, options));
    toast(`Downloaded ${file} (${size(bytes)})`, "download");
  } catch (err) { failed(`download ${file}`)(err); }
}

/** Look for damage in its file, and say what there is. */
export async function check(db) {
  try {
    if (db.server) {
      const needs = Number((await db.stats()).pageCount) * PAGE * CHECK_TIMES;
      if (needs > CHECK_ASK && !(await askCheck(db, needs))) return;
    }
    const problems = await task(`Checking ${db.name}`, (options) => dbs.checkIntegrity(db, options));
    if (problems.length) await showProblems(db, problems);
    else toast(`${db.name} is intact`, "check", 3000);
  } catch (err) { failed(`check ${db.name}`)(err); }
}

export async function saveHere(db) {
  try {
    await dbs.save(db);
    toast(`${db.name} is saved in this browser`, "check");
  } catch (err) { failed(`save ${db.name}`)(err); }
}

export async function takeHere(db) {
  try {
    await dbs.take(db);
    toast(`${db.name} is now in this tab`, "check");
  } catch (err) { failed(`use ${db.name} here`)(err); }
}

/** Delete db, or close it if it is a file opened from disk, once the user agrees. */
export async function remove(db) {
  const closing = db.storage === "file";
  if (closing && !db.edits) { // nothing to lose
    await dbs.remove(db);
    toast(`Closed ${db.name}`, "x");
    return;
  }
  const answer = await (db.server ? askServer(db) : closing ? askClose(db) : askDelete(db));
  if (answer === "save") await saveHere(db);
  if (!answer?.remove) return;
  try {
    await dbs.remove(db);
    toast(closing ? `Closed ${db.name}` : `Deleted ${db.path ?? db.name}`, closing ? "x" : "trash");
  } catch (err) { failed(`delete ${db.path ?? db.name}`)(err); return; }
  for (const name of answer.collections) snippets.removeCollection(name);
}

/** A server made for one database keeps it, and one open in another tab has to come here first. */
export const canDelete = (db) => (db.server ? servers.canCreate(db.server) : !db.away);

/** Delete these databases of a place, once the user agrees: the ones the dialog lists, not any added later. */
export async function removeAll(place, all) {
  const list = all.filter(canDelete);
  const answer = await askAll(place, list, all.length - list.length);
  if (!answer) return;
  const gone = [], errors = [];
  for (const db of list) {
    try { await dbs.remove(db); gone.push(db); } catch (err) { errors.push(`${db.path ?? db.name}: ${err.message}`); }
  }
  for (const name of answer.names(gone)) snippets.removeCollection(name);
  if (errors.length) toast(`Deleted ${gone.length} of ${plural(list.length, "database")}. ${errors[0]}${errors.length > 1 ? ` (and ${errors.length - 1} more)` : ""}`, "alert", 7000);
  else toast(`Deleted ${plural(gone.length, "database")}`, "trash");
}

// ---------- The dialogs ----------

const askCheck = (db, needs) => modal(`Check ${db.name}?`, (done) => [
  h("p", {}, "It is a big database: ", h("b", { text: db.server.label }), " will need about ", h("b", { text: `${size(needs)} of memory` }), " while it checks, and others may find it slow."),
  foot(done, button({ label: "Check it", variant: "primary", onClick: () => done(true) })),
]);

const showProblems = (db, problems) => modal(`${db.name} has ${plural(problems.length, "problem")}`, (done) => [
  h("p", { text: "Its file is damaged, so some results may be wrong. To try to rebuild it, download it as .qm and import that as a new database." }),
  h("pre", { class: "problems", text: problems.join("\n") }),
  h("div", { class: "dialog-foot" },
    button({ label: "Download .qm", class: "btn outline", onClick: () => { done(null); downloadNow(db, "qm"); } }),
    button({ label: "Close", variant: "primary", onClick: () => done(null) })),
], { badge: h("span", { class: "dialog-badge" }, icon("alert")) });

/** What will be lost, in red. The counts come when the database answers. */
function losing(db, rest) {
  const what = h("b", { text: "Everything in it" });
  db.stats().then((s) => { what.textContent = `${plural(Number(s.nodeCount), "node")} and ${plural(Number(s.edgeCount), "edge")}`; }, () => {});
  return h("div", { class: "lose" }, what, rest);
}

/** The row that offers a way to keep the data. */
function keepRow(name, title, text, onClick) {
  const row = h("button", { type: "button", class: "keep-row" });
  const show = (ic, t, x) => row.replaceChildren(icon(ic), h("span", {}, h("b", { text: t }), h("small", { text: x })));
  show(name, title, text);
  row.addEventListener("click", () => onClick(row, show));
  return row;
}

/** The collections made for these databases, each with a tick. names(of): the ticked ones, of those databases. */
function collectionPicks(...list) {
  const picked = new Set();
  const all = list.flatMap((db) => snippets.collectionsOf(db).map((c) => ({ c, db })));
  const rows = all.map(({ c }) => {
    if (isUntouched(c)) picked.add(c.name);
    const box = h("span", { class: "check-box" });
    const row = h("button", { type: "button", role: "checkbox", class: `also-row coll-${c.color}`, onClick: () => { if (!picked.delete(c.name)) picked.add(c.name); draw(); } },
      box, icon("folderShut"), h("b", { text: c.name }), h("small", { text: plural(snippets.inCollection(c.name).length, "snippet") }));
    const draw = () => {
      const on = picked.has(c.name);
      row.classList.toggle("on", on);
      row.setAttribute("aria-checked", String(on));
      box.replaceChildren(on ? icon("check") : "");
    };
    draw();
    return row;
  });
  return {
    el: rows.length ? h("div", {}, h("div", { class: "dialog-label also-label", text: `Also delete ${list.length > 1 ? "their" : "its"} snippet ${rows.length > 1 ? "collections" : "collection"}` }), h("div", { class: "also-list" }, rows)) : null,
    names: (of = list) => all.filter(({ c, db }) => picked.has(c.name) && of.includes(db)).map(({ c }) => c.name),
  };
}

const trashBadge = () => h("span", { class: "dialog-badge" }, icon("trash"));
const foot = (done, action) => h("div", { class: "dialog-foot" },
  button({ label: "Cancel", class: "btn outline", onClick: () => done(null) }), action);

/** What each format is for. */
export const FORMATS = {
  db: { icon: "db", label: ".db file", text: "Everything, with its indexes. The best backup" },
  qm: { icon: "file", label: ".qm text", text: "Nodes and edges as text you can read and edit. Without the indexes" },
};

/** The rows that download it in each format, to keep it before it is deleted. */
const downloadRows = (db) => h("div", { class: "keep-rows" },
  h("div", { class: "dialog-label also-label", text: "Download a copy first?" }),
  Object.entries(FORMATS).map(([ext, format]) => keepRow(format.icon, format.label, format.text, async (row, show) => {
    row.disabled = true;
    try {
      show("download", `Downloading ${fileName(db, ext)}…`, "");
      await download(db, ext, { onProgress: ({ done }) => show("download", `Downloading ${fileName(db, ext)}…`, size(done)) });
      row.classList.add("ok");
      show("check", `Downloaded ${fileName(db, ext)}`, "You can delete it now");
    } catch (err) {
      row.disabled = false;
      show("alert", "Could not download it", err.message);
    }
  })));

function askDelete(db) {
  const picks = collectionPicks(db);
  return modal(`Delete ${db.name}?`, (done) => [
    losing(db, dbs.isTemporary(db) ? " will be deleted. It can't be undone." : " will be deleted from this browser. It can't be undone."),
    downloadRows(db),
    picks.el,
    foot(done, button({ label: `Delete ${db.name}`, variant: "danger", onClick: () => done({ remove: true, collections: picks.names() }) })),
  ], { badge: trashBadge() });
}

function askClose(db) {
  const changes = plural(db.edits, "change");
  return modal(`Close ${db.name}?`, (done) => [
    h("p", {}, `Your file ${db.source ?? ""} stays as it is. The `, h("b", { text: changes }), " you made here will be lost."),
    dbs.cantSave()
      ? keepRow("download", "Download it with them", `${db.name}.db, with your ${changes}`, (row, show) => {
        download(db, "db").then(() => { row.classList.add("ok"); show("check", `Downloaded ${db.name}.db`, "You can close it now"); }, (err) => show("alert", "Could not download it", err.message));
      })
      : keepRow("window", "Save it in this browser", `Keeps your ${changes}`, () => done("save")),
    foot(done, button({ label: "Close it", variant: "primary", onClick: () => done({ remove: true, collections: [] }) })),
  ]);
}

/** Resolves to the collection picks, or null. kept: how many of the place can't be deleted from here. */
function askAll(place, list, kept) {
  const picks = collectionPicks(...list);
  const many = plural(list.length, "database");
  const where = placeTitle(place), server = !!list[0].server;
  return modal(`Delete all in ${where}?`, (done) => [
    h("div", { class: "lose" }, h("b", { text: many }), " will be deleted",
      server ? [" from ", h("b", { text: where }), ", for everyone who uses it"] : "", ". It can't be undone.",
      list.some((db) => db.storage === "file") ? " The files you opened stay as they are, without the changes made here." : ""),
    h("ul", { class: "all-list" }, list.map((db) => h("li", {}, icon("db"), h("span", { text: db.path ?? db.name })))),
    kept ? h("p", { class: "all-kept", text: `${plural(kept, "database")} open in another tab will stay.` }) : null,
    picks.el,
    foot(done, holdButton(`Hold to delete ${many}`, server ? HOLD_SERVER_MS : HOLD_MS, () => done(picks))),
  ], { badge: trashBadge() });
}

/** A button that acts only after being held, with the mouse, a finger, Enter or Space. It fills up meanwhile. */
function holdButton(label, ms, act) {
  let timer = null;
  const btn = h("button", { type: "button", class: "btn danger hold", style: { "--hold": `${ms}ms` } }, h("i", { "aria-hidden": "true" }), h("span", { text: label }));
  const stop = () => { clearTimeout(timer); timer = null; btn.classList.remove("holding"); };
  const start = () => {
    if (timer) return;
    btn.classList.add("holding");
    timer = setTimeout(() => { stop(); act(); }, ms);
  };
  const isKey = (e) => e.key === "Enter" || e.key === " ";
  btn.addEventListener("pointerdown", (e) => { if (e.button === 0) start(); });
  for (const type of ["pointerup", "pointerleave", "pointercancel", "blur"]) btn.addEventListener(type, stop);
  btn.addEventListener("keydown", (e) => { if (isKey(e)) { e.preventDefault(); if (!e.repeat) start(); } });
  btn.addEventListener("keyup", (e) => { if (isKey(e)) { e.preventDefault(); stop(); } });
  btn.addEventListener("contextmenu", (e) => e.preventDefault()); // a long touch
  return btn;
}

/** Its name is in the field already, faint: typing goes over it, letter by letter. */
function askServer(db) {
  const name = db.path;
  const picks = collectionPicks(db);
  return modal(`Delete ${name}?`, (done) => {
    const under = h("div", { class: "type-over-text", "aria-hidden": "true" });
    const input = h("input", { type: "text", spellcheck: "false", autocomplete: "off", "aria-label": `Type ${name} to confirm` });
    const fill = h("i");
    const confirm = () => done({ remove: true, collections: picks.names() });
    const ok = button({ label: `Delete ${name}`, variant: "danger", onClick: confirm });
    const draw = () => {
      const typed = input.value;
      let right = 0;
      while (right < typed.length && typed[right] === name[right]) right += 1;
      under.replaceChildren(
        h("span", { class: "right", text: typed.slice(0, right) }),
        h("span", { class: "wrong", text: typed.slice(right) }),
        h("span", { text: name.slice(typed.length) }));
      under.style.transform = `translateX(${-input.scrollLeft}px)`;
      fill.style.width = `${(100 * right) / name.length}%`;
      ok.disabled = typed !== name;
    };
    input.addEventListener("input", draw);
    input.addEventListener("scroll", draw);
    input.addEventListener("keydown", (e) => { if (e.key === "Enter" && !ok.disabled) confirm(); });
    draw();
    return [
      losing(db, [" will be deleted from ", h("b", { text: db.server.label }), ", for everyone who uses it. It can't be undone."]),
      downloadRows(db),
      picks.el,
      h("div", { class: "dialog-label also-label", text: "Type its name to confirm" }),
      h("div", { class: "type-over" }, h("div", { class: "type-over-clip" }, under), input),
      h("div", { class: "type-over-bar" }, fill),
      foot(done, ok),
    ];
  }, { badge: trashBadge() });
}
