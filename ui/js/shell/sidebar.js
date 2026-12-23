// Explorer sidebar: a title, the filter, then the sections (sections.js): databases with their schema
// (db-list.js, schema-tree.js), history (history-list.js) and snippets (filled later in M7).

import * as dbs from "../dbs.js";
import { button, empty, h } from "../dom.js";
import { icon } from "../icons.js";
import { initDbList } from "./db-list.js";
import { clearButton as historyClear, initHistoryList } from "./history-list.js";
import { section, stackSections } from "./sections.js";

export function initSidebar() {
  const side = document.getElementById("side");

  // data-act: frame.js runs the action on click, and the drawer knows it as its toggle.
  const importBtn = button({ icon: "upload", size: "sm", title: "Import data", data: { act: "toggleImport" } });

  const dbList = h("div", { class: "list" });
  const noDbs = empty({ icon: "db", text: "No databases yet",
    action: button({ label: "Import data", icon: "upload", size: "sm", variant: "outline", data: { act: "toggleImport" } }) });
  const databases = section({ id: "databases", title: "Databases", weight: 2, body: [dbList, noDbs] });

  initDbList(dbList, (isEmpty) => {
    databases.setCount(dbs.all().length || null);
    noDbs.hidden = !isEmpty;
    importBtn.classList.toggle("ping", isEmpty); // nothing to query yet: point at the way in
  });
  const history = section({ id: "history", title: "History", actions: [historyClear()] });
  initHistoryList(history);
  const snippets = section({ id: "snippets", title: "Snippets", open: false, body: empty({ icon: "bookmark", text: "Save a query to reuse it later." }) });

  const secs = h("div", { class: "side-secs" });
  side.append(
    h("div", { class: "side-head" }, h("h2", { text: "Explorer" }), importBtn),
    h("div", { class: "side-search" },
      h("label", { class: "input-ic" }, icon("search"), h("input", { class: "input", type: "search", placeholder: "Filter", "aria-label": "Filter explorer" }))),
    secs,
  );

  stackSections(secs, [databases, history, snippets]); // once in the page: the view needs its height
  return { databases, history, snippets };
}
