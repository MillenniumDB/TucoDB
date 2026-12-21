// Import data drawer: drop or pick .db and .qm files. Opened by the upload button in the Explorer
// and by the Home cards.

import * as actions from "../actions.js";
import { button, drawer, dropZone, h } from "../dom.js";
import { ACCEPT, FORMATS, handleFiles } from "../files.js";
import { icon } from "../icons.js";

export function initImport() {
  const panel = drawer({
    title: "Import data",
    toggles: '[data-act="toggleImport"]',
    body: [
      dropZone({
        big: true,
        title: ["Drag and drop files here, or ", h("b", { text: "select files" })],
        label: "Drag and drop files here, or select files",
        lines: [
          ["Supported formats: ", h("code", { text: ".qm" }), " and ", h("code", { text: ".db" })],
          `Max file size: ${FORMATS.map((f) => `${f.label} for ${f.ext}`).join(", ")}`,
        ],
        accept: ACCEPT,
        onFiles: (files) => { panel.close(); handleFiles(files); },
      }),
      h("div", { class: "or-sep", text: "or" }),
      button({ label: "Start with an empty database", icon: "zap", class: "btn outline block", onClick: () => {
        panel.close();
        actions.run("newMemory");
      } }),
      h("p", { class: "drawer-note", text: "Files are read in this browser tab and never uploaded. Databases live in memory until you close the tab." }),
    ],
  });

  actions.register("openImport", panel.open);
  actions.register("toggleImport", panel.toggle);
  initPageDrop(panel);
}

/** Files dragged anywhere over the page: a full-window target appears, and dropping imports them. */
function initPageDrop(panel) {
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
    if (wasOn && e.dataTransfer.files.length) {
      panel.close();
      handleFiles([...e.dataTransfer.files]);
    }
  });
}
