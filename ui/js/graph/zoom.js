// The zoom buttons, at the bottom right of the stage.

import { button, h } from "../dom.js";

export function createZoom({ stage }) {
  const percent = h("span", { class: "g-percent", title: "Zoom" });
  const el = h("div", { class: "g-zoom g-glass" },
    button({ icon: "minus", size: "sm", title: "Zoom out", onClick: () => stage.zoomBy(1 / 1.4) }), percent,
    button({ icon: "plus", size: "sm", title: "Zoom in", onClick: () => stage.zoomBy(1.4) }),
    button({ icon: "fit", size: "sm", title: "Fit to view (F)", onClick: stage.fit }));
  stage.el.addEventListener("drawn", () => {
    const text = `${stage.zoom < 0.01 ? (stage.zoom * 100).toFixed(1) : Math.round(stage.zoom * 100)}%`;
    if (percent.textContent !== text) percent.textContent = text;
  });
  return { el };
}
