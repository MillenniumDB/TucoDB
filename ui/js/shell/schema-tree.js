// The Explorer's tree: rows with a caret, an icon, a name and a note on the right, indented with a
// guide line per level. db-list.js draws one database per top row; this module draws what is in it:
//
//   ▾ family
//     18 nodes · 40 edges · 120 KB
//     ▾ Node labels            3
//       ▾ Person              18
//           ⚷ age            int
//           ⚷ name        string
//     ▾ Edge types             6
//       › Father              11
//     ▾ Indexes                1      only if there are any (schema-indexes.js)
//       ▾ Nodes                1
//         ▾ Text               1
//             name_text     name
//
// Properties are sampled from up to 200 nodes or edges (types, and the share that has each).
// Click a row to expand it. The ▷ button on hover (or Enter) opens a new tab that runs a query on it.
// Arrows move between rows; Left and Right collapse and expand.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { contextMenu, h, toast } from "../dom.js";
import { edgeLine, learnTypes, lookOf } from "../edge-colors.js";
import { size } from "../files.js";
import { plural } from "../format.js";
import { icon } from "../icons.js";
import { isPlain, matchLabel, property } from "../mql-names.js";
import { INDEX_GROUPS, aboutIndexes, byTarget, createMenu, indexMenu, indexRow, searchText } from "./schema-indexes.js";

const PAGE = 4096; // bytes of a page of a .db
const COLS = 6; // properties a label's query returns as columns
const RUN = { icon: "play", label: "Run a query on it" };
const COPY = { icon: "copy", label: "Copy query" };

/**
 * One tree row. id: unique in the tree (to keep focus across redraws). meta: short grey text (or nodes)
 * on the right, which gives way first when the sidebar is narrow (the name wins); title has it in full.
 * icon: the name of one, or an element.
 * expanded: true/false for rows that expand (with onToggle), undefined for leaves.
 * onOpen, with action { icon, label, state }: a button shown on hover or focus (in place of meta), and
 * Enter. state "busy" turns its icon, "done" makes it green; both keep it in view.
 */
export function treeRow({ id, depth, icon: ic, name, meta, title, kind = "", expanded, onToggle, onOpen, action, extra = [], onMenu, onKeydown }) {
  // A hover button: not focusable (the row is), and its click is not a toggle of the row.
  const act = ({ icon: name, label, state = "" }, fn) => h("button", {
    type: "button", class: `tree-act ${state}`.trim(), tabindex: -1, title: label, "aria-label": label,
    onClick: (e) => { e.stopPropagation(); fn(); },
  }, icon(name));
  const canExpand = expanded !== undefined;
  const el = h("div", {
    class: `tree-row ${kind}`.trim(), role: "treeitem", tabindex: 0,
    "aria-level": depth + 1, "aria-expanded": canExpand ? String(expanded) : null, title: title ?? null,
    "aria-level": depth + 1, data: { id }, style: { "--depth": depth },
    onClick: () => onToggle?.(),
    onContextmenu: onMenu ?? null,
    onKeydown: onKeydown ?? null,
  },
  h("span", { class: `tree-caret${expanded ? " open" : ""}` }, canExpand ? icon("chevR") : null),
  ic ? (typeof ic === "string" ? icon(ic) : ic) : null,
  h("span", { class: "tree-name", text: name }),
  meta ? h("span", { class: "tree-meta" }, meta) : null,
  // The row's actions, together at its end: the extra ones, then the main one (▷) last.
  onOpen && action ? h("span", { class: "tree-acts" }, extra.map((x) => act(x, x.onClick)), act(action, onOpen)) : null);
  el._open = onOpen;
  el._toggle = canExpand ? onToggle : null;
  el._expanded = expanded;
  return el;
}

/** Placeholder rows while something loads: grey bars that shimmer, indented like rows at `depth`. */
export function treeSkeleton(depth, n = 3) {
  const widths = [62, 44, 54, 38];
  return Array.from({ length: n }, (_, i) =>
    h("div", { class: "tree-skel", "aria-hidden": "true", style: { "--depth": depth } },
      h("span", { class: "bar ic-bar" }), h("span", { class: "bar", style: { width: `${widths[i % widths.length]}%` } })));
}

const reduceMotion = matchMedia("(prefers-reduced-motion: reduce)");
const LEAVE_MS = 120;
const swaps = new WeakMap(); // list -> pending swap timer

/**
 * Replace a tree's rows, animated: rows that go (by data-id) fold away first, rows that come in
 * unfold one after another. focusId: the row to focus afterwards (focus is kept across redraws).
 */
export function swapRows(list, rows, focusId) {
  clearTimeout(swaps.get(list));
  const ids = (els) => new Set(els.map((e) => e.dataset?.id).filter(Boolean));
  const before = ids([...list.children]);
  const after = ids(rows);
  const animate = before.size > 0 && !reduceMotion.matches;
  const leaving = animate ? [...list.children].filter((e) => e.dataset?.id && !after.has(e.dataset.id)) : [];

  const apply = () => {
    swaps.delete(list);
    list.replaceChildren(...rows);
    if (animate) {
      let i = 0;
      for (const r of rows) {
        if (!r.dataset?.id || before.has(r.dataset.id)) continue;
        r.style.setProperty("--i", Math.min(i++, 10));
        r.classList.add("tree-enter");
        r.addEventListener("animationend", () => r.classList.remove("tree-enter"), { once: true });
      }
    }
    if (focusId) list.querySelector(`.tree-row[data-id="${CSS.escape(focusId)}"]`)?.focus();
  };

  if (!leaving.length) { apply(); return; }
  for (const e of leaving) e.classList.add("tree-leave");
  swaps.set(list, setTimeout(apply, LEAVE_MS));
}

/** A line of text in the tree (loading, empty, error), indented like a row at `depth`. */
export function treeNote(depth, text, { spinner = false } = {}) {
  return h("div", { class: "tree-note", style: { "--depth": depth } }, spinner && h("span", { class: "spinner" }), h("span", { text }));
}

/** Keyboard for a container of tree rows: arrows move, Left/Right collapse and expand, Enter opens. */
export function treeKeys(e) {
  const rows = [...e.currentTarget.querySelectorAll(".tree-row")];
  const i = rows.indexOf(document.activeElement);
  if (i < 0) return;
  const el = rows[i];
  let to = null;
  if (e.key === "ArrowDown") to = rows[i + 1];
  else if (e.key === "ArrowUp") to = rows[i - 1];
  else if (e.key === "ArrowRight" && el._toggle && !el._expanded) el._toggle();
  else if (e.key === "ArrowRight" && el._expanded) to = rows[i + 1];
  else if (e.key === "ArrowLeft" && el._toggle && el._expanded) el._toggle();
  else if (e.key === "ArrowLeft") to = rows.slice(0, i).reverse().find((r) => +r.getAttribute("aria-level") < +el.getAttribute("aria-level"));
  else if (e.key === "Enter") { if (el._open) el._open(); else el._toggle?.(); }
  else return;
  e.preventDefault();
  to?.focus();
}

/**
 * The schema rows under each database. redraw() is called when something loads or toggles.
 * rows(db, depth) returns the rows for db, starting at `depth`; stats(db), the grey text for its own row.
 */
export function createSchemaRows({ redraw }) {
  const state = new WeakMap(); // db -> { promise, data, error, open: Set, samples: Map }

  function stateOf(db) {
    let s = state.get(db);
    if (!s) state.set(db, (s = { open: new Set(["labels", "edges", "indexes", ...INDEX_GROUPS]) }));
    const promise = dbs.schema(db); // a new promise after a write: read it again
    if (s.promise !== promise) {
      Object.assign(s, { promise, data: null, error: null, samples: new Map() });
      promise.then((d) => { if (s.promise === promise) { s.data = d; s.stats = d.stats; redraw(); } },
        (err) => { if (s.promise === promise) { s.error = err; redraw(); } });
    }
    return s;
  }

  function rows(db, depth) {
    if (dbs.trouble(db) && !state.get(db)?.data) return []; // nothing read yet, and nothing can be now
    const s = stateOf(db);
    if (s.error) return [treeNote(depth, `Could not read the schema: ${s.error.message.split("\n")[0]}`)];
    if (!s.data) return treeSkeleton(depth, 2);
    const { nodeLabels, edgeLabels, indexes } = s.data;
    learnTypes(db, edgeLabels);

    const out = [];
    const toggle = (key) => { if (s.open.has(key)) s.open.delete(key); else s.open.add(key); redraw(); };
    const id = (key) => `${db.ref}/${key}`;

    // Both groups always show, even with none: a database with no labels can still hold nodes.
    for (const [group, title, kind, list] of [["labels", "Node labels", "node", nodeLabels], ["edges", "Edge types", "edge", edgeLabels]]) {
      const open = s.open.has(group);
      out.push(treeRow({ id: id(group), depth, name: title, meta: plural(list.length, kind === "node" ? "label" : "type"), kind: "group", expanded: open, onToggle: () => toggle(group) }));
      if (!open) continue;
      for (const { name, count } of list) {
        const key = `${kind}:${name}`;
        const isOpen = s.open.has(key);
        const spec = { kind, label: name };
        out.push(treeRow({
          id: id(key), depth: depth + 1, icon: kind === "node" ? "tag" : edgeLine(lookOf(db, name)), name, meta: amount(count, kind), kind,
          title: `${name}: ${fmt(count)} ${kind === "node" ? "nodes" : "edges"}`, expanded: isOpen,
          onToggle: () => toggle(key), ...queryActions(db, spec, name),
        }));
        if (isOpen) out.push(...properties(db, s, kind, name, depth + 2));
      }
    }
    if (indexes.length) {
      const open = s.open.has("indexes");
      out.push(treeRow({ id: id("indexes"), depth, name: "Indexes", meta: plural(indexes.length, "index", "indexes"), kind: "group", expanded: open, onToggle: () => toggle("indexes") }));
      const group = (key, at, kind, { label, icon: ic, list }) => {
        out.push(treeRow({ id: id(key), depth: at, kind, icon: ic, name: label, meta: plural(list.length, "index", "indexes"), expanded: s.open.has(key), onToggle: () => toggle(key) }));
        return s.open.has(key);
      };
      if (open) for (const target of byTarget(indexes)) {
        if (!group(target.key, depth + 1, "index-target", target)) continue;
        for (const type of target.types) {
          if (!group(type.key, depth + 2, "index-type", type)) continue;
          for (const x of type.list) out.push(treeRow({ id: id(`index/${x.name}`), depth: depth + 3, kind: "index", ...indexRow(x), ...queryActions(db, () => searchText(db, x), x.name, x.name, indexMenu(db, x)) }));
        }
      }
    }
    return out;
  }

  /** The sampled properties of a label or edge type, read when first expanded. */
  function properties(db, s, kind, label, depth) {
    const key = `${kind}:${label}`;
    if (!s.samples.has(key) && dbs.trouble(db)) return [];
    if (!s.samples.has(key)) {
      s.samples.set(key, null); // reading
      const samples = s.samples;
      dbs.sampleProperties(db, kind, label)
        .then((list) => samples.set(key, list), () => samples.set(key, []))
        .then(redraw);
    }
    const props = s.samples.get(key);
    if (!props) return treeSkeleton(depth, 3);
    const noun = kind === "node" ? "nodes" : "edges";
    return props.map((p) => {
      const pct = Math.round(p.share * 100);

      return treeRow({
        id: `${db.ref}/${key}.${p.key}`, depth, icon: "key", name: p.key, kind: "prop",
        meta: p.types[0] + (p.types.length > 1 ? ` +${p.types.length - 1}` : "") + (p.share < 1 ? ` · ${pct}%` : ""),
        title: `${p.key}: ${p.types.join(" or ")}, in ${pct}% of the sampled ${noun}${aboutIndexes(s.data.indexes, kind, p.key)}`,
        ...queryActions(db, { kind, label, key: p.key }, p.key, undefined, createMenu(db, s.data.indexes, kind, p)),
      });
    });
  }

  /** What a database holds and the size of its file: { parts, about }, or null if nobody has opened it yet. */
  function stats(db) {
    if (state.has(db) && !dbs.trouble(db)) stateOf(db); // up to date, also while its row is closed
    const now = state.get(db)?.stats;
    if (!now) return null;
    const bytes = size(Number(now.pageCount) * PAGE);
    return {
      parts: [amount(now.nodeCount, "node"), amount(now.edgeCount, "edge"), bytes],
      about: `${plural(Number(now.nodeCount), "node")} and ${plural(Number(now.edgeCount), "edge")}. Its file takes ${bytes}`,
    };
  }

  return { rows, stats };
}

/**
 * A row's actions on a query: ▷ (and Enter) opens a new tab on db that runs it, the copy button copies
 * it; the right-click menu has both, plus Copy name and more. getText() builds the query (it may sample).
 */
export function queryActions(db, getText, name, title, more = []) {
  if (typeof getText !== "function") {
    const spec = getText;
    getText = () => starterText(db, spec);
    title ??= starterTitle(spec);
  }
  const run = async () => actions.run("openQueryOn", db, { text: await getText(), run: true, title });
  const copyQuery = async () => copy(await getText());
  return {
    onOpen: run, action: RUN, extra: [{ ...COPY, onClick: copyQuery }],
    onMenu: (e) => contextMenu(e, [
      { icon: "play", label: "Run a query on it", kbd: "Enter", onClick: run },
      { icon: "copy", label: "Copy query", onClick: copyQuery },
      { icon: "tag", label: "Copy name", onClick: () => copy(name) },
      ...more,
    ]),
  };
}

/** Its tab's title, as an MQL pattern: (:Doc), [:Father], (:Doc).meta, [:Father].since. */
function starterTitle({ kind, label, key }) {
  return (kind === "node" ? `(:${label})` : `[:${label}]`) + (key ? `.${key}` : "");
}

/** The query on a label, edge type or property that its row's ▷ runs (and copy copies). */
async function starterText(db, { kind, label, key }) {
  const v = kind === "node" ? "?n" : "?edge";
  // Its most common properties as columns, so the grid shows the data, not just ids.
  const keys = key ? [key] : (await dbs.sampleProperties(db, kind, label).catch(() => []))
    .map((p) => p.key).filter(isPlain).slice(0, COLS);
  const columns = [...(kind === "node" ? [v] : ["?from", v, "?to"]), ...keys.map((k) => property(v, k))];
  return `${matchLabel(kind, label, v, { from: "?from", to: "?to" }, key)}\nRETURN ${columns.join(", ")}\nLIMIT 100`;
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast("Copied", "check");
  } catch {
    toast("Could not copy", "alert");
  }
}

const fmt = (n) => Number(n).toLocaleString("en-US");
/** 12.3k, 1.2M: counts that fit a narrow sidebar (the row's title has the exact one). */
/** "3 nodes", "1.2M edges" */
const amount = (n, word) => `${compact(n)} ${word}${Number(n) === 1 ? "" : "s"}`;
const compact = (n) => Intl.NumberFormat("en-US", { notation: "compact", maximumFractionDigits: 1 }).format(Number(n));
