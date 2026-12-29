// Pieces that the dialogs about databases and indexes share (db-actions.js, index-dialogs.js).

import { button, h } from "../dom.js";
import { icon } from "../icons.js";

export const trashBadge = () => h("span", { class: "dialog-badge" }, icon("trash"));

/** Cancel and the button that goes on; more: something at their left. */
export const foot = (done, action, more = null) => h("div", { class: "dialog-foot" },
  more, button({ label: "Cancel", class: "btn outline", onClick: () => done(null) }), action);

/** A row that offers a way to keep what is about to go. onClick(row, show): show(icon, title, text) changes it. */
export function keepRow(name, title, text, onClick) {
  const row = h("button", { type: "button", class: "keep-row" });
  const show = (ic, t, x) => row.replaceChildren(icon(ic), h("span", {}, h("b", { text: t }), h("small", { text: x })));
  show(name, title, text);
  row.addEventListener("click", () => onClick(row, show));
  return row;
}

/**
 * A keepRow for something that takes a while: run({ signal, onProgress(text) }) resolves to { title, text }
 * for the row. Meanwhile it has a button to cancel it, which leaves it as it was. onBusy(): it started or
 * ended. Returns { el, busy, stop() }.
 */
export function workRow({ icon: name, title, text, working }, run, onBusy) {
  let going = null;
  const cancel = button({ icon: "x", title: "Cancel", class: "keep-cancel", onClick: () => going?.abort() });
  const row = keepRow(name, title, text, async (_, show) => {
    const mine = going = new AbortController();
    const set = (busy) => { row.disabled = busy; el.classList.toggle("busy", busy); onBusy?.(); };
    row.classList.remove("ok");
    show("download", working, "");
    set(true);
    try {
      const end = await run({ signal: mine.signal, onProgress: (t) => { if (going === mine) show("download", working, t); } });
      row.classList.add("ok");
      show("check", end.title, end.text);
    } catch (err) {
      if (mine.signal.aborted) show(name, title, text);
      else show("alert", "It could not be done", err.message);
    }
    going = null;
    set(false);
  });
  const el = h("div", { class: "keep-work" }, row, cancel);
  return { el, get busy() { return !!going; }, stop: () => going?.abort() };
}
