// The dialogs that create and delete an index. Each runs in the background once confirmed, with a card
// while it lasts (tasks.js): a big index takes a while to build.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, h, modal, toast } from "../dom.js";
import { icon } from "../icons.js";
import { foot, keepRow, trashBadge } from "./dialog-parts.js";
import { picker } from "./picker.js";
import { task } from "./tasks.js";

/** What each type is called and for. */
export const TYPES = {
  TEXT: { label: "Text", icon: "letters", text: "Finds words by how they start, or with typos" },
  BM25: { label: "BM25", icon: "ranked", text: "Ranks long texts by how well they match some words" },
};
const LANGUAGES = [["none", "None"], ["en", "English"], ["es", "Spanish"]];

/** The statement that creates it. index: { type, name, property, target, options }, options as SHOW INDEX gives them. */
export function createStatement({ type, name, property, target, options = {} }) {
  const all = { property, ...(target === "edge" ? { target } : {}), ...options };
  const lines = Object.entries(all).map(([k, v]) => `  ${k}: ${typeof v === "string" ? JSON.stringify(v) : v}`);
  return `CREATE ${type} INDEX ${JSON.stringify(name)} WITH {\n${lines.join(",\n")}\n}`;
}

async function runTask(db, doing, text, done, what) {
  try {
    await task(doing, ({ signal }) => dbs.execute(db, text, { signal }));
    toast(done, "check", 3000);
  } catch (err) {
    toast(err.cancelled ? "Cancelled" : `Could not ${what}: ${err.message}`, err.cancelled ? "x" : "alert", 5000);
  }
}

/** Ask for an index on a property of nodes or edges (target), and create it. indexes: those there are. */
export async function createIndex(db, { property, target }, indexes) {
  const taken = new Set(indexes.map((x) => x.name));
  const free = (type) => {
    const base = `${property}_${type.toLowerCase()}`;
    for (let i = 1; ; i++) if (!taken.has(i > 1 ? `${base}_${i}` : base)) return i > 1 ? `${base}_${i}` : base;
  };
  let type = "TEXT", touched = false;
  const spec = await modal(`Create an index on ${property}`, (done) => {
    const name = h("input", { class: "input", type: "text", id: "index-name", spellcheck: "false" });
    const words = picker({ id: "index-words", value: "none", options: LANGUAGES.map(([value, label]) => ({ value, icon: "msg", label })) });
    const extra = h("div", { class: "dialog-more" }, h("label", { class: "dialog-label", for: "index-words", text: "Common words to ignore" }), words);
    const error = h("div", { class: "dialog-error", role: "alert", hidden: true });
    const value = () => ({ type, name: name.value.trim(), property, target, options: type === "BM25" && words.value !== "none" ? { stopwords: words.value } : {} });
    const ok = button({ label: "Create", variant: "primary", onClick: () => done(value()) });
    const query = button({ label: "Open as query", class: "btn ghost", onClick: () => done({ ...value(), open: true }) });
    const tiles = Object.entries(TYPES).map(([key, t]) => h("button", { type: "button", class: "tile", data: { type: key }, onClick: () => { type = key; draw(); } },
      icon(t.icon), h("span", {}, h("b", { text: t.label }), h("small", { text: t.text }))));
    const draw = () => {
      if (!touched) name.value = free(type);
      for (const t of tiles) t.setAttribute("aria-pressed", String(t.dataset.type === type));
      extra.hidden = type !== "BM25";
      const n = name.value.trim();
      const msg = !n ? "Give it a name" : taken.has(n) ? `There is already an index called ${n}` : null;
      ok.disabled = query.disabled = !!msg;
      error.hidden = !msg;
      error.textContent = msg ?? "";
    };
    name.addEventListener("input", () => { touched = true; draw(); });
    name.addEventListener("keydown", (e) => { if (e.key === "Enter" && !ok.disabled) { e.preventDefault(); ok.click(); } });
    draw();
    return [
      h("p", { text: `It covers every ${target} with that property, whatever its ${target === "edge" ? "type" : "label"}.` }),
      h("div", { class: "tiles index-types" }, tiles),
      h("label", { class: "dialog-label also-label", for: "index-name", text: "Name" }), name, error, extra,
      foot(done, ok, query)];
  });
  if (!spec) return;
  const text = createStatement(spec);
  if (spec.open) actions.run("openQueryOn", db, { text, title: `Index ${property}` });
  else await runTask(db, `Creating ${spec.name}`, text, `Created the index ${spec.name}`, `create ${spec.name}`);
}

/** Delete an index, once the user agrees. */
export async function deleteIndex(db, index) {
  const { name, type } = index;
  const ok = await modal(`Delete the index ${name}?`, (done) => [
    h("div", { class: "lose" }, h("b", { text: "Searches that use it" }), " will stop working",
      db.server ? [", for everyone who uses ", h("b", { text: db.server.label })] : "", ". Your data isn't touched."),
    keepRow("copy", "Copy the statement that creates it", "To make it again, with the same options", async (row, show) => {
      try { await navigator.clipboard.writeText(createStatement(index)); } catch { show("alert", "Could not copy it", "The browser didn't allow it"); return; }
      row.classList.add("ok");
      show("check", "Copied", "Run it in a query tab to have the index back");
    }),
    foot(done, button({ label: "Delete", variant: "danger", onClick: () => done(true) })),
  ], { badge: trashBadge() });
  if (ok) await runTask(db, `Deleting ${name}`, `DROP ${type} INDEX ${JSON.stringify(name)}`, `Deleted the index ${name}`, `delete ${name}`);
}
