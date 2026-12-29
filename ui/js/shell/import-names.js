// The second screen of the Import data drawer: a name for each database about to be made. Then, after
// Import, the same screen shows how each one went.
//
//   off       the first screen is showing (import.js)
//   review    names can be changed; Import is enabled when each is valid, free there and unique
//   running   they load one after another: how far it is, then ✓ with a summary or ✗ with the error. Each
//             can be cancelled, also while it waits
//   finished  each one that loaded has an Open button
//
// A sample brings its queries too, as a collection of snippets for its new database.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, h, toast } from "../dom.js";
import { duration, plural } from "../format.js";
import { icon } from "../icons.js";
import * as samples from "../samples.js";
import { size } from "../files.js";
import * as servers from "../servers.js";
import { isServer, placeMark, placeTitle } from "./place.js";

const LOADING = { qm: "Importing…", db: "Opening…", empty: "Creating…" };
/** What each kind is doing while it loads there. */
export const loadingText = (kind, { server, temporary }) => (kind !== "db" ? LOADING[kind] : server ? "Uploading…" : temporary ? LOADING.db : "Copying…");

/** What an import is doing: { text, part } from its progress (dbs.load). part: of the whole, 0 to 1. */
function stage({ phase, done, total }) {
  const part = total ? done / total : 1;
  if (phase === "upload") return part < 1 ? { text: `Uploading ${size(done)} of ${size(total)}`, part } : { text: "Building it on the server…", part, sent: true };
  // In the browser, reading takes about as long as building.
  return phase === "read" ? { text: `Reading ${size(done)} of ${size(total)}`, part: part / 2 } : { text: part < 1 ? `Building, step ${done + 1} of ${total}` : "Finishing…", part: 0.5 + part / 2 };
}

/** onChange(): the phase changed. onClose(): Done. onAgain(): back to the first screen, from scratch. isOpen(): the drawer is. */
export function createImportNames({ onChange, onClose, onAgain, isOpen }) {
  let phase = "off";
  let place = null; // where they go (place.js)
  let to = null; // the server, if it is one
  let rows = []; // { item, input, msg, el, state, db }
  const typed = new Map(); // item.key -> the name the user wrote: kept when going back

  const el = h("div", { class: "imp-names" });
  const why = h("span", { class: "imp-why" });
  const backBtn = button({ label: "Back", class: "btn outline", onClick: () => set("off") });
  const importBtn = button({ label: "Import", variant: "primary", onClick: () => run() });
  const againBtn = button({ label: "Import more", class: "btn outline", onClick: () => onAgain() });
  const doneBtn = button({ label: "Done", variant: "primary", onClick: () => onClose() });
  const foot = h("div", { class: "imp-foot" }, backBtn, why, importBtn, againBtn, doneBtn);

  const placeName = () => to?.label ?? "this browser";

  function set(next) {
    phase = next;
    backBtn.hidden = importBtn.hidden = phase !== "review";
    againBtn.hidden = doneBtn.hidden = phase !== "finished";
    onChange();
  }

  /** Ask the names of items (import.js), to be made in a place. */
  function start(where, items) {
    place = where;
    to = isServer(where) ? where : null;
    rows = [];
    for (const item of items) { // one at a time, so each suggested name sees the ones before it
      const input = h("input", { class: "input", type: "text", spellcheck: "false", id: `imp-name-${rows.length}`,
        value: typed.get(item.key) ?? dbs.suggestName(item.base, rows.map((r) => r.input.value), to) });
      const msg = h("small", { class: "imp-msg", role: "alert" });
      input.addEventListener("input", () => { typed.set(item.key, input.value); validate(); });
      input.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); run(); } });
      rows.push({ item, input, msg, el: h("div", { class: "imp-name" },
        h("label", { for: input.id }, icon(item.icon), h("span", { text: item.from }), h("small", { text: item.detail })), input, msg) });
    }
    el.replaceChildren(
      h("div", { class: "imp-to" }, placeMark(place), h("span", {}, `${rows.length > 1 ? `${rows.length} databases` : "One database"} to `, h("b", { text: placeTitle(place) }))),
      ...rows.map((r) => r.el),
      // What becomes of the data is told on the first screen (import.js).
      h("p", { class: "drawer-note", text: to ? "Everyone with access to that server can use what you import." : "Nothing is uploaded." }));
    set("review");
    validate();
    rows[0]?.input.focus();
    rows[0]?.input.select();
  }

  /** Check every name against what is there and the other rows; returns whether all can be imported. */
  function validate() {
    let ok = true;
    for (const r of rows) {
      const others = rows.filter((x) => x !== r).map((x) => x.input.value);
      const error = dbs.nameError(r.input.value, { others, server: to });
      r.input.classList.toggle("bad", !!error);
      r.msg.textContent = error ?? "";
      if (error) ok = false;
    }
    const no = to && servers.noCreate(to);
    why.textContent = no ? `${to.label}: ${no}` : "";
    importBtn.disabled = !ok || !!no;
    importBtn.textContent = `Import${rows.length > 1 ? ` ${rows.length}` : ""} to ${placeName()}`;
    return !importBtn.disabled;
  }

  async function run() {
    if (phase !== "review" || !validate()) return;
    for (const r of rows) {
      r.name = r.input.value.trim();
      r.status = h("span", { class: "imp-status" });
      r.msg = h("small");
      r.stop = new AbortController();
      r.bar = h("div", { class: "imp-bar", role: "progressbar", "aria-label": `Importing ${r.name}`, "aria-valuemin": 0, "aria-valuemax": 100, hidden: true }, h("i"));
      r.cancel = button({ label: "Cancel", size: "sm", class: "btn sm outline", "aria-label": `Cancel ${r.name}`, onClick: () => cancel(r) });
      r.el = h("div", { class: "imp-result" }, r.status, h("span", {}, h("b", { text: r.name }), r.msg, r.bar), r.cancel);
      show(r, "waiting", "Waiting");
    }
    el.replaceChildren(...rows.map((r) => r.el));
    set("running");
    for (const [i, r] of rows.entries()) {
      if (r.stop.signal.aborted) continue;
      why.textContent = `${i + 1} of ${rows.length}`;
      show(r, "loading", to && r.item.file ? "Uploading…" : loadingText(r.item.kind, { server: to, temporary: place === "temp" }));
      try {
        const { summary } = await load(r);
        const text = [`${to ? "On" : "In"} ${placeName()}`, summary && loaded(summary), summary?.parsingErrors && `${plural(summary.parsingErrors, "line")} skipped`];
        show(r, summary?.parsingErrors ? "warn" : "done", text.filter(Boolean).join(" · "));
        if (summary?.parsingErrors) r.msg.title = summary.errorMessages.join("\n");
        r.el.append(button({ label: "Open", size: "sm", class: "btn sm outline", "aria-label": `Open ${r.name}`, onClick: () => {
          onClose();
          actions.run("openQueryOn", r.db);
        } }));
      } catch (err) {
        if (r.stop.signal.aborted && err.cancelled) show(r, "cancelled", "Cancelled");
        else show(r, "failed", err.message);
      }
    }
    const count = (state) => rows.filter((r) => r.state === state).length;
    const failed = count("failed"), cancelled = count("cancelled"), made = rows.length - failed - cancelled;
    why.textContent = [failed && `${failed} failed`, cancelled && `${cancelled} cancelled`].filter(Boolean).join(", ");
    typed.clear();
    set("finished");
    if (isOpen()) doneBtn.focus();
    else if (failed || made) toast(failed ? `Import finished: ${failed} of ${rows.length} failed` : `Imported ${plural(made, "database")} to ${placeName()}`, failed ? "alert" : "check", 4000);
  }

  function cancel(r) {
    r.stop.abort();
    if (r.state === "waiting") show(r, "cancelled", "Cancelled");
    else { r.cancel.disabled = true; r.msg.textContent = "Cancelling…"; }
  }

  function progress(r, now) {
    if (r.stop.signal.aborted) return;
    const { text, part, sent } = stage(now);
    r.msg.textContent = text;
    r.bar.hidden = false;
    r.bar.classList.toggle("busy", !!sent); // no way to know how far the server is
    r.bar.firstChild.style.width = `${100 * part}%`;
    r.bar.setAttribute("aria-valuenow", Math.round(100 * part));
    if (sent) r.cancel.hidden = true; // the server has it all and goes on by itself
  }

  async function load(r) {
    const { kind, sample, file } = r.item;
    const where = { name: r.name, server: to, temporary: place === "temp", signal: r.stop.signal, onProgress: (now) => progress(r, now) };
    const result = await (sample ? samples.create(sample, where) : dbs.load({ kind, file, ...where }));
    r.db = result.db;
    return result;
  }

  const loaded = (s) => `${plural(s.nodeCount, "node")}, ${plural(s.edgeCount, "edge")} in ${duration(s.totalSecs * 1000)}`;

  function show(r, state, text) {
    r.state = r.el.dataset.state = state;
    r.msg.textContent = text;
    r.bar.hidden = true;
    r.cancel.hidden = state !== "loading" && state !== "waiting";
    const mark = { done: "check", warn: "alert", failed: "alert", cancelled: "ban" }[state];
    r.status.replaceChildren(state === "loading" ? h("span", { class: "spinner" }) : mark ? icon(mark) : "");
  }

  function reset() {
    if (phase === "running" || phase === "off") return;
    typed.clear();
    set("off");
  }

  return {
    el, foot, start, reset,
    /** A server came or went: check again. */
    placesChanged: () => { if (phase === "review") validate(); },
    get phase() { return phase; },
  };
}
