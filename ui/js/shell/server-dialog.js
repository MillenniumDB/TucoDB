// The dialog that connects to a TucoDB server: its URL, and its token if it asks for one. It stays open
// with the reason while the server can't be reached.

import { button, h, toast } from "../dom.js";
import * as servers from "../servers.js";

/** server: one already in the list, to give it another token. Resolves once the dialog closes. */
export function connectDialog(server = null) {
  return new Promise((resolve) => {
    const url = h("input", {
      class: "input mono", type: "text", id: "server-url", spellcheck: "false", autocomplete: "off",
      placeholder: "http://127.0.0.1:7687", value: server?.url ?? "", readOnly: !!server,
    });
    const token = h("input", { class: "input mono", type: "password", id: "server-token", autocomplete: "off" });
    const error = h("div", { class: "dialog-error", role: "alert", hidden: true });
    const ok = button({ label: "Connect", variant: "primary" });
    const cancel = button({ label: "Cancel", class: "btn outline" });
    const form = h("form", { class: "dialog-form", novalidate: true },
      h("label", { class: "dialog-label", for: url.id, text: "URL" }), url,
      h("label", { class: "dialog-label", for: token.id }, "Token", !server && h("span", { class: "optional", text: "optional" })), token,
      h("small", { text: "Kept until you close this browser tab." }),
      error, h("div", { class: "dialog-foot" }, cancel, ok));
    const title = server ? `Token for ${server.label}` : "Connect to a server";
    const dlg = h("dialog", { class: "dialog", "aria-label": title }, h("h2", { text: title }), form);

    const close = () => { dlg.close(); dlg.remove(); resolve(); };
    const fail = (message, field) => {
      error.textContent = message;
      error.hidden = false;
      field.focus();
    };
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      if (ok.disabled) return;
      const to = servers.parseUrl(url.value);
      if (!to) return fail("Write the server's URL, such as http://127.0.0.1:7687", url);
      const { hostname } = new URL(to);
      if (location.protocol === "https:" && to.startsWith("http:") && !["localhost", "127.0.0.1", "[::1]"].includes(hostname)) {
        return fail("This page is on https, so the browser only lets it use servers on https (or on this computer)", url);
      }
      error.hidden = true;
      ok.disabled = true;
      ok.textContent = "Connecting…";
      try {
        const added = await servers.add(to, token.value.trim());
        close();
        toast(`Connected to ${added.label}`);
      } catch (err) {
        if (!dlg.isConnected) return; // cancelled meanwhile
        const wantsToken = err.code === "UNAUTHORIZED";
        fail(wantsToken ? (token.value ? "The server does not accept this token" : "This server needs a token") : err.message, wantsToken ? token : url);
      } finally {
        ok.disabled = false;
        ok.textContent = "Connect";
      }
    });
    ok.type = "submit";
    cancel.addEventListener("click", close);
    dlg.addEventListener("cancel", (e) => { e.preventDefault(); close(); }); // Esc
    dlg.addEventListener("keydown", (e) => e.stopPropagation()); // keep Esc from the global shortcuts
    dlg.addEventListener("click", (e) => { if (e.target === dlg) close(); }); // the backdrop
    document.body.append(dlg);
    dlg.showModal();
    (server ? token : url).focus();
  });
}
