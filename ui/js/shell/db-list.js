// The Databases section of the Explorer: a tree, not a selection (each tab picks its own database).
// Each database expands to its node labels and edge types, and those to their properties
// (schema-tree.js). Click expands; on hover, ▷ (or Enter) opens a new tab that runs the row's query
// (a database's default query, or one on a label, edge type or property) and copy copies it.
// Right-click a database to run or copy its query, Rename or Delete; F2 renames, Delete deletes.

import * as dbs from "../dbs.js";
import { confirmDialog, contextMenu, h, toast } from "../dom.js";
import { icon } from "../icons.js";
import { DEFAULT_QUERY } from "../views/query.js";
import { createSchemaRows, queryActions, swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";

const LOADING = { qm: "Importing…", db: "Opening…", empty: "Creating…" };

/** Fills `list`; onEmpty(isEmpty) lets the section show its empty state and ping the import button. */
export function initDbList(list, onEmpty) {
  let editing = null; // { db, row, error } while a name is being edited
  const expanded = new WeakSet(); // databases shown open
  let known = new Set();          // a database loaded since the last draw starts open
  const schema = createSchemaRows({ redraw: () => draw() });
  list.classList.add("tree");
  list.setAttribute("role", "tree");
  list.setAttribute("aria-label", "Databases");
  list.addEventListener("keydown", treeKeys);

  function draw() {
    const loaded = dbs.all();
    const pending = dbs.pending();
    for (const db of loaded) if (!known.has(db)) expanded.add(db);
    known = new Set(loaded);
    if (editing && !loaded.includes(editing.db)) editing = null; // deleted meanwhile
    onEmpty(!loaded.length && !pending.length);
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    // Animated: what a toggle hides folds away, what it shows unfolds (swapRows).
    const rows = [
      ...loaded.flatMap((db) => [
        ...(editing?.db === db ? [editing.row, editing.error] : [item(db)]),
        ...(expanded.has(db) ? schema.rows(db, 1) : []),
      ]),
      ...pending.map((job) => treeNote(0, `${job.name} · ${LOADING[job.kind]}`, { spinner: true })),
    ];
    if (editing) { list.replaceChildren(...rows); return; } // the field keeps its focus: no animation
    swapRows(list, rows, focused);
  }

  function item(db) {
    const open = expanded.has(db);
    // Like every row: ▷ opens a new tab that runs its query (here the default one, every edge),
    // copy copies it.
    const acts = queryActions(db, () => DEFAULT_QUERY, db.name, "All edges");
    return treeRow({
      // The icon says the kind (a file opened from disk, or a database in memory); the grey text
      // says where it lives (the file's name, or "memory").
      id: `db:${db.name}`, depth: 0, kind: "db", name: db.name, ...where(db),
      expanded: open,
      onToggle: () => { if (open) expanded.delete(db); else expanded.add(db); draw(); },
      onOpen: acts.onOpen, action: acts.action, extra: acts.extra,
      onMenu: (e) => contextMenu(e, [
        { icon: "play", label: "Run a query on it", kbd: "Enter", onClick: acts.onOpen },
        { icon: "copy", label: "Copy query", onClick: acts.extra[0].onClick },
        "-",
        { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => startRename(db) },
        "-",
        { icon: "trash", label: "Delete", kbd: "Del", danger: true, onClick: () => remove(db) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2") { e.preventDefault(); startRename(db); }
        else if (e.key === "Delete") { e.preventDefault(); remove(db); }
      },
    });
  }

  function startRename(db) {
    const input = h("input", { class: "input", type: "text", value: db.name, spellcheck: "false", "aria-label": `Rename ${db.name}` });
    const row = h("div", { class: "item editing" }, icon(where(db).icon), input);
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
      list.querySelector(`.tree-row[data-id="${CSS.escape(`db:${db.name}`)}"]`)?.focus();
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

/** Icon, grey text and tooltip for where a database lives: File or In memory. */
function where(db) {
  if (db.storage === "file") {
    const file = db.source ?? "a .db file";
    return { icon: "file", meta: db.source ?? "file", title: `${db.name} · File\nOpened from ${file}. Your file is never changed; edits stay in this tab.` };
  }
  const from = db.source ? `Imported from ${db.source}. ` : "";
  return { icon: "db", meta: "memory", title: `${db.name} · In memory\n${from}Lives only in this tab: gone when the page closes.` };
}
