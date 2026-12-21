// Explorer sidebar: databases, schema, history and snippets. M1 builds the empty shell;
// later milestones fill each section through the handles this returns.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { badge, button, empty, h, menu, section } from "../dom.js";
import { icon } from "../icons.js";

export function initSidebar() {
  const side = document.getElementById("side");

  const addMenu = menu(button({ icon: "plus", size: "sm", title: "Add database" }), [
    { icon: "zap", label: "New in-memory database", hint: "Empty, lives in this tab", onClick: () => actions.run("newMemory") },
    { icon: "folder", label: "Open .db file…", hint: "Read locally, never uploaded", onClick: () => actions.run("openDb") },
    { icon: "upload", label: "Import QM…", hint: "Bulk-load nodes and edges", onClick: () => actions.run("importQm") },
  ], { align: "right" });

  const dbList = h("div", { class: "list" });
  const databases = section({
    title: "Databases",
    body: [dbList, h("div", { class: "drop" },
      icon("upload"),
      h("div", {}, "Drop a ", h("code", { text: ".db" }), " or ", h("code", { text: ".qm" }), " file here"),
      h("div", {}, "or ", h("b", { role: "button", tabindex: 0, onClick: () => actions.run("openDb") }, "browse")))],
  });

  // Click a database to run new queries against it.
  const drawDbs = () => {
    const current = dbs.getCurrent();
    const loaded = dbs.all();
    databases.setCount(loaded.length || null);
    dbList.replaceChildren(...loaded.map((db) => h("button", {
      type: "button", class: "item", "aria-current": db === current ? "true" : null,
      title: db === current ? "Queries run here" : "Run queries here", onClick: () => dbs.setCurrent(db),
    }, icon("db"), h("span", { class: "grow", text: db.name }), badge("memory"))));
  };
  drawDbs();
  dbs.onChange(drawDbs);
  const schema = section({ title: "Schema", body: empty({ icon: "tree", text: "Open a database to see its labels, edge types and properties." }) });
  const history = section({ title: "History", open: false, body: empty({ icon: "history", text: "Queries you run appear here." }) });
  const snippets = section({ title: "Snippets", open: false, body: empty({ icon: "bookmark", text: "Save a query to reuse it later." }) });

  side.append(
    h("div", { class: "side-head" }, h("h2", { text: "Explorer" }), addMenu),
    h("div", { class: "side-search" },
      h("label", { class: "input-ic" }, icon("search"), h("input", { class: "input", type: "search", placeholder: "Filter", "aria-label": "Filter explorer" }))),
    h("div", { class: "side-scroll" }, databases.el, schema.el, history.el, snippets.el),
  );

  return { databases, schema, history, snippets };
}
