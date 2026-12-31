// A button that acts only when it is held, with the pointer, Enter or Space. A short click says so.

import { h } from "../dom.js";
import { icon } from "../icons.js";

const HOLD_MS = 1200;

export function holdButton({ icon: name, label, title, cls = "btn sm", onDone }) {
  const text = h("span", { text: label });
  const el = h("button", { type: "button", class: `${cls} g-hold`, title, style: { "--hold": `${HOLD_MS}ms` } }, h("u"), icon(name), text);
  let timer = 0;
  let back = 0;
  const stop = () => {
    if (!timer) return;
    clearTimeout(timer);
    timer = 0;
    el.classList.remove("holding");
    clearTimeout(back);
    back = setTimeout(() => { text.textContent = label; }, 1200);
  };
  const start = () => {
    if (timer) return;
    clearTimeout(back);
    el.classList.add("holding");
    text.textContent = "Keep holding";
    timer = setTimeout(() => { stop(); text.textContent = label; onDone(); }, HOLD_MS);
  };
  const isKey = (e) => e.key === "Enter" || e.key === " ";
  el.addEventListener("pointerdown", (e) => { if (!e.button) start(); });
  for (const ev of ["pointerup", "pointerleave", "pointercancel", "blur"]) el.addEventListener(ev, stop);
  el.addEventListener("keydown", (e) => { if (isKey(e)) { e.preventDefault(); if (!e.repeat) start(); } });
  el.addEventListener("keyup", (e) => { if (isKey(e)) { e.preventDefault(); stop(); } });
  el.addEventListener("contextmenu", (e) => e.preventDefault()); // a long touch
  return el;
}
