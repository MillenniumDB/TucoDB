// What can be done to a whole database from the Explorer's menu: save a temporary one in this browser,
// download it, use here one that another tab has open, and delete it, with the dialogs that ask first.
//
// Deleting lists every collection of snippets made for the database, to delete with it: ticked if it is
// a sample's, just as it came, since importing the sample again brings it back. Deleting from a server asks for its name, since others use it. In the dialogs, a way to keep the data
// is a row inside the message, not one of its two answers.

import * as dbs from "../dbs.js";
import { button, h, modal, toast } from "../dom.js";
import { plural } from "../format.js";
import { icon } from "../icons.js";
import { isUntouched } from "../samples.js";
import * as snippets from "../snippets.js";

const failed = (what) => (err) => toast(`Could not ${what}: ${err.message}`, "alert", 5000);

export async function download(db) {
  const blob = await db.exportFile();
  const url = URL.createObjectURL(blob);
  h("a", { href: url, download: `${db.name}.db` }).click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
export const downloadNow = (db) => download(db).catch(failed(`download ${db.name}`));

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

// ---------- The dialogs ----------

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

/** The collections made for db, each with a tick. names(): the ticked ones. */
function collectionPicks(db) {
  const picked = new Set();
  const rows = snippets.collectionsOf(db).map((c) => {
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
    el: rows.length ? h("div", {}, h("div", { class: "dialog-label also-label", text: rows.length > 1 ? "Also delete its snippet collections" : "Also delete its snippet collection" }), h("div", { class: "also-list" }, rows)) : null,
    names: () => [...picked],
  };
}

const trashBadge = () => h("span", { class: "dialog-badge" }, icon("trash"));
const foot = (done, action) => h("div", { class: "dialog-foot" },
  button({ label: "Cancel", class: "btn outline", onClick: () => done(null) }), action);

function askDelete(db) {
  const picks = collectionPicks(db);
  return modal(`Delete ${db.name}?`, (done) => [
    losing(db, dbs.isTemporary(db) ? " will be deleted. It can't be undone." : " will be deleted from this browser. It can't be undone."),
    keepRow("download", "Download a copy", `${db.name}.db, to keep or load again`, async (row, show) => {
      row.disabled = true;
      try {
        await download(db);
        row.classList.add("ok");
        show("check", `Downloaded ${db.name}.db`, "You can delete it now");
      } catch (err) {
        row.disabled = false;
        show("alert", "Could not download it", err.message);
      }
    }),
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
        download(db).then(() => { row.classList.add("ok"); show("check", `Downloaded ${db.name}.db`, "You can close it now"); }, (err) => show("alert", "Could not download it", err.message));
      })
      : keepRow("window", "Save it in this browser", `Keeps your ${changes}`, () => done("save")),
    foot(done, button({ label: "Close it", variant: "primary", onClick: () => done({ remove: true, collections: [] }) })),
  ]);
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
      picks.el,
      h("div", { class: "dialog-label also-label", text: "Type its name to confirm" }),
      h("div", { class: "type-over" }, h("div", { class: "type-over-clip" }, under), input),
      h("div", { class: "type-over-bar" }, fill),
      foot(done, ok),
    ];
  }, { badge: trashBadge() });
}
