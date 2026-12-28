// The second screen of the Import data drawer: a name for each database about to be made. Then, after
// Import, the same screen shows how each one went.
//
//   off       the first screen is showing (import.js)
//   review    names can be changed; Import is enabled when each is valid, free there and unique
//   running   they load one after another: spinner, then ✓ with a summary or ✗ with the error
//   finished  each one that loaded has an Open button
//
// A sample brings its queries too, as a collection of snippets for its new database.

import * as actions from "../actions.js";
import * as dbs from "../dbs.js";
import { button, h, toast } from "../dom.js";
import { duration, plural } from "../format.js";
import { icon } from "../icons.js";
import * as samples from "../samples.js";
import * as servers from "../servers.js";
import * as snippets from "../snippets.js";
import { placeMark } from "./place.js";

const LOADING = { qm: "Importing…", db: "Opening…", empty: "Creating…" };

/** onChange(): the phase changed. onClose(): Done. onAgain(): back to the first screen, from scratch. isOpen(): the drawer is. */
export function createImportNames({ onChange, onClose, onAgain, isOpen }) {
  let phase = "off";
  let to = null; // a server, or null for this browser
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

  /** What becomes of the data there. A .db file is copied to a server, but only read in this browser. */
  function notes() {
    const files = rows.filter((r) => r.item.kind === "db").length;
    const your = files > 1 ? "Your .db files" : "Your .db file";
    if (to) {
      return [
        files && `${your} will be copied to the server. Changes there don't reach the original.`,
        "Everyone with access to that server can use what you import.",
      ].filter(Boolean);
    }
    return [
      files && `${your} will be opened where ${files > 1 ? "they are" : "it is"}, not copied, and never changed: your edits stay in this page, and are lost when you close it.`,
      files === rows.length ? "Nothing is uploaded." : `Nothing is uploaded. ${files ? "The others" : "They"} live in memory until you close this page.`,
    ].filter(Boolean);
  }

  /** Ask the names of items (import.js), to be made on `server` (null: in this browser). */
  function start(server, items) {
    to = server;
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
      h("div", { class: "imp-to" }, placeMark(to), h("span", {}, `${rows.length > 1 ? `${rows.length} databases` : "One database"} to `, h("b", { text: to?.label ?? "This browser" }))),
      ...rows.map((r) => r.el),
      ...notes().map((text) => h("p", { class: "drawer-note", text })));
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
      r.el = h("div", { class: "imp-result" }, r.status, h("span", {}, h("b", { text: r.name }), r.msg));
      show(r, "waiting", "Waiting");
    }
    el.replaceChildren(...rows.map((r) => r.el));
    set("running");
    for (const [i, r] of rows.entries()) {
      why.textContent = `${i + 1} of ${rows.length}`;
      show(r, "loading", to && r.item.file ? "Uploading…" : LOADING[r.item.kind]);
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
        show(r, "failed", err.message);
      }
    }
    const failed = rows.filter((r) => r.state === "failed").length;
    why.textContent = failed ? `${failed} failed` : "";
    typed.clear();
    set("finished");
    if (isOpen()) doneBtn.focus();
    else toast(failed ? `Import finished: ${failed} of ${rows.length} failed` : `Imported ${plural(rows.length, "database")} to ${placeName()}`, failed ? "alert" : "check", 4000);
  }

  async function load(r) {
    const { kind, sample } = r.item;
    const file = sample ? await samples.fetchFile(sample) : r.item.file;
    const result = await dbs.load({ kind, file, name: r.name, server: to, sample: sample?.id, setup: sample?.setup });
    r.db = result.db;
    if (sample) snippets.addSampleCollection(r.name === sample.id ? sample.title : r.name, sample.examples, r.db);
    return result;
  }

  const loaded = (s) => `${plural(s.nodeCount, "node")}, ${plural(s.edgeCount, "edge")} in ${duration(s.totalSecs * 1000)}`;

  function show(r, state, text) {
    r.state = r.el.dataset.state = state;
    r.msg.textContent = text;
    const mark = { done: "check", warn: "alert", failed: "alert" }[state];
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
