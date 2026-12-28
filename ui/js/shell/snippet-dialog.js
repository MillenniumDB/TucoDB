// The dialogs of the snippets: saving a query, with its collection picked from a list grouped by the
// database each is for, and making a new collection (its name, its database and its color).

import * as dbs from "../dbs.js";
import { button, h, modal, swatchRow } from "../dom.js";
import { icon } from "../icons.js";
import * as snippets from "../snippets.js";
import { picker } from "./picker.js";

/** The fields of a new collection. db: the database offered first, or null. onChange() after each edit. */
function collectionFields(db, onChange) {
  const name = h("input", { class: "input", type: "text", id: "coll-name", spellcheck: "false" });
  const options = dbs.all();
  const base = picker({ id: "coll-db", value: options.includes(db) ? db : null, options: [
    { value: null, icon: "db", label: "Any database" },
    ...options.map((d) => ({ value: d, icon: dbs.placeIcon(d), label: d.name, hint: snippets.placeName(snippets.linkTo(d)) })),
  ] });
  const colors = swatchRow(snippets.COLORS, snippets.nextColor(), "Color");
  let touched = false;
  name.addEventListener("input", () => { touched = true; onChange(); });
  return {
    name,
    els: [
      h("label", { class: "dialog-label", for: "coll-name", text: "Collection name" }), name,
      h("label", { class: "dialog-label", for: "coll-db", text: "Database" }), base,
      h("div", { class: "dialog-label", text: "Color" }), colors],
    /** Why it can't be made: { msg } to show, msg null while the name has not been touched. Null if it can. */
    problem() {
      const msg = snippets.collectionNameError(name.value);
      return msg && { msg: touched ? msg : null };
    },
    create: () => snippets.addCollection(name.value, { color: colors.value, db: snippets.linkTo(base.value) }),
  };
}

/** A dialog's error line and buttons. problem() as above; Enter in a field confirms too. */
function finish({ confirm, problem, onOk, onCancel }) {
  const error = h("div", { class: "dialog-error", role: "alert", hidden: true });
  const ok = button({ label: confirm, variant: "primary", onClick: () => { if (!problem()) onOk(); } });
  const check = () => {
    const p = problem();
    ok.disabled = !!p;
    error.hidden = !p?.msg;
    error.textContent = p?.msg ?? "";
  };
  const enter = (e) => {
    if (e.key !== "Enter") return;
    e.preventDefault();
    ok.click();
  };
  return { check, enter, els: [error, h("div", { class: "dialog-foot" }, button({ label: "Cancel", class: "btn outline", onClick: onCancel }), ok)] };
}

/** Make a collection. db: the database offered first, or null for any. Resolves to its name, or null. */
export function newCollectionDialog(db = null) {
  return modal("New collection", (done) => {
    const fields = collectionFields(db, () => end.check());
    const end = finish({ confirm: "Create", problem: fields.problem, onOk: () => done(fields.create()), onCancel: () => done(null) });
    fields.name.addEventListener("keydown", end.enter);
    end.check();
    return [fields.els, end.els];
  });
}

const NONE = "", NEW = "\n"; // no collection has these names

/**
 * Save a query. name: the one suggested; db: the tab's database, or null. It starts on the collection
 * last used for that database. Resolves to { name, collection } (null for none), or null.
 */
export function saveSnippetDialog({ name: suggested, db }) {
  return modal("Save as snippet", (done) => {
    const name = h("input", { class: "input", type: "text", id: "snip-name", value: suggested, spellcheck: "false" });
    const link = snippets.linkTo(db);
    const all = snippets.collections();
    const isMine = (c) => snippets.sameLink(c.db, link);
    const lastUse = (c) => Math.max(0, ...snippets.inCollection(c.name).map((s) => s.at));
    let picked = all.filter(isMine).sort((a, b) => lastUse(b) - lastUse(a))[0]?.name ?? NONE;

    const row = (value, ic, label, hint) => h("button", {
      type: "button", role: "radio", data: { value }, onClick: () => pick(value),
    }, ic, h("span", {}, label, hint && h("small", {}, hint)), icon("check", "tick"));
    const ofColl = (c) => row(c.name, icon("folder", `coll-${c.color}`), c.name, !isMine(c) && c.db ? [icon(c.db.place ? "server" : "window"), c.db.name] : null);
    const group = (title, rows) => (rows.length ? [h("div", { class: "pick-group" }, title), rows] : []);
    const list = h("div", { class: "pick-list", role: "radiogroup", "aria-label": "Collection" },
      group(db && ["For", icon(dbs.placeIcon(db)), h("b", { text: db.name }), snippets.placeName(link)], all.filter(isMine).map(ofColl)),
      group("For any database", [...all.filter((c) => !c.db).map(ofColl), row(NONE, icon("bookmark"), snippets.NO_COLLECTION)]),
      group("For other databases", all.filter((c) => c.db && !isMine(c)).map(ofColl)),
      h("hr"), row(NEW, icon("folderPlus"), "New collection…"));
    const rows = [...list.querySelectorAll("button")];

    const fields = collectionFields(db, () => end.check());
    const making = h("div", { class: "dialog-new" }, fields.els);
    let touched = false;
    const problem = () => (!name.value.trim() ? { msg: touched ? "Give it a name" : null } : picked === NEW ? fields.problem() : null);
    const end = finish({
      confirm: "Save", problem, onCancel: () => done(null),
      onOk: () => done({ name: name.value.trim(), collection: picked === NEW ? fields.create() : picked || null }),
    });

    function pick(value, focus = true) {
      picked = value;
      for (const b of rows) {
        const on = b.dataset.value === value;
        b.setAttribute("aria-checked", String(on));
        b.tabIndex = on ? 0 : -1;
        if (on && focus) b.focus();
      }
      making.hidden = value !== NEW;
      end.check();
    }
    list.addEventListener("click", () => { if (picked === NEW) fields.name.focus(); });
    list.addEventListener("keydown", (e) => {
      const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
      if (e.key === "Enter" && picked !== NEW) end.enter(e);
      if (!step) return;
      e.preventDefault();
      pick(rows[(rows.findIndex((b) => b.dataset.value === picked) + step + rows.length) % rows.length].dataset.value);
    });
    name.addEventListener("input", () => { touched = true; end.check(); });
    name.addEventListener("keydown", end.enter);
    fields.name.addEventListener("keydown", end.enter);
    pick(picked, false);
    return [h("label", { class: "dialog-label", for: "snip-name", text: "Snippet name" }), name,
      h("div", { class: "dialog-label", text: "Save it in" }), list, making, end.els];
  });
}
