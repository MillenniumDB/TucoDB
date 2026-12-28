// Files dragged anywhere over the page: a full-window target appears, with one area per place they can
// go to when there is more than one.

import { h } from "../dom.js";
import { icon } from "../icons.js";
import * as servers from "../servers.js";
import { placeMark } from "./place.js";

/** onDrop(files, place): place is a server, "browser", or undefined if there was nothing to choose. */
export function initPageDrop(onDrop) {
  const overlay = h("div", { class: "page-drop", "aria-hidden": "true" });
  document.body.append(overlay);
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  let areas = new Map(); // element -> place
  let depth = 0; // dragenter/dragleave fire for every child crossed

  const area = (place, mark, title, text) => {
    const el = h("div", {}, mark, h("b", { text: title }), h("span", { text }));
    areas.set(el, place);
    return el;
  };
  function show() {
    const open = servers.all().filter(servers.canCreate);
    areas = new Map();
    overlay.replaceChildren(...(open.length
      ? [area("browser", placeMark(null), "This browser", "Memory, only you"), ...open.map((s) => area(s, placeMark(s), s.label, "Saved, shared"))]
      : [area(undefined, icon("upload"), "Drop to import", ".db and .qm files")]));
    overlay.classList.add("on");
  }
  const at = (e) => [...areas.keys()].find((el) => el.contains(e.target));
  const hide = () => { depth = 0; overlay.classList.remove("on"); };

  window.addEventListener("dragenter", (e) => {
    if (!hasFiles(e) || document.body.classList.contains("drawer-open")) return; // the drawer has its own zone
    depth += 1;
    if (depth === 1) show();
  });
  window.addEventListener("dragleave", () => { if (depth > 0 && --depth === 0) hide(); });
  window.addEventListener("dragover", (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault(); // allow the drop
    for (const el of areas.keys()) el.classList.toggle("over", el === at(e));
  });
  window.addEventListener("drop", (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault(); // never let the browser navigate to the file
    const wasOn = overlay.classList.contains("on");
    const place = areas.get(at(e));
    hide();
    if (wasOn && e.dataTransfer.files.length) onDrop([...e.dataTransfer.files], place);
  });
}
