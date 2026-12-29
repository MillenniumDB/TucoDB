// A dropdown that looks like a field and shows an icon with each choice, which a <select> can't.

import { h, menu } from "../dom.js";
import { icon } from "../icons.js";

/**
 * options: [{ value, icon, label, hint }]. id: of the field, for its label.
 * Returns its element, with .value. Arrows open it and move; Esc closes it and not the dialog around it.
 */
export function picker({ id, options, value }) {
  const face = h("span", { class: "pick-face" });
  const trigger = h("button", { type: "button", class: "input pick", id }, face, icon("chevD", "pick-chev"));
  const el = menu(trigger, []);
  el.classList.add("pick-wrap");
  const list = el.querySelector(".menu");
  const items = () => [...list.querySelectorAll("button")];

  function set(next) {
    value = next;
    const o = options.find((x) => x.value === value) ?? options[0];
    face.replaceChildren(icon(o.icon), h("b", { text: o.label }), h("small", { text: o.hint ?? "" }));
    el.setItems(options.map((x) => ({ ...x, checked: x === o, onClick: () => { set(x.value); trigger.focus(); } })));
  }

  trigger.addEventListener("click", () => {
    if (el.classList.contains("open")) (list.querySelector('[aria-checked="true"]') ?? items()[0])?.focus();
  });
  trigger.addEventListener("keydown", (e) => {
    if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !el.classList.contains("open")) { e.preventDefault(); trigger.click(); }
  });
  list.addEventListener("keydown", (e) => {
    const all = items();
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (step) {
      e.preventDefault();
      all[(all.indexOf(document.activeElement) + step + all.length) % all.length].focus();
    } else if (e.key === "Escape" || e.key === "Tab") {
      if (e.key === "Escape") e.preventDefault();
      el.classList.remove("open");
      trigger.focus();
    }
  });
  el.addEventListener("focusout", (e) => { if (e.relatedTarget && !el.contains(e.relatedTarget)) el.classList.remove("open"); });
  set(value);
  Object.defineProperty(el, "value", { get: () => value, set });
  return el;
}
