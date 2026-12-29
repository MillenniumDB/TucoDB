// Something that takes a while and has no place of its own on the page, such as a download: a small card
// at the bottom says what is going on, how far it is, and has a button to cancel it.

import { button, h } from "../dom.js";
import { size } from "../files.js";

const SHOW_MS = 300; // what is over sooner shows nothing

let shelf = null;

/**
 * Run fn({ signal, onProgress }), with a card while it lasts. onProgress({ done, total? }) in bytes.
 * Resolves to what fn gives. A cancelled one rejects with an error whose `cancelled` is true.
 */
export async function task(text, fn) {
  const stop = new AbortController();
  const far = h("small");
  const cancel = button({ icon: "x", title: "Cancel", onClick: () => { cancel.disabled = true; stop.abort(); } });
  const card = h("div", { class: "task", role: "status" }, h("span", { class: "spinner" }), h("span", { text }), far, cancel);
  const timer = setTimeout(() => {
    if (!shelf) document.body.append(shelf = h("div", { class: "tasks" }));
    shelf.append(card);
  }, SHOW_MS);
  try {
    return await fn({ signal: stop.signal, onProgress: ({ done, total }) => { far.textContent = total ? `${size(done)} of ${size(total)}` : size(done); } });
  } catch (err) {
    if (stop.signal.aborted) throw Object.assign(new Error("Cancelled"), { cancelled: true });
    throw err;
  } finally {
    clearTimeout(timer);
    card.remove();
  }
}
