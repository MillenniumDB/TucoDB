// Status bar: the active tab's database (on Home, how many are loaded).

import * as dbs from "../dbs.js";
import { h } from "../dom.js";

export function initStatus() {
  const bar = document.getElementById("status");
  const database = h("span");
  bar.append(database);

  const draw = () => {
    const db = dbs.getCurrent();
    const count = dbs.all().length;
    const trouble = db && dbs.trouble(db);
    database.replaceChildren(h("span", { class: !db ? "dot idle" : trouble ? "dot bad" : "dot" }),
      db ? `${[db.name, dbs.placeOf(db), trouble].filter(Boolean).join(" · ")}${count > 1 ? ` · ${count} open` : ""}`
        : count ? `${count} database${count > 1 ? "s" : ""} open` : "No database");
  };
  draw();
  dbs.onChange(draw);
}
