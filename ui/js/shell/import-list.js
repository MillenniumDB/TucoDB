// The review step of the Import data drawer: every database about to be loaded, one row each,
// with a name the user can change. Then, after Import, each row shows how its load went.
//
//   review    rows are editable; Import is enabled when every name is valid and unique
//   running   rows load one after another: spinner, then ✓ with a summary or ✗ with the error
//   finished  Done closes the drawer and clears the list

import * as dbs from "../dbs.js";
import { button, h } from "../dom.js";
import { ACCEPT, browserLimit, check, size } from "../files.js";
import { duration, plural } from "../format.js";
import { icon } from "../icons.js";

const KINDS = {
  db: { badge: "DB", detail: (f) => `${f.name} · ${size(f.size)} · opened in place` },
  qm: { badge: "QM", detail: (f) => `${f.name} · ${size(f.size)} · imported in memory` },
  empty: { badge: "NEW", detail: () => "Empty database · in memory" },
};

// The same, when they go to a server.
const ON_SERVER = {
  db: (f) => `${f.name} · ${size(f.size)} · will be uploaded`,
  qm: (f) => `${f.name} · ${size(f.size)} · will be uploaded`,
  empty: () => "Empty database",
};

/** target() is the server they go to, or null for the browser. onChange() fires when rows come or go or the phase changes; onDone() when Done is pressed. */
export function createImportList({ target, onChange, onDone }) {
  let rows = [];
  let rejected = [];
  let phase = "review";

  const picker = h("input", { type: "file", multiple: true, accept: ACCEPT, hidden: true,
    onChange: () => { addFiles([...picker.files]); picker.value = ""; } });
  const heading = h("b", { class: "grow" });
  const addBtns = h("div", { class: "imp-add" },
    button({ label: "Add files", icon: "upload", size: "sm", onClick: () => picker.click() }),
    button({ label: "Empty database", icon: "plus", size: "sm", onClick: () => addEmpty() }));
  const list = h("div", { class: "imp-list", role: "list" });
  const rejectedBox = h("div", { class: "imp-rejected", hidden: true });
  const el = h("div", { class: "imp" }, h("div", { class: "imp-head" }, heading), list, addBtns, picker, rejectedBox);

  const importBtn = button({ label: "Import", variant: "primary", onClick: () => start() });
  const cancelBtn = button({ label: "Cancel", class: "btn outline", onClick: () => reset() });
  const doneBtn = button({ label: "Done", variant: "primary", onClick: () => onDone() });
  const footNote = h("span", { class: "imp-foot-note" });
  const foot = h("div", { class: "imp-foot" }, footNote, cancelBtn, importBtn, doneBtn);

  function makeRow(kind, file) {
    const others = rows.map((r) => r.input.value);
    const input = h("input", { class: "input sm imp-name", type: "text", spellcheck: "false", "aria-label": "Database name",
      value: dbs.suggestName(file ? dbs.baseName(file) : "scratch", others, target()) });
    const row = { kind, file, input, state: "ready" };
    row.msg = h("small", { class: "imp-msg" });
    row.status = h("span", { class: "imp-status" });
    row.removeBtn = button({ icon: "x", size: "sm", title: "Remove from the list", onClick: () => {
      rows = rows.filter((r) => r !== row);
      update();
    } });
    row.el = h("div", { class: "imp-row", role: "listitem" },
      h("span", { class: `imp-kind ${kind}`, text: KINDS[kind].badge }),
      h("div", { class: "imp-main" }, input, row.msg),
      row.status, row.removeBtn);
    input.addEventListener("input", validate);
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") { e.preventDefault(); if (!importBtn.disabled) start(); }
    });
    return row;
  }

  function addFiles(files) {
    if (phase === "finished") reset();
    if (phase !== "review") return false; // busy: the caller says so
    const { accepted, rejected: bad } = check(files);
    const added = accepted.map(({ file, kind }) => {
      const row = makeRow(kind, file);
      rows.push(row); // one at a time, so each suggested name sees the ones before it
      return row;
    });
    rejected = [...rejected, ...bad];
    update();
    added[0]?.input.focus();
    added[0]?.input.select();
    return true;
  }

  function addEmpty() {
    if (phase === "finished") reset();
    if (phase !== "review") return false;
    const row = makeRow("empty");
    rows.push(row);
    update();
    row.input.focus();
    row.input.select();
    return true;
  }

  /** Check every name against the loaded databases and the other rows; returns true if all pass. */
  function validate() {
    let ok = rows.length > 0;
    const server = target();
    for (const row of rows) {
      const others = rows.filter((r) => r !== row).map((r) => r.input.value);
      const error = (!server && row.file && browserLimit(row.file)) || dbs.nameError(row.input.value, { others, server });
      row.el.classList.toggle("bad", !!error);
      row.msg.textContent = error || (server ? ON_SERVER[row.kind](row.file) : KINDS[row.kind].detail(row.file));
      if (error) ok = false;
    }
    importBtn.disabled = !ok;
    return ok;
  }

  async function start() {
    if (phase !== "review" || !validate()) return;
    phase = "running";
    update();
    const server = target();
    for (const row of rows) {
      setState(row, "loading", row.kind === "qm" ? "Importing…" : row.kind === "empty" ? "Creating…" : server ? "Uploading…" : "Opening…");
      update();
      try {
        const { summary } = await dbs.load({ kind: row.kind, file: row.file, name: row.input.value, server });
        if (summary?.parsingErrors) {
          setState(row, "warn", `${loaded(summary)}, ${plural(summary.parsingErrors, "line")} skipped`);
          row.msg.title = summary.errorMessages.join("\n");
        } else {
          setState(row, "done", summary ? loaded(summary) : row.kind === "empty" ? "Created" : server ? "Uploaded" : "Opened");
        }
      } catch (err) {
        setState(row, "failed", err.message);
      }
    }
    phase = "finished";
    update();
    doneBtn.focus();
  }

  const loaded = (s) => `${plural(s.nodeCount, "node")}, ${plural(s.edgeCount, "edge")} in ${duration(s.totalSecs * 1000)}`;

  function setState(row, state, text) {
    row.state = state;
    row.el.dataset.state = state;
    row.msg.textContent = text;
    const icons = { done: "check", warn: "alert", failed: "alert" };
    row.status.replaceChildren(state === "loading" ? h("span", { class: "spinner" }) : icons[state] ? icon(icons[state]) : "");
  }

  function update() {
    const editing = phase === "review";
    for (const row of rows) {
      row.input.readOnly = !editing;
      row.removeBtn.hidden = !editing;
    }
    list.replaceChildren(...rows.map((r) => r.el));
    addBtns.hidden = !editing;
    heading.textContent = editing ? `${plural(rows.length, "database")} to load`
      : phase === "running" ? "Loading…" : "Finished";

    rejectedBox.hidden = !rejected.length;
    rejectedBox.replaceChildren(icon("ban"), h("div", {},
      h("b", { text: `Not added: ${plural(rejected.length, "file")}` }),
      ...rejected.map(({ file, reason }) => h("span", { text: `${file.name} ${reason}` }))));

    cancelBtn.hidden = importBtn.hidden = !editing;
    doneBtn.hidden = phase !== "finished";
    importBtn.textContent = rows.length > 1 ? `Import ${rows.length}` : "Import";
    const failed = rows.filter((r) => r.state === "failed").length;
    const done = rows.filter((r) => r.state === "done" || r.state === "warn").length;
    footNote.textContent = phase === "running" ? `${done + failed + 1} of ${rows.length}`
      : phase === "finished" ? (failed ? `${done} loaded, ${failed} failed` : `${plural(done, "database")} loaded`) : "";
    footNote.hidden = !footNote.textContent;
    if (editing) validate();
    onChange();
  }

  function reset() {
    rows = [];
    rejected = [];
    phase = "review";
    update();
  }

  return {
    el,
    foot,
    addFiles,
    addEmpty,
    reset,
    /** The target changed: check the names again. */
    validate: () => { if (phase === "review") validate(); },
    /** True while the list has something to show (rows, or files that were turned away). */
    get active() { return rows.length > 0 || rejected.length > 0 || phase !== "review"; },
    get phase() { return phase; },
  };
}
