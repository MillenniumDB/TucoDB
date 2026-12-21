// Databases loaded in this page, and the one new queries run against.
// Views read them here and redraw on onChange; only this module talks to the connection.

import { connect } from "./conn/local.js";

const loaded = [];
let current = null;
let memoryCount = 0;
let conn = null;
const listeners = new Set();

function changed() {
  for (const fn of listeners) fn();
}

/** Call fn() whenever the list or the current database changes. Returns an unsubscribe function. */
export function onChange(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export const all = () => [...loaded];
export const getCurrent = () => current;
/** The connection once started, else null: tells views whether Stop is instant. */
export const connection = () => conn;

export function setCurrent(db) {
  if (current === db) return;
  current = db;
  changed();
}

/** Create an empty in-memory database and make it current. */
export async function newMemory() {
  conn = await connect();
  memoryCount += 1;
  const db = await conn.createMemory(`memory-${memoryCount}`);
  loaded.push(db);
  current = db;
  changed();
  return db;
}

/** Kill the engine to end a query Stop cannot reach. Every loaded database is dropped. */
export function restartEngine() {
  conn?.terminate();
  conn = null;
  loaded.length = 0;
  current = null;
  changed();
}

/** The current database, creating an in-memory one if none is loaded yet. */
export async function ensureCurrent() {
  return current ?? newMemory();
}
