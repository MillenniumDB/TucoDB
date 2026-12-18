// Light/dark theme. The page follows the system setting until the user picks one;
// the choice is stored in localStorage and applied as <html data-theme="...">.

const KEY = "tucodb-ui:theme";
const media = matchMedia("(prefers-color-scheme: dark)");

function stored() {
  try {
    const value = localStorage.getItem(KEY);
    return value === "light" || value === "dark" ? value : null;
  } catch {
    return null;
  }
}

/** The theme in effect right now: "light" or "dark". */
export function currentTheme() {
  return stored() ?? (media.matches ? "dark" : "light");
}

/** Apply a stored choice, if any. Without one, CSS follows the system. */
export function initTheme() {
  const value = stored();
  if (value) document.documentElement.dataset.theme = value;
}

/** Switch to the other theme and remember it. Returns the new theme. */
export function toggleTheme() {
  const next = currentTheme() === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    // Storage can be unavailable (private mode); the choice then lasts for this page only.
  }
  return next;
}
