// Import data drawer: drop or pick .db and .qm files. Opened by the upload button in the Explorer
// and by the Home cards.

import * as actions from "../actions.js";
import { button, drawer, dropZone, h } from "../dom.js";
import { ACCEPT, FORMATS, handleFiles } from "../files.js";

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

  for (const name of ["openImport", "openDb", "importQm"]) actions.register(name, panel.open);
  actions.register("toggleImport", panel.toggle);
}
