// The servers this page is connected to, and the databases on each. dbs.js adds those databases to the
// browser's own. The page's own server (when `tucodb` serves it) is found by itself; the others are
// added by URL and remembered in localStorage. Tokens are kept only until the browser tab closes.
//
// server: { url, label, own, state, error, info, dbs, conn, epoch }
//   own     it serves this page: it cannot be removed
//   state   "connecting" | "ready" | "auth" (it wants a token, or another one) | "failed" (see error)
//   dbs     its databases (conn/remote.js), the same object for as long as the database is there. They
//           stay while it is offline
//   epoch   grows when what was read from it may be old: it came back, or the user refreshed it
//
// Each server is checked every CHECK_MS while the page is visible, and right away when a request gets
// no answer, so one that stops or comes back shows by itself.

import { createConnection } from "./conn/remote.js";
import { ConnError } from "./conn/error.js";

const KEY = "tucodb.servers.v1";
const CHECK_MS = 5000;
const RECONNECTING = 3; // checks that fail before "reconnecting" becomes "offline"
const tokenKey = (url) => `tucodb.token:${url}`;

const servers = [];
const listeners = new Set();
const changed = () => { for (const fn of listeners) fn(); };

export const all = () => [...servers];

/** Call fn() whenever a server or its databases change. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** Why its databases can't be used now ("offline", "reconnecting…", "needs a token"), or null if they can. */
export function trouble(server) {
  if (server.state === "auth") return "needs a token";
  if (server.state === "failed") return server.info && server.fails <= RECONNECTING ? "reconnecting…" : "offline";
  return server.state === "connecting" ? "connecting…" : null;
}

/** Why no database can be created on it, or null if it can (as far as we know: its token may not allow it). */
export function noCreate(server) {
  return trouble(server) ?? (server.info.readOnly ? "read-only" : server.info.mode !== "multi" ? "serves one database only" : null);
}
export const canCreate = (server) => !noCreate(server);

/** What the user typed as a server's URL: "localhost:7687", or the address of its UI. Null if it isn't one. */
export function parseUrl(text) {
  const t = text.trim();
  try {
    const url = new URL(/^https?:\/\//i.test(t) ? t : `http://${t}`);
    if (!url.hostname || url.username || url.password) return null;
    return url.origin + url.pathname.replace(/\/(ui|v1)?\/*$/, "");
  } catch {
    return null;
  }
}

function make(url, own) {
  let token = read(sessionStorage, tokenKey(url));
  const server = {
    url, own,
    label: url.replace(/^https?:\/\//, ""),
    state: "connecting", error: null, info: null, dbs: [],
    epoch: 0, fails: 0,
    turn: 0, applied: 0, // refreshes started, and the latest one whose answer was used
    busy: 0,             // databases being created or deleted on it: not checked meanwhile
    conn: createConnection(url, () => token),
    get hasToken() { return !!token; },
    setToken(value) {
      token = value || null;
      write(sessionStorage, tokenKey(url), token);
    },
  };
  return server;
}

/** What a server shows, to tell whether a check changed anything. */
const looks = (s) => JSON.stringify([s.state, trouble(s), s.error?.message, s.info, s.dbs.map((d) => [d.path, d.readOnly])]);

/** Read what server has. Never throws: how it went is in its state. again: the user asked, so read its schemas again too. */
export async function refresh(server, { again = false } = {}) {
  const turn = (server.turn += 1);
  let info = null, list = null, error = null;
  try {
    info = await server.conn.info();
    list = await server.conn.list();
  } catch (err) {
    error = err;
  }
  if (turn < server.applied) return; // a later one already answered
  server.applied = turn;
  const before = looks(server);
  if (info) server.info = info;
  if (error) {
    server.state = error.code === "UNAUTHORIZED" ? "auth" : "failed";
    server.fails += 1;
  } else {
    if (server.state !== "ready" || again) server.epoch += 1;
    server.state = "ready";
    server.fails = 0;
    server.dbs = list.map((entry) => {
      const old = server.dbs.find((d) => d.path === entry.name);
      return old ? Object.assign(old, { readOnly: entry.readOnly }) : adopt(server, entry);
    });
  }
  server.error = error;
  if (again || looks(server) !== before) changed();
}

/** A request to server failed with err: if that says something about the server, show it and check. */
function noticed(server, err) {
  const state = { UNAUTHORIZED: "auth", ERR_UI_UNREACHABLE: "failed" }[err.code];
  if (state && server.state === "ready") {
    Object.assign(server, { state, error: err });
    changed();
  }
  if (state || err.code === "DATABASE_NOT_FOUND") refresh(server);
}

function adopt(server, entry) {
  const db = Object.assign(server.conn.database(entry), { server, sample: null, source: null });
  db.ref = `${server.label}/${db.name}`;
  const watched = (fn) => async (...args) => {
    try {
      return await fn(...args);
    } catch (err) {
      noticed(server, err);
      throw err;
    }
  };
  const run = watched(db.run);
  db.run = async (...args) => {
    const res = await run(...args);
    if (res.next) res.next = watched(res.next);
    return res;
  };
  return db;
}

/**
 * Connect to a server, and remember it if it answers. Throws the reason if it doesn't; nothing is added
 * then. A server that is already there gets the new token.
 */
export async function add(url, token) {
  const known = servers.find((s) => s.url === url);
  const server = known ?? make(url, false);
  const before = known?.hasToken ? read(sessionStorage, tokenKey(url)) : null;
  if (token || !known) server.setToken(token || read(sessionStorage, tokenKey(url)));
  await refresh(server);
  if (server.state !== "ready") {
    const { error } = server;
    if (known) {
      server.setToken(before);
      refresh(server);
    } else {
      server.setToken(null);
    }
    throw error;
  }
  if (!known) {
    servers.push(server);
    save();
    changed();
  }
  return server;
}

/** Forget a server. Its databases stay where they are. */
export function remove(server) {
  const i = servers.indexOf(server);
  if (i < 0 || server.own) return;
  servers.splice(i, 1);
  server.setToken(null);
  save();
  changed();
}

/** Do something that changes server's databases, then read them again. */
async function change(server, fn) {
  server.busy += 1;
  try {
    const result = await fn();
    await refresh(server);
    return result;
  } catch (err) {
    noticed(server, err);
    throw err;
  } finally {
    server.busy -= 1;
  }
}

/** Create a database: { kind: "qm" | "db" | "empty", name, file, signal, onProgress }. Resolves to { db, summary }. */
export async function create(server, { kind, name, file, signal, onProgress }) {
  const started = performance.now();
  const summary = await change(server, async () => {
    if (kind === "qm") {
      const done = await server.conn.importQm(name, file, { signal, onProgress });
      return { ...done, totalSecs: (performance.now() - started) / 1000 }; // upload included
    }
    await (kind === "db" ? server.conn.restore(name, file, { signal, onProgress }) : server.conn.create(name));
  });
  const db = server.dbs.find((d) => d.path === name);
  if (!db) throw server.error ?? new ConnError("ERR_UI", `${name} was created, but it is not in the server's list`);
  return { db, summary };
}

/** Delete a database on its server, for everyone. */
export const drop = (db) => change(db.server, () => db.server.conn.drop(db.path));

const save = () => write(localStorage, KEY, JSON.stringify(servers.filter((s) => !s.own).map((s) => s.url)));

function read(storage, key) {
  try { return storage.getItem(key); } catch { return null; }
}
function write(storage, key, value) {
  try {
    if (value == null) storage.removeItem(key);
    else storage.setItem(key, value);
  } catch { /* storage off or full: remembered only until the page closes */ }
}

/** Check every server, except those waiting for a token or with a check under way. */
function check() {
  if (document.hidden) return;
  for (const s of servers) if (s.state !== "auth" && !s.busy && s.turn === s.applied) refresh(s);
}

/** Connect to the page's own server, if a tucodb serves it (at /ui/), and to the remembered ones. */
export function init() {
  const own = location.pathname.match(/^(.*)\/ui\/$/);
  if (own) servers.push(make(location.origin + own[1], true));
  let saved = [];
  try { saved = JSON.parse(read(localStorage, KEY) ?? "[]"); } catch { /* unreadable: none */ }
  for (const url of saved) if (typeof url === "string" && !servers.some((s) => s.url === url)) servers.push(make(url, false));
  changed();
  setInterval(check, CHECK_MS);
  document.addEventListener("visibilitychange", check);
  return Promise.all(servers.map((s) => refresh(s))).then(() => {
    // A page at some other site's /ui/: no TucoDB behind it.
    if (servers[0]?.own && ["ERR_UI_HTTP", "ERR_UI_PROTOCOL"].includes(servers[0].error?.code)) {
      servers.shift();
      changed();
    }
  });
}
