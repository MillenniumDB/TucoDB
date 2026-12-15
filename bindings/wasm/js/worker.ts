/**
 * Browser Dedicated Web Worker entrypoint for `@hupaludb/wasm`.
 *
 * Spawned automatically by `createClient()` / `open()` / `create()` on the main thread via:
 *   `new Worker(new URL("./worker.js", import.meta.url), { type: "module" })`
 */
import { attachWorkerHost } from "./worker_host.js";
import type { MessagePortLike } from "./protocol.js";

attachWorkerHost(globalThis as unknown as MessagePortLike);
