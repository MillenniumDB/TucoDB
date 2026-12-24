// Key names as this computer writes them. Shortcuts are written once, as "Ctrl+Shift+Enter"; on a
// Mac, Ctrl reads ⌘, Alt ⌥ and Shift ⇧. "Control" is the Control key itself on both.

export const isMac = /mac|iphone|ipad/i.test(navigator.userAgentData?.platform ?? navigator.platform ?? "");

const MAC = { Ctrl: "⌘", Alt: "⌥", Shift: "⇧", Control: "⌃" };

/** The keys of a combo, one name each: ["Ctrl", "Enter"]. */
export const keyCaps = (combo) => combo.split("+").map((k) => (isMac ? MAC[k] : k === "Control" ? "Ctrl" : null) ?? k);

/** For a menu entry, short: "Ctrl ⇧ ↵". */
export function menuKeys(combo) {
  const caps = keyCaps(combo);
  return (caps.length > 1 ? caps.map((k) => ({ Shift: "⇧", Enter: "↵" }[k] ?? k)) : caps).join(" ");
}

/** For a tooltip: "Run (Ctrl+Enter)". */
export const tip = (text, combo) => `${text} (${keyCaps(combo).join(isMac ? "" : "+")})`;
