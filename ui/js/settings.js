// User settings and remembered layout, kept in localStorage.

const KEY = "tucodb-ui:settings";

export const DEFAULTS = {
  maxRows: 1_000_000, // rows kept in memory for one result
  batchSize: 1000,    // rows fetched per batch
  timeoutSec: 30,     // query timeout, 0 = none
  sideWidth: 288,
  sideCollapsed: false,
  editorHeight: 250,
  resultsCollapsed: false,
};

let values = { ...DEFAULTS };
try {
  values = { ...DEFAULTS, ...JSON.parse(localStorage.getItem(KEY) ?? "{}") };
} catch {
  // Unreadable or unavailable storage: start from the defaults.
}

const listeners = new Set();

export function get(key) {
  return values[key];
}

export function set(key, value) {
  if (values[key] === value) return;
  values[key] = value;
  try {
    localStorage.setItem(KEY, JSON.stringify(values));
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
  for (const key of ["maxRows", "batchSize", "timeoutSec"]) set(key, DEFAULTS[key]);
}
