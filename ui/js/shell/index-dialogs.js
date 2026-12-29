// What creates and deletes an index: creating opens its statement in a tab, for the user to change and
// run; deleting asks first and runs in the background, with a card while it lasts (tasks.js).

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, h, modal, toast } from "../dom.js";
import { icon } from "../icons.js";
import { foot, keepRow, trashBadge } from "./dialog-parts.js";
import { task } from "./tasks.js";

/** What each type is called and for. */
export const TYPES = {
  TEXT: { label: "Text", icon: "letters", text: "Finds words by how they start, or with typos" },
  BM25: { label: "BM25", icon: "ranked", text: "Ranks long texts by how well they match some words" },
};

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

/** Open the statement that creates an index of a type on a property of nodes or edges (target). indexes: those there are. */
export function createIndex(db, { type, property, target }, indexes) {
  const taken = new Set(indexes.map((x) => x.name));
  const base = `${property}_${type.toLowerCase()}`;
  let name = base;
  for (let i = 2; taken.has(name); i++) name = `${base}_${i}`;
  actions.run("openQueryOn", db, { text: createStatement({ type, name, property, target }), title: `Create ${name}` });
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
