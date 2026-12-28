// How a place that holds databases looks everywhere: a browser window for this browser, and for a server
// its icon with a dot on it that says how it is doing.

import { h } from "../dom.js";
import { icon } from "../icons.js";

/** The icon of a server, or of this browser (null). */
export function placeMark(server) {
  if (!server) return icon("window");
  return h("span", { class: `srv-ic ${server.state}` }, icon("server"), h("i"));
}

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
