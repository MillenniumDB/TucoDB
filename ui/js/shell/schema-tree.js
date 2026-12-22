// The Schema section of the Explorer: what is in the active tab's database.
//
//   Node labels   Person 18       expand: properties, sampled from up to 200 nodes, with their types
//   Edge types    Father 7        expand: their properties
//   Properties    name 24         every key, on nodes and edges
//   Indexes       bios  BM25      text and BM25 indexes, if any
//
// Click a row to expand it. Double-click (or Enter) opens a new query tab on it and runs it; an
// index opens a search to fill in instead. Right-click: the same, and Copy name. Arrows move
// between rows; Left and Right collapse and expand. It reloads after a write to the database.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, empty, h, toast } from "../dom.js";
import { icon } from "../icons.js";

const COLS = 6; // properties a label's starter query returns as columns
const IDENT = /^[A-Za-z_]\w*$/; // keys usable as ?n.key

/** Fills the Schema section (from dom.section). */
export function initSchemaTree(section) {
  const tree = h("div", { class: "sch", role: "tree", "aria-label": "Schema", onKeydown: keys });
  const note = h("div");
  section.body.replaceChildren(note, tree);

  const opened = new WeakMap(); // db -> Set of open row ids, so a tab switch keeps them
  let db = null;
  let loading = null; // the schema promise being shown
  let data = null;
  let drawn = false;

  function refresh() {
    const next = dbs.getCurrent();
    const promise = next ? dbs.schema(next) : null;
    if (drawn && next === db && promise === loading) return;
    drawn = true;
    db = next;
    loading = promise;
    data = null;
    section.setCount(db?.name ?? null);
    draw();
    if (!promise) return;
    promise.then((s) => { if (loading === promise) { data = s; draw(); } },
      (err) => { if (loading === promise) { data = { error: err }; draw(); } });
  }

  const isOpen = (id) => opened.get(db)?.has(id) ?? ["labels", "edges", "indexes"].includes(id);
  function toggle(id) {
    if (!opened.has(db)) opened.set(db, new Set(["labels", "edges", "indexes"]));
    const set = opened.get(db);
    if (set.has(id)) set.delete(id);
    else set.add(id);
    draw();
  }

  // ---------- Drawing ----------

  function draw() {
    const focused = document.activeElement?.closest?.(".sch-row")?.dataset.id;
    tree.replaceChildren();
    if (!db) return show(empty({ icon: "tree", text: "The schema of the active tab's database shows here." }));
    if (!data) return show(h("div", { class: "sch-wait" }, h("span", { class: "spinner" }), "Reading the schema…"));
    if (data.error) return show(empty({ icon: "alert", text: `Could not read the schema: ${data.error.message.split("\n")[0]}` }));
    const { nodeLabels, edgeLabels, keys, indexes } = data;
    if (!nodeLabels.length && !edgeLabels.length && !keys.length) return show(empty({ icon: "tree", text: "This database is empty." }));
    show(null);

    group("labels", "Node labels", nodeLabels.length, () => nodeLabels.forEach((l) => entity("node", l)));
    group("edges", "Edge types", edgeLabels.length, () => edgeLabels.forEach((l) => entity("edge", l)));
    group("keys", "Properties", keys.length, () => keys.forEach((k) =>
      row({ id: `key:${k.name}`, depth: 1, icon: "key", name: k.name, meta: fmt(k.count),
        title: `${fmt(k.count)} nodes and edges have it`, open: () => starter({ key: k.name }) })));
    if (indexes.length) {
      group("indexes", "Indexes", indexes.length, () => indexes.forEach((x) =>
        row({ id: `index:${x.name}`, depth: 1, icon: "search", name: x.name, meta: x.type,
          title: `${x.type} index on ${x.target} property "${x.property}"`, open: () => openIndex(x), openLabel: "Open a search" })));
    }
    if (focused) tree.querySelector(`[data-id="${CSS.escape(focused)}"]`)?.focus();
  }

  function show(el) {
    note.replaceChildren(...(el ? [el] : []));
  }

  function group(id, title, count, children) {
    const open = isOpen(id);
    row({ id, depth: 0, name: title, meta: String(count), group: true, expanded: open });
    if (open) children();
  }

  /** A node label or edge type, and its sampled properties when expanded. */
  function entity(kind, { name, count }) {
    const id = `${kind}:${name}`;
    const open = isOpen(id);
    row({ id, depth: 1, icon: kind === "node" ? "tag" : "arrowRight", name, meta: fmt(count), expanded: open,
      title: `${fmt(count)} ${kind === "node" ? "nodes" : "edges"}`, open: () => starter({ kind, label: name }) });
    if (!open) return;
    const props = samples.get(id);
    if (!props) {
      tree.append(h("div", { class: "sch-wait sub" }, h("span", { class: "spinner" }), "Reading properties…"));
      const forDb = db;
      dbs.sampleProperties(db, kind, name)
        .then((list) => samples.set(id, list), () => samples.set(id, []))
        .then(() => { if (db === forDb) draw(); });
      return;
    }
    if (!props.length) tree.append(h("div", { class: "sch-none", text: "No properties" }));
    for (const p of props) {
      const share = p.share < 1 ? ` · ${Math.round(p.share * 100)}%` : "";
      row({ id: `${id}.${p.key}`, depth: 2, name: p.key, meta: p.types.join(" | ") + share, prop: true,
        title: `${p.types.join(" or ")}, in ${Math.round(p.share * 100)}% of the sampled ${kind === "node" ? "nodes" : "edges"}`,
        open: () => starter({ kind, label: name, key: p.key }) });
    }
  }
  const samples = {
    // Sampled properties, per schema: a write gives a new schema, so they are read again.
    get: (id) => sampleCache.get(data)?.get(id),
    set: (id, v) => { if (!sampleCache.has(data)) sampleCache.set(data, new Map()); sampleCache.get(data).set(id, v); },
  };
  const sampleCache = new WeakMap();

  function row({ id, depth, icon: ic, name, meta, title, group: isGroup, expanded, prop, open, openLabel = "Run a query on it" }) {
    const canExpand = expanded !== undefined;
    const el = h("button", {
      type: "button", class: `sch-row${isGroup ? " group" : ""}${prop ? " prop" : ""}`, role: "treeitem",
      "aria-level": depth + 1, "aria-expanded": canExpand ? String(expanded) : null, title: title ?? null,
      data: { id }, style: { "--depth": depth },
      onClick: (e) => { if (e.detail <= 1 && canExpand) toggle(id); },
      onDblclick: () => open?.(),
      onContextmenu: open ? (e) => contextMenu(e, [
        { icon: "play", label: openLabel, kbd: "Enter", onClick: open },
        { icon: "copy", label: "Copy name", onClick: () => copy(name) },
      ]) : null,
    },
    h("span", { class: `sch-caret${expanded ? " open" : ""}` }, canExpand && icon("chevR")),
    ic ? icon(ic) : null,
    h("span", { class: "sch-name", text: name }),
    meta && h("span", { class: "sch-meta", text: meta }));
    el._open = open;
    el._toggle = canExpand ? () => toggle(id) : null;
    el._expanded = expanded;
    tree.append(el);
  }

  // ---------- Keyboard ----------

  function keys(e) {
    const rows = [...tree.querySelectorAll(".sch-row")];
    const i = rows.indexOf(document.activeElement);
    if (i < 0) return;
    const el = rows[i];
    let to = null;
    if (e.key === "ArrowDown") to = rows[i + 1];
    else if (e.key === "ArrowUp") to = rows[i - 1];
    else if (e.key === "ArrowRight" && el._toggle && !el._expanded) el._toggle();
    else if (e.key === "ArrowLeft" && el._toggle && el._expanded) el._toggle();
    else if (e.key === "ArrowLeft") to = rows.slice(0, i).reverse().find((r) => +r.getAttribute("aria-level") < +el.getAttribute("aria-level"));
    else if (e.key === "Enter") { if (el._open) el._open(); else el._toggle?.(); }
    else return;
    e.preventDefault();
    to?.focus();
  }

  // ---------- Starter queries ----------

  /** A new tab on this database with a query on a label, edge type or property, run right away. */
  async function starter({ kind, label, key }) {
    let text;
    if (!kind) {
      text = `MATCH (?n)\nWHERE ?n.${key} IS NOT NULL\nRETURN ?n, ?n.${key}\nLIMIT 100`;
    } else if (key) {
      text = kind === "node"
        ? `MATCH (?n :${label})\nWHERE ?n.${key} IS NOT NULL\nRETURN ?n, ?n.${key}\nLIMIT 100`
        : `MATCH (?from)-[?edge :${label}]->(?to)\nWHERE ?edge.${key} IS NOT NULL\nRETURN ?from, ?edge, ?to, ?edge.${key}\nLIMIT 100`;
    } else {
      // Its most common properties as columns, so the grid shows the data, not just ids.
      const props = (await dbs.sampleProperties(db, kind, label).catch(() => []))
        .map((p) => p.key).filter((k) => IDENT.test(k)).slice(0, COLS);
      text = kind === "node"
        ? `MATCH (?n :${label})\nRETURN ?n${props.map((k) => `, ?n.${k}`).join("")}\nLIMIT 100`
        : `MATCH (?from)-[?edge :${label}]->(?to)\nRETURN ?from, ?edge, ?to${props.map((k) => `, ?edge.${k}`).join("")}\nLIMIT 100`;
    }
    actions.run("openQueryOn", db, { text, run: true });
  }

  function openIndex(x) {
    const text = x.type === "BM25"
      ? `CALL BM25_SEARCH("${x.name}", "search terms", 10) YIELD ?object, ?score\nRETURN ?object, ?object.${x.property}, ?score`
      : x.type === "TEXT"
        ? `CALL TEXT_SEARCH("${x.name}", "search text", "prefix") YIELD ?object, ?match\nRETURN ?object, ?object.${x.property}, ?match\nLIMIT 20`
        : "SHOW INDEX";
    actions.run("openQueryOn", db, { text });
  }

  async function copy(text) {
    try {
      await navigator.clipboard.writeText(text);
      toast("Copied", "check");
    } catch {
      toast("Could not copy", "alert");
    }
  }

  refresh();
  dbs.onChange(refresh);
}

const fmt = (n) => Number(n).toLocaleString("en-US");
