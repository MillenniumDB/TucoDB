/**
 * Secondary `@tucodb/wasm/worker` entrypoint exposing direct synchronous WASM handles
 * (`WasmDatabase`, `WasmMemFs`, `WasmOpfsPool`, `WasmRowStream`, `WasmWriteTransaction`) and
 * `attachWorkerHost` for:
 *
 * - Custom Dedicated Web Workers / SharedWorkers
 * - Service Workers & edge runtimes (Cloudflare Workers, Deno, Bun)
 * - Node.js direct WASM usage or custom RPC transports
 *
 * Avoid calling synchronous query methods on the browser UI main thread — use the default
 * async `@tucodb/wasm` client entrypoint instead.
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
} from "../pkg/tucodb_wasm.js";

export {
  GraphEdge,
  GraphNode,
  GraphPath,
  Tensor,
  type GraphPathStep,
  type TensorDType,
} from "./types.js";
export { attachWorkerHost } from "./worker_host.js";
export {
  IPC_MIME_TYPE,
  IPC_VERSION,
  ColumnEncoding,
  ColumnView,
  ColumnarBatch,
  IpcResult,
  IpcStreamDecoder,
  decodeIpcStream,
  type IpcFrame,
} from "./ipc.js";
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
