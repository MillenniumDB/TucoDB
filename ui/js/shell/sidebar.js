// Explorer sidebar: databases, schema, history and snippets. M1 builds the empty shell;
// later milestones fill each section through the handles this returns.

import * as dbs from "../dbs.js";
import { badge, button, empty, h, section } from "../dom.js";
import { icon } from "../icons.js";

export function initSidebar() {
  const side = document.getElementById("side");

  // data-act: frame.js runs the action on click, and the drawer knows it as its toggle.
  const importBtn = button({ icon: "upload", size: "sm", title: "Import data", data: { act: "toggleImport" } });

  const dbList = h("div", { class: "list" });
  const noDbs = empty({ icon: "db", text: "No databases yet. Import data or start an empty one." });
  const databases = section({ title: "Databases", body: [dbList, noDbs] });

  // Click a database to run new queries against it.
  const drawDbs = () => {
    const current = dbs.getCurrent();
    const loaded = dbs.all();
    const pending = dbs.pending();
    databases.setCount(loaded.length || null);
    noDbs.hidden = loaded.length + pending.length > 0;
    importBtn.classList.toggle("ping", !loaded.length && !pending.length); // nothing to query yet: point at the way in
    dbList.replaceChildren(
      ...loaded.map((db) => h("button", {
        type: "button", class: "item", "aria-current": db === current ? "true" : null,
        title: db === current ? "Queries run here" : "Run queries here", onClick: () => dbs.setCurrent(db),
      }, icon("db"), h("span", { class: "grow", text: db.name }), badge(db.storage))),
      ...pending.map((job) => h("div", { class: "item loading", title: job.file.name },
        h("span", { class: "spinner", "aria-hidden": "true" }), h("span", { class: "grow", text: job.name }),
        h("span", { class: "muted", text: job.kind === "qm" ? "Importing…" : "Opening…" }))));
  };
  drawDbs();
  dbs.onChange(drawDbs);
  const schema = section({ title: "Schema", body: empty({ icon: "tree", text: "Open a database to see its labels, edge types and properties." }) });
  const history = section({ title: "History", open: false, body: empty({ icon: "history", text: "Queries you run appear here." }) });
  const snippets = section({ title: "Snippets", open: false, body: empty({ icon: "bookmark", text: "Save a query to reuse it later." }) });

  side.append(
    h("div", { class: "side-head" }, h("h2", { text: "Explorer" }), importBtn),
    h("div", { class: "side-search" },
      h("label", { class: "input-ic" }, icon("search"), h("input", { class: "input", type: "search", placeholder: "Filter", "aria-label": "Filter explorer" }))),
    h("div", { class: "side-scroll" }, databases.el, schema.el, history.el, snippets.el),
  );

  return { databases, schema, history, snippets };
}
