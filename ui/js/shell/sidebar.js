// Explorer sidebar: databases, schema, history and snippets. M1 builds the empty shell;
// later milestones fill each section through the handles this returns.

import * as dbs from "../dbs.js";
import { button, empty, h, section } from "../dom.js";
import { icon } from "../icons.js";
import { initDbList } from "./db-list.js";

export function initSidebar() {
  const side = document.getElementById("side");

  // data-act: frame.js runs the action on click, and the drawer knows it as its toggle.
  const importBtn = button({ icon: "upload", size: "sm", title: "Import data", data: { act: "toggleImport" } });

  const dbList = h("div", { class: "list" });
  const noDbs = empty({ icon: "db", text: "No databases yet. Import data or start an empty one." });
  const databases = section({ title: "Databases", body: [dbList, noDbs] });

  initDbList(dbList, (isEmpty) => {
    databases.setCount(dbs.all().length || null);
    noDbs.hidden = !isEmpty;
    importBtn.classList.toggle("ping", isEmpty); // nothing to query yet: point at the way in
  });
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
