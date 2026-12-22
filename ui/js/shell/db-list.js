// The Databases section of the Explorer: a list, not a selection (each tab picks its own database).
// Double-click a database (or Enter) to open a new query tab on it;
// right-click (or the context-menu key) for Rename and Delete. F2 renames, Delete deletes.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { badge, confirmDialog, contextMenu, h, toast } from "../dom.js";
import { icon } from "../icons.js";

const LOADING = { qm: "Importing…", db: "Opening…", empty: "Creating…" };

/** Fills `list`; onEmpty(isEmpty) lets the section show its empty state and ping the import button. */
export function initDbList(list, onEmpty) {
  let editing = null; // { db, row, error } while a name is being edited

  function draw() {
    const loaded = dbs.all();
    const pending = dbs.pending();
    if (editing && !loaded.includes(editing.db)) editing = null; // deleted meanwhile
    onEmpty(!loaded.length && !pending.length);
    list.replaceChildren(
      ...loaded.flatMap((db) => (editing?.db === db ? [editing.row, editing.error] : [item(db)])),
      ...pending.map((job) => h("div", { class: "item loading", title: job.file?.name ?? null },
        h("span", { class: "spinner", "aria-hidden": "true" }), h("span", { class: "grow", text: job.name }),
        h("span", { class: "muted", text: LOADING[job.kind] }))));
  }

  function item(db) {
    const el = h("button", {
      type: "button", class: "item",
      title: "Double-click to open a query on it",
      onDblclick: () => actions.run("openQueryOn", db),
      onContextmenu: (e) => contextMenu(e, [
        { icon: "terminal", label: "New query", kbd: "Enter", onClick: () => actions.run("openQueryOn", db) },
        "-",
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => startRename(db) },
        "-",
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => remove(db) },
      ]),
      onKeydown: (e) => {
        if (e.key === "Enter") { e.preventDefault(); actions.run("openQueryOn", db); }
        else if (e.key === "F2") { e.preventDefault(); startRename(db); }
        else if (e.key === "Delete") { e.preventDefault(); remove(db); }
      },
    }, icon("db"), h("span", { class: "grow", text: db.name }), badge(db.storage));
    el.dataset.name = db.name;
    return el;
  }

  function startRename(db) {
    const input = h("input", { class: "input", type: "text", value: db.name, spellcheck: "false", "aria-label": `Rename ${db.name}` });
    const row = h("div", { class: "item editing" }, icon("db"), input);
    const error = h("div", { class: "item-error", hidden: true });
    editing = { db, row, error };

    const check = () => {
      const msg = input.value.trim() === db.name ? null : dbs.nameError(input.value, { except: db });
      row.classList.toggle("bad", !!msg);
      error.hidden = !msg;
      error.textContent = msg ?? "";
      return !msg;
    };
    const finish = (save) => {
      if (editing?.row !== row) return;
      if (save && !check()) return; // stay in the field until the name is fixed or Esc
      editing = null;
      if (save && input.value.trim() !== db.name) dbs.rename(db, input.value); // redraws
      else draw();
      list.querySelector(`.item[data-name="${CSS.escape(db.name)}"]`)?.focus();
    };
    input.addEventListener("input", check);
    input.addEventListener("keydown", (e) => {
      e.stopPropagation(); // Esc belongs to the field, not the global shortcuts
      if (e.key === "Enter") { e.preventDefault(); finish(true); }
      else if (e.key === "Escape") { e.preventDefault(); finish(false); }
    });
    input.addEventListener("blur", () => { if (!check()) finish(false); else finish(true); });

    draw();
    input.focus();
    input.select();
  }

  async function remove(db) {
    const text = db.storage === "file"
      ? `This closes it here. ${db.source ?? "The file"} on your computer is not touched, but changes made in this tab are lost.`
      : "It lives only in this tab, so its data will be gone for good.";
    if (!(await confirmDialog({ title: `Delete ${db.name}?`, text, confirm: "Delete", danger: true }))) return;
    await dbs.remove(db);
    toast(`Deleted ${db.name}`, "trash");
  }

  draw();
  dbs.onChange(draw);
}
