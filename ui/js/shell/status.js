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
    database.replaceChildren(h("span", { class: db ? "dot" : "dot idle" }),
      db ? `${db.name} · ${db.storage === "file" ? "file" : "in memory"}${count > 1 ? ` · ${count} loaded` : ""}`
        : count ? `${count} database${count > 1 ? "s" : ""} loaded` : "No database");

    // Before the engine starts, guess from the page; after, ask the connection.
    const conn = dbs.connection();
    const instant = conn ? conn.cancelMidQuery : globalThis.crossOriginIsolated === true;
    cancel.title = instant ? "Stop interrupts a query while it runs"
      : "Stop takes effect between batches. Serve with --isolated to interrupt a query while it runs.";
    cancel.replaceChildren(icon("zap"), instant ? "Cancel: instant" : "Cancel: between batches");
  };
  draw();
  dbs.onChange(draw);
}
