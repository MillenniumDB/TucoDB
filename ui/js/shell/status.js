// Status bar: the active tab's database (on Home, how many are loaded), and whether Stop interrupts a query mid-batch.

import * as dbs from "../dbs.js";
import { h } from "../dom.js";
import { icon } from "../icons.js";

export function initStatus() {
  const bar = document.getElementById("status");
  const database = h("span");
  const cancel = h("span");
  bar.append(database, h("span", { class: "grow" }), cancel);

  const draw = () => {
    const db = dbs.getCurrent();
    const count = dbs.all().length;
    const trouble = db && dbs.trouble(db);
    database.replaceChildren(h("span", { class: !db ? "dot idle" : trouble ? "dot bad" : "dot" }),
      db ? `${[db.name, dbs.placeOf(db), trouble].filter(Boolean).join(" · ")}${count > 1 ? ` · ${count} open` : ""}`
        : count ? `${count} database${count > 1 ? "s" : ""} open` : "No database");

    // Before the engine starts, guess from the page; after, ask the connection.
    const conn = dbs.connection();
    const instant = db ? db.cancelMidQuery : conn ? conn.cancelMidQuery : globalThis.crossOriginIsolated === true;
    cancel.title = instant ? "Stop interrupts a query while it runs"
      : "Stop takes effect between batches. Open the page from a TucoDB server to interrupt a query while it runs.";
    cancel.replaceChildren(icon("zap"), instant ? "Cancel: instant" : "Cancel: between batches");
  };
  draw();
  dbs.onChange(draw);
}
