/**
 * Secondary `@hupaludb/wasm/worker` entrypoint exposing direct synchronous WASM handles
 * (`WasmDatabase`, `WasmMemFs`, `WasmOpfsPool`, `WasmRowStream`, `WasmWriteTransaction`) and
 * `attachWorkerHost` for:
 *
 * - Custom Dedicated Web Workers / SharedWorkers
 * - Service Workers & edge runtimes (Cloudflare Workers, Deno, Bun)
 * - Node.js direct WASM usage or custom RPC transports
 *
 * Avoid calling synchronous query methods on the browser UI main thread — use the default
 * async `@hupaludb/wasm` client entrypoint instead.
 */
export {
  default as initWasm,
  initSync,
  WasmDatabase,
  WasmMemFs,
  WasmOpfsPool,
  WasmQueryResult,
  WasmRow,
  WasmRowStream,
  WasmWriteTransaction,
} from "../pkg/hupaludb_wasm.js";

export {
  GraphEdge,
  GraphNode,
  GraphPath,
  Tensor,
  type GraphPathStep,
  type TensorDType,
} from "./types.js";
export { attachWorkerHost } from "./worker_host.js";
export type {
  WasmBindingsModule,
  WasmDatabaseHandle,
  WasmMemFsHandle,
  WasmOpfsPoolHandle,
  WasmQueryResultHandle,
  WasmRowStreamHandle,
  WasmWriteTransactionHandle,
  WebLockManagerLike,
  WorkerHostOptions,
} from "./worker_host.js";
export type { MessagePortLike } from "./protocol.js";
