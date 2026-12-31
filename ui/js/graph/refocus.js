// Redrawing a panel removes the button that was just used, and the keyboard with it.

/** Run draw(), which replaces what is in el, and leave the focus at the same place in it, or on el itself. */
export function keepFocus(el, draw) {
  const all = () => [...el.querySelectorAll("button, input, a, [tabindex]")];
  const active = document.activeElement;
  const inside = el.contains(active);
  const at = all().indexOf(active);
  draw();
  if (!inside || el.hidden || el.contains(document.activeElement)) return;
  const next = all()[at];
  (next && !next.disabled && next.tagName === active.tagName ? next : el).focus({ preventScroll: true });
}
