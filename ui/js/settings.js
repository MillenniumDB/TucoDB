// User settings and remembered layout, kept in localStorage.

const KEY = "tucodb-ui:settings";

export const DEFAULTS = {
  maxRows: 1_000_000, // rows kept in memory for one result
  timeoutSec: 30,     // query timeout, 0 = none
  sideWidth: 288,
  sideCollapsed: false,
  editorShare: 0.4, // of the height, over the results: where new query tabs start; each tab then has its own
};

let values = { ...DEFAULTS };
try {
  const stored = JSON.parse(localStorage.getItem(KEY) ?? "{}");
  delete stored.batchSize; // no longer a setting: fixed in result-set.js
  delete stored.resultsCollapsed; // nor these: each tab has its own split, kept as a share
  delete stored.editorHeight;
  values = { ...DEFAULTS, ...stored };
} catch {
  // Unreadable or unavailable storage: start from the defaults.
}

/** Only what differs from the defaults is saved, so a changed default reaches everyone. */
function save() {
  const changed = Object.fromEntries(Object.entries(values).filter(([k, v]) => v !== DEFAULTS[k]));
  localStorage.setItem(KEY, JSON.stringify(changed));
}

const listeners = new Set();

export function get(key) {
  return values[key];
}

export function set(key, value) {
  if (values[key] === value) return;
  values[key] = value;
  try {
    save();
  } catch {
    // Storage unavailable (private mode): keep the value for this page only.
  }
  for (const fn of listeners) fn(key, value);
}

/** Call fn(key, value) after every change. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Restore the engine settings to their defaults (layout is left alone). */
export function resetEngine() {
  for (const key of ["maxRows", "timeoutSec"]) set(key, DEFAULTS[key]);
}
