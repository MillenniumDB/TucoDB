// Tab renderer for dockview: icon, title, and a close button unless the panel is pinned.

import { h } from "../dom.js";
import { icon } from "../icons.js";

export class Tab {
  constructor() {
    this.element = h("div", { class: "tab" });
    this.disposables = [];
  }

  init({ api, params, title }) {
    const label = h("span", { text: title });
    this.element.append(icon(params.icon ?? "file"), label);
    this.element.title = title;
    this.element.classList.toggle("pinned", !!params.pinned);

    if (!params.pinned) {
      const close = h("button", { type: "button", class: "x", title: "Close tab", "aria-label": `Close ${title}` }, icon("x"));
      close.addEventListener("pointerdown", (e) => e.stopPropagation()); // don't start a drag or activate
      close.addEventListener("click", (e) => { e.stopPropagation(); api.close(); });
      this.element.addEventListener("auxclick", (e) => { if (e.button === 1) api.close(); });
      this.element.append(close);
    }

    this.disposables.push(api.onDidTitleChange((e) => {
      label.textContent = e.title;
      this.element.title = e.title;
    }));
  }

  dispose() {
    for (const d of this.disposables) d.dispose();
  }
}
