// Explorer sidebar: a title, then the sections (sections.js): databases with their schema
// (db-list.js, schema-tree.js), history (history-list.js) and snippets (snippet-list.js).

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, empty, h } from "../dom.js";
import { initDbList } from "./db-list.js";
import { clearButton as historyClear, initHistoryList } from "./history-list.js";
import { section, stackSections } from "./sections.js";
import { connectDialog } from "./server-dialog.js";
import { initSnippetList, newCollectionButton } from "./snippet-list.js";

export function initSidebar() {
  const side = document.getElementById("side");

  // data-act: frame.js runs the action on click, and the drawer knows it as its toggle.
  const importBtn = button({ icon: "upload", size: "sm", title: "Import data", data: { act: "toggleImport" } });

  const connectBtn = button({ icon: "server", size: "sm", title: "Connect to a server", data: { act: "connectServer" } });
  actions.register("connectServer", (server) => connectDialog(server));

  const dbList = h("div", { class: "list" });
  const noDbs = empty({ icon: "db", text: "No databases yet" });
  const databases = section({ id: "databases", title: "Databases", weight: 2, body: [dbList, noDbs] });

  initDbList(dbList, (isEmpty) => {
    databases.setCount(dbs.all().length || null);
    noDbs.hidden = !isEmpty;
    importBtn.classList.toggle("ping", isEmpty); // nothing to query yet: point at the way in
  });
  const history = section({ id: "history", title: "History", actions: [historyClear()] });
  initHistoryList(history);
  const snippets = section({ id: "snippets", title: "Snippets", open: false, actions: [newCollectionButton()] });
  initSnippetList(snippets);

  const secs = h("div", { class: "side-secs" });
  side.append(
    h("div", { class: "side-head" }, h("h2", { text: "Explorer" }), connectBtn, importBtn),
    secs,
  );

  stackSections(secs, [databases, history, snippets]); // once in the page: the view needs its height
  return { databases, history, snippets };
}
