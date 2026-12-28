// Import data drawer. Opened by the upload button in the Explorer, the Home card and the
// "Import data…" item of each tab's database chip, or by dropping files anywhere on the page.
//
// Two steps: first pick files (or ask for an empty database, or load a sample at once), then review the list, name each
// database and import (shell/import-list.js).

import * as actions from "../actions.js";
import { button, drawer, dropZone, h, toast } from "../dom.js";
import * as servers from "../servers.js";
import { ACCEPT, FORMATS } from "../files.js";
import { icon } from "../icons.js";
import { createImportList } from "./import-list.js";
import { createSampleList } from "./samples.js";

export function initImport() {
  // Where to: the browser, or a server that takes new databases. Asked only when there is one.
  let target = null;
  const select = h("select", { class: "input", id: "import-target", onChange: () => setTarget(servers.all().find((s) => s.url === select.value) ?? null) });
  const where = h("div", { class: "field imp-target" }, h("label", { for: select.id, text: "Import to" }), select);
  function drawTargets() {
    const open = servers.all().filter(servers.canCreate);
    if (target && !open.includes(target) && list.phase !== "running") target = null;
    select.replaceChildren(h("option", { value: "", text: "This browser" }), ...open.map((s) => h("option", { value: s.url, text: s.label })));
    select.value = target?.url ?? "";
    where.hidden = !open.length;
    setTarget(target);
  }
  function setTarget(server) {
    target = server;
    note.textContent = server
      ? `Files are uploaded to ${server.label}, where everyone with access to it can use them.`
      : "Files are read in this browser tab and never uploaded. Databases live in memory until you close the tab.";
    samplesBox.hidden = !!server;
    limits.textContent = server ? "Compressed .qm files too: .gz, .bz2, .zst, .xz" : LIMITS;
    list.validate();
  }

  const list = createImportList({ target: () => target, onChange: () => show(), onDone: () => { panel.close(); list.reset(); } });

  const LIMITS = `Max file size: ${FORMATS.map((f) => `${f.label} for ${f.ext}`).join(", ")}`;
  const limits = h("span", { text: LIMITS });
  const samplesBox = h("div", {},
    h("div", { class: "or-sep", text: "or try a sample" }),
    createSampleList({ onOpen: () => panel.close() }));
  const pick = h("div", {},
    dropZone({
      big: true,
      title: ["Drag and drop files here, or ", h("b", { text: "select files" })],
      label: "Drag and drop files here, or select files",
      lines: [
        ["Supported formats: ", h("code", { text: ".qm" }), " and ", h("code", { text: ".db" })],
        limits,
      ],
      accept: ACCEPT,
      onFiles: (files) => list.addFiles(files),
    }),
    h("div", { class: "or-sep", text: "or" }),
    button({ label: "Start with an empty database", icon: "zap", class: "btn outline block", onClick: () => list.addEmpty() }),
    samplesBox);

  const note = h("p", { class: "drawer-note" });
  const panel = drawer({ title: "Import data", toggles: '[data-act="toggleImport"]', body: [where, pick, list.el, note], foot: list.foot });
  const footEl = panel.el.querySelector(".drawer-foot");

  // The review list replaces the picker while it has rows; the drop zone comes back when it empties.
  function show() {
    pick.hidden = list.active;
    list.el.hidden = !list.active;
    footEl.hidden = !list.active;
    select.disabled = list.phase !== "review";
  }
  show();
  drawTargets();
  servers.onChange(drawTargets);

  // Files dropped on the open drawer join the list (the drop zone handles its own drops first).
  panel.el.addEventListener("dragover", (e) => e.preventDefault());
  panel.el.addEventListener("drop", (e) => {
    if (e.defaultPrevented || !e.dataTransfer?.files.length) return;
    e.preventDefault();
    if (!list.addFiles([...e.dataTransfer.files])) toast("Wait for the current import to finish", "alert");
  });

  // A finished import is cleared once it is out of sight, so the next open starts fresh.
  const open = (server) => {
    if (list.phase === "finished") list.reset();
    if (server && list.phase === "review") { target = server; drawTargets(); }
    panel.open();
  };
  actions.register("openImport", open); // with a server: to import into it
  actions.register("toggleImport", () => (panel.el.classList.contains("on") ? panel.close() : open()));

  initPageDrop((files) => {
    open();
    if (!list.addFiles(files)) toast("Wait for the current import to finish", "alert");
  });
}

/** Files dragged anywhere over the page: a full-window target appears, and dropping adds them. */
function initPageDrop(onFiles) {
  const overlay = h("div", { class: "page-drop", "aria-hidden": "true" },
    h("div", {}, icon("upload"), h("b", { text: "Drop to import" }), h("span", { text: ".db and .qm files" })));
  document.body.append(overlay);
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  let depth = 0; // dragenter/dragleave fire for every child crossed

  const hide = () => { depth = 0; overlay.classList.remove("on"); };
  window.addEventListener("dragenter", (e) => {
    if (!hasFiles(e) || document.body.classList.contains("drawer-open")) return; // the drawer has its own zone
    depth += 1;
    overlay.classList.add("on");
  });
  window.addEventListener("dragleave", () => { if (depth > 0 && --depth === 0) hide(); });
  window.addEventListener("dragover", (e) => { if (hasFiles(e)) e.preventDefault(); }); // allow the drop
  window.addEventListener("drop", (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault(); // never let the browser navigate to the file
    const wasOn = overlay.classList.contains("on");
    hide();
    if (wasOn && e.dataTransfer.files.length) onFiles([...e.dataTransfer.files]);
  });
}
