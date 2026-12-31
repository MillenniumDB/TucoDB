// The Databases section of the Explorer: a tree, not a selection (each tab picks its own database).
// Each database expands to its node labels and edge types, and those to their properties
// (schema-tree.js). Click expands; on hover, ▷ (or Enter) opens a new tab that runs the row's query
// (a database's default query, or one on a label, edge type or property) and copy copies it.
// Right-click a database to run or copy its query, Rename or
// Delete; F2 renames, Delete deletes. A collection dragged onto a database becomes its own.
//
// What the menu does to a whole database is in db-actions.js.
//
// On top, a group per place, named as in the import drawer: saved in the browser, temporary, and each
// server (server-rows.js). So every database looks the same, and its group says where it is.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, h } from "../dom.js";
import { icon } from "../icons.js";
import * as servers from "../servers.js";
import { placeOfDb } from "./place.js";
import * as snippets from "../snippets.js";
import { DEFAULT_QUERY } from "../views/query.js";
import { acceptCollection } from "./collection-links.js";
import { canDelete, check, downloadNow, FORMATS, remove, saveHere, takeHere } from "./db-actions.js";
import { loadingText } from "./import-names.js";
import { createSchemaRows, queryActions, swapRows, treeKeys, treeNote, treeRow } from "./schema-tree.js";
import { createServerRows } from "./server-rows.js";

/** Fills `list`; onEmpty(isEmpty) lets the section show its empty state and ping the import button. */
export function initDbList(list, onEmpty) {
  let editing = null; // { db, row, error } while a name is being edited
  const expanded = new WeakSet(); // databases shown open
  let known = new Set();          // a database loaded since the last draw starts open
  const schema = createSchemaRows({ redraw: () => draw() });
  const groups = createServerRows({ redraw: () => draw() });
  list.classList.add("tree");
  list.setAttribute("role", "tree");
  list.setAttribute("aria-label", "Databases");
  list.addEventListener("keydown", treeKeys);

  function draw() {
    const loaded = dbs.all();
    const pending = dbs.pending();
    const connected = servers.all();
    // Opening a row reads its schema, so not a saved one nobody has used yet, and on a server only if it
    // is the only one there.
    for (const db of loaded) if (!known.has(db) && (db.server ? db.server.dbs.length === 1 : db.isOpen !== false)) expanded.add(db);
    known = new Set(loaded);
    if (editing && !loaded.includes(editing.db)) editing = null; // deleted meanwhile
    onEmpty(!loaded.length && !pending.length && !connected.length);
    const focused = document.activeElement?.closest?.(".tree-row")?.dataset.id;
    // Animated: what a toggle hides folds away, what it shows unfolds (swapRows).
    const inside = (place) => [
      ...loaded.filter((db) => placeOfDb(db) === place).flatMap((db) => {
        const rows = [
          ...(editing?.db === db ? [editing.row, editing.error] : [item(db, 1)]),
          ...(expanded.has(db) ? schema.rows(db, 2) : []),
        ];
        if (dbs.trouble(db)) for (const r of rows) r.classList.add("away"); // offline: listed, but dimmed
        return rows;
      }),
      ...pending.filter((job) => (job.server ?? (job.temporary || dbs.cantSave() ? "temp" : "saved")) === place)
        .map((job) => treeNote(1, `${job.name} · ${loadingText(job.kind, job)}`, { spinner: true })),
    ];
    const some = loaded.length || pending.length || connected.length;
    const rows = !some ? [] : [
      ...(dbs.cantSave() ? [] : groups.browser("saved", inside("saved"))),
      ...groups.browser("temp", inside("temp")),
      ...connected.flatMap((s) => groups.server(s, () => inside(s))),
    ];
    if (editing) { list.replaceChildren(...rows); return; } // the field keeps its focus: no animation
    swapRows(list, rows, focused);
  }

  function item(db, depth) { // depth: 1, under its group
    const open = expanded.has(db);
    // Like every row: ▷ opens a new tab that runs its query (here the default one, every edge),
    // copy copies it.
    const acts = queryActions(db, () => DEFAULT_QUERY, db.name, "All edges");
    const take = () => takeHere(db);
    const main = db.away ? { onOpen: take, action: { icon: "arrowRight", label: "Use it here" }, extra: [] } : acts;
    const row = treeRow({
      id: `db:${db.ref}`, depth, kind: "db", icon: "db", name: db.name, ...about(db, schema.stats(db)),
      expanded: open,
      onToggle: () => { if (open) expanded.delete(db); else expanded.add(db); draw(); },
      onOpen: main.onOpen, action: main.action, extra: main.extra,
      onMenu: (e) => contextMenu(e, [
        ...(db.away ? [{ icon: "arrowRight", label: "Use it here", hint: "Another tab has it open", onClick: take }, "-"] : []),
        { icon: "play", label: "Run a query on it", kbd: "Enter", disabled: !!dbs.trouble(db), onClick: acts.onOpen },
        { icon: "copy", label: "Copy query", onClick: acts.extra[0].onClick },
        { icon: "graph", label: "New graph", hint: "Explore its nodes and edges", disabled: !!dbs.trouble(db), onClick: () => actions.run("openGraph", { db }) },
        "-",
        ...(db.server ? [] : [
          ...(dbs.isTemporary(db) && !dbs.cantSave() ? [{ icon: "window", label: "Save in this browser", hint: "So it is here next time", onClick: () => saveHere(db) }] : []),
          { icon: "pencil", label: "Rename", kbd: "F2", onClick: () => startRename(db) }]),
        { icon: "download", label: "Download", disabled: !!dbs.trouble(db), items: Object.entries(FORMATS).map(([ext, f]) =>
          ({ icon: f.icon, label: f.label, hint: f.text, onClick: () => downloadNow(db, ext) })) },
        { icon: "shield", label: "Check integrity", hint: "Looks for damage in its file", disabled: !!dbs.trouble(db), onClick: () => check(db) },
        "-",
        { icon: db.storage === "file" ? "x" : "trash", label: db.server ? "Delete from the server…" : db.storage === "file" ? "Close" : "Delete…", disabled: !canDelete(db), kbd: "Del", danger: true, onClick: () => remove(db) },
      ]),
      onKeydown: (e) => {
        if (e.key === "F2" && !db.server) { e.preventDefault(); startRename(db); }
        else if (e.key === "Delete" && canDelete(db)) { e.preventDefault(); remove(db); }
      },
    });
    acceptCollection(row, db);
    return row;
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
      if (save && input.value.trim() !== db.name) {
        const from = snippets.linkTo(db);
        dbs.rename(db, input.value); // redraws
        snippets.databaseRenamed(from, snippets.linkTo(db));
      } else draw();
      list.querySelector(`.tree-row[data-id="${CSS.escape(`db:${db.ref}`)}"]`)?.focus();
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

  draw();
  dbs.onChange(draw);
}

/**
 * Grey text and tooltip of a database: what limits it now (in another tab, read-only) and what it holds.
 * In pieces: those that don't fit are left out whole, from the end (css/schema.css).
 */
function about(db, stats) {
  const { meta, title } = where(db);
  const parts = [meta, ...(stats?.parts ?? [])].filter(Boolean);
  return { meta: parts.length ? parts.map((p, i) => h("span", { text: i ? ` · ${p}` : p })) : null, title: stats ? `${title}\n${stats.about}` : title };
}

function where(db) {
  if (db.server) {
    const trouble = dbs.trouble(db);
    return { meta: db.readOnly ? "read-only" : "", title: trouble ? `${db.path} · ${db.server.label}: ${trouble}` : `${db.path} · On ${db.server.label}${db.readOnly ? "\nRead-only: it can't be changed from here." : "\nChanges are saved on the server."}` };
  }
  if (db.storage === "file") {
    const file = db.source ?? "a .db file";
    return { title: `${db.name} · Temporary\nOpened from ${file}, which never changes. Edits are lost when you close this page.` };
  }
  const from = db.source ? `Made from ${db.source}. ` : "";
  if (db.storage === "saved") {
    return { meta: db.away ? "in another tab" : "", title: `${db.name} · Saved in this browser\n${from}${db.away ? "Another tab has it open, and only one can." : "Changes are saved."}` };
  }
  return { title: `${db.name} · Temporary\n${from}Gone when you close this page.` };
}
