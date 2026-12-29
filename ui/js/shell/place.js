// The places a database can be in, and how they look everywhere. A place is "saved" (in this browser),
// "temp" (this page only) or a server: a browser window, a clock, or a server's icon with a dot on it
// that says how it is doing.

import * as dbs from "../dbs.js";
import { h } from "../dom.js";
import { icon } from "../icons.js";

export const isServer = (place) => typeof place === "object" && place !== null;

export function placeMark(place) {
  if (!isServer(place)) return icon(place === "temp" ? "clock" : "window");
  return h("span", { class: `srv-ic ${place.state}` }, icon("server"), h("i"));
}

export const placeTitle = (place) => (isServer(place) ? place.label : place === "temp" ? "Browser, temporary" : "Browser, saved");
/** What it means to put a database there. */
export const placeText = (place) => (isServer(place) ? "Saved, shared" : place === "temp" ? "Until you close the page" : dbs.cantSave() ?? "Here next time too");
/** Where db is. */
export const placeOfDb = (db) => db.server ?? (dbs.isTemporary(db) ? "temp" : "saved");

/** What a server's tooltip says: its address, its version and what is wrong, if something is. */
export function serverTitle(server) {
  const { info, state, error } = server;
  return [
    server.url,
    info && `TucoDB ${info.version}${info.readOnly ? " · read-only" : ""}`,
    state === "failed" && `${error.message}\nIt reconnects by itself when the server answers.`,
    state === "auth" && "It needs a token, or another one",
  ].filter(Boolean).join("\n");
}
