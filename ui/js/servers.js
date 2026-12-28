// The servers this page is connected to, and the databases on each. dbs.js adds those databases to the
// browser's own. The page's own server (when `tucodb` serves it) is found by itself; the others are
// added by URL and remembered in localStorage. Tokens are kept only until the browser tab closes.
//
// server: { url, label, own, state, error, info, dbs, conn }
//   own     it serves this page: it cannot be removed
//   state   "connecting" | "ready" | "auth" (it wants a token, or another one) | "failed" (see error)
//   dbs     its databases (conn/remote.js), the same object for as long as the database is there

import { createConnection } from "./conn/remote.js";
import { ConnError } from "./conn/error.js";

const KEY = "tucodb.servers.v1";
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

/** Whether databases can be created on it (as far as we know: its token may still not allow it). */
export const canCreate = (server) => server.state === "ready" && server.info.mode === "multi" && !server.info.readOnly;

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
    conn: createConnection(url, () => token),
    get hasToken() { return !!token; },
    setToken(value) {
      token = value || null;
      write(sessionStorage, tokenKey(url), token);
    },
  };
  return server;
}

/** Read what server has. Never throws: how it went is in its state. */
export async function refresh(server) {
  if (server.state !== "ready") {
    server.state = "connecting";
    changed();
  }
  try {
    server.info = await server.conn.info();
    const list = await server.conn.list();
    server.dbs = list.map((entry) => {
      const old = server.dbs.find((d) => d.path === entry.name);
      return old ? Object.assign(old, { readOnly: entry.readOnly }) : adopt(server, entry);
    });
    server.state = "ready";
    server.error = null;
  } catch (err) {
    server.state = err.code === "UNAUTHORIZED" ? "auth" : "failed";
    server.error = err;
  }
  changed();
}

function adopt(server, entry) {
  const db = Object.assign(server.conn.database(entry), { server, sample: null, source: null });
  db.ref = `${server.label}/${db.name}`;
  const { run } = db;
  db.run = async (...args) => {
    try {
      return await run(...args);
    } catch (err) {
      // The token was revoked, or the server restarted with another one: the Explorer says so.
      if (err.code === "UNAUTHORIZED") Object.assign(server, { state: "auth", error: err });
      if (err.code === "UNAUTHORIZED" || err.code === "DATABASE_NOT_FOUND") refresh(server);
      throw err;
    }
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

/** Create a database: { kind: "qm" | "db" | "empty", name, file }. Resolves to { db, summary }. */
export async function create(server, { kind, name, file }) {
  let summary;
  const started = performance.now();
  if (kind === "qm") {
    summary = await server.conn.importQm(name, file);
    summary.totalSecs = (performance.now() - started) / 1000; // upload included
  } else if (kind === "db") {
    await server.conn.restore(name, file);
  } else {
    await server.conn.create(name);
  }
  await refresh(server);
  const db = server.dbs.find((d) => d.path === name);
  if (!db) throw server.error ?? new ConnError("ERR_UI", `${name} was created, but it is not in the server's list`);
  return { db, summary };
}

/** Delete a database on its server, for everyone. */
export async function drop(db) {
  await db.server.conn.drop(db.path);
  await refresh(db.server);
}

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

/** Connect to the page's own server, if a tucodb serves it (at /ui/), and to the remembered ones. */
export function init() {
  const own = location.pathname.match(/^(.*)\/ui\/$/);
  if (own) servers.push(make(location.origin + own[1], true));
  let saved = [];
  try { saved = JSON.parse(read(localStorage, KEY) ?? "[]"); } catch { /* unreadable: none */ }
  for (const url of saved) if (typeof url === "string" && !servers.some((s) => s.url === url)) servers.push(make(url, false));
  changed();
  return Promise.all(servers.map(refresh)).then(() => {
    // A page at some other site's /ui/: no TucoDB behind it.
    if (servers[0]?.own && ["ERR_UI_HTTP", "ERR_UI_PROTOCOL"].includes(servers[0].error?.code)) {
      servers.shift();
      changed();
    }
  });
}
