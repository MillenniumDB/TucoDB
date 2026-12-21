// Explorer sidebar: databases, schema, history and snippets. M1 builds the empty shell;
// later milestones fill each section through the handles this returns.

import * as dbs from "../dbs.js";
import { badge, button, dropZone, empty, h, section } from "../dom.js";
import { ACCEPT, handleFiles } from "../files.js";
import { icon } from "../icons.js";

export function initSidebar() {
  const side = document.getElementById("side");

  // data-act: frame.js runs the action on click, and the drawer knows it as its toggle.
  const importBtn = button({ icon: "upload", size: "sm", title: "Import data", data: { act: "toggleImport" } });

  const dbList = h("div", { class: "list" });
  const databases = section({
    title: "Databases",
    body: [dbList, dropZone({
      title: ["Drop a ", h("code", { text: ".db" }), " or ", h("code", { text: ".qm" }), " file here"],
      label: "Drop a .db or .qm file here, or click to select one",
      lines: ["or click to browse"],
      accept: ACCEPT,
      onFiles: handleFiles,
    })],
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
    h("div", { class: "side-head" }, h("h2", { text: "Explorer" }), importBtn),
    h("div", { class: "side-search" },
      h("label", { class: "input-ic" }, icon("search"), h("input", { class: "input", type: "search", placeholder: "Filter", "aria-label": "Filter explorer" }))),
    h("div", { class: "side-scroll" }, databases.el, schema.el, history.el, snippets.el),
  );

  return { databases, schema, history, snippets };
}
