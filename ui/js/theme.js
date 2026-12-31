// Light/dark theme. The page follows the system setting until the user picks one; the choice is
// stored in localStorage and applied as <html data-theme="...">. tokens.css does the rest.

const KEY = "tucodb-ui:theme";
const media = matchMedia("(prefers-color-scheme: dark)");
const listeners = new Set();

/** What the user chose: "system", "light" or "dark". */
export function themeChoice() {
  try {
    const value = localStorage.getItem(KEY);
    return value === "light" || value === "dark" ? value : "system";
  } catch {
    return "system";
  }
}

/** The theme in effect right now: "light" or "dark". */
export function currentTheme() {
  const choice = themeChoice();
  return choice === "system" ? (media.matches ? "dark" : "light") : choice;
}

/** Set "system", "light" or "dark". */
export function setTheme(choice) {
  try {
    if (choice === "system") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, choice);
  } catch {
    // Storage unavailable: the choice lasts for this page only.
  }
  apply(choice);
}

/** Switch to the opposite of what is showing now. */
export function toggleTheme() {
  setTheme(currentTheme() === "dark" ? "light" : "dark");
}

/** Call fn() whenever the theme in effect may have changed. Returns an unsubscribe function. */
export function onThemeChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

function apply(choice) {
  if (choice === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = choice;
  for (const fn of listeners) fn();
}

apply(themeChoice());
media.addEventListener("change", () => { for (const fn of listeners) fn(); });
