import type {
  CreateOptions,
  DatabaseStats,
  ExplainReport,
  GraphBundle,
  GraphFileMap,
  ImportQmOptions,
  ImportSummary,
  MutationSummary,
  OpenFileOptions,
  OpenOptions,
  Params,
  QueryValue,
  StorageMode,
} from "./types.js";
import { Tensor } from "./types.js";

/** Minimal message-passing port implemented by Web Workers, `MessagePort`, and Node `worker_threads`. */
export interface MessagePortLike {
  postMessage(message: unknown, transfer?: Transferable[]): void;
  addEventListener?(type: "message" | "error", listener: (ev: any) => void): void;
  removeEventListener?(type: "message" | "error", listener: (ev: any) => void): void;
  on?(event: "message" | "error", listener: (arg: any) => void): void;
  off?(event: "message" | "error", listener: (arg: any) => void): void;
  terminate?(): void | Promise<number>;
  close?(): void;
}

export interface SerializedError {
  code: string;
  message: string;
}

export type WorkerRequestBody =
  | { op: "init"; wasmUrl?: string; opfsPoolDir?: string; opfsPoolCapacity?: number }
  | { op: "open"; mode: "open" | "create" | "openOrCreate"; path: string; options?: OpenOptions | CreateOptions }
  | { op: "openFromBytes"; path: string; bytes: Uint8Array; options?: OpenOptions }
  | { op: "openFromFile"; path: string; file: Blob; options?: OpenFileOptions }
  | { op: "openFromFiles"; path: string; files: GraphFileMap; options?: OpenFileOptions }
  | { op: "openFromBundle"; path: string; bundle: GraphBundle; options?: OpenOptions }
  | { op: "importQm"; qmText: string; path: string; options?: ImportQmOptions }
  | { op: "closeDb"; dbId: number }
  | { op: "query"; dbId: number; mql: string; params?: Params; cancelFlag?: Int32Array }
  | { op: "openStream"; dbId: number; mql: string; params?: Params; cancelFlag?: Int32Array }
  | { op: "streamNextBatch"; streamId: number; batchSize: number }
  | { op: "streamCollect"; streamId: number }
  | { op: "streamCancel"; streamId: number }
  | { op: "streamClose"; streamId: number }
  | { op: "execute"; dbId: number; mql: string; params?: Params; cancelFlag?: Int32Array }
  | { op: "beginWrite"; dbId: number }
  | { op: "txExecute"; txId: number; mql: string; params?: Params; cancelFlag?: Int32Array }
  | { op: "txQuery"; txId: number; mql: string; params?: Params }
  | { op: "txCommit"; txId: number }
  | { op: "txRollback"; txId: number }
  | { op: "flush"; dbId: number }
  | { op: "stats"; dbId: number }
  | { op: "checkIntegrity"; dbId: number }
  | { op: "explain"; dbId: number; mql: string; params?: Params; analyze?: boolean }
  | { op: "exportBundle"; dbId: number }
  | { op: "shutdown" };

export type WorkerRequest = WorkerRequestBody & { id: number };

export type WorkerResponsePayload =
  | { op: "init"; sabSupported: boolean; opfsSupported: boolean }
  | { op: "open"; dbId: number; path: string; readOnly: boolean; storage: StorageMode }
  | { op: "void" }
  | { op: "query"; columns: string[]; rows: QueryValue[][] }
  | { op: "openStream"; streamId: number; columns: string[] }
  | { op: "streamNextBatch"; rows: QueryValue[][]; done: boolean }
  | { op: "execute"; summary: MutationSummary }
  | { op: "beginWrite"; txId: number }
  | { op: "stats"; stats: DatabaseStats }
  | { op: "checkIntegrity"; problems: string[] }
  | { op: "explain"; report: ExplainReport }
  | { op: "exportBundle"; bundle: GraphBundle }
  | { op: "importQm"; summary: ImportSummary };

export type WorkerResponse =
  | { id: number; ok: true; result: WorkerResponsePayload }
  | { id: number; ok: false; error: SerializedError };

/**
 * Collects exclusively owned `ArrayBuffer`s from a Worker response payload so `Uint8Array`,
 * `Float32Array`, and `Float64Array` payloads cross the Worker boundary zero-copy.
 *
 * Skips `SharedArrayBuffer`s and sub-views (e.g. slices into WASM linear memory).
 */
export function collectTransferables(value: unknown, out: Set<Transferable> = new Set()): Transferable[] {
  if (value === null || value === undefined || typeof value !== "object") {
    return [...out];
  }
  if (ArrayBuffer.isView(value)) {
    const buf = value.buffer;
    const isShared =
      typeof SharedArrayBuffer !== "undefined" && buf instanceof SharedArrayBuffer;
    if (
      !isShared &&
      buf instanceof ArrayBuffer &&
      value.byteOffset === 0 &&
      value.byteLength === buf.byteLength
    ) {
      out.add(buf);
    }
    return [...out];
  }
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) {
      collectTransferables(value[i], out);
    }
    return [...out];
  }
  if (value instanceof Date) {
    return [...out];
  }
  for (const v of Object.values(value as Record<string, unknown>)) {
    collectTransferables(v, out);
  }
  return [...out];
}

/**
 * `value` with typed arrays instead of `Tensor`s: structured cloning would drop the class and its
 * elements. `restoreTensors` turns them back on the other side.
 */
export function unwrapTensors(value: unknown): unknown {
  if (value === null || typeof value !== "object") return value;
  if (value instanceof Tensor) return value._data;
  if (value instanceof Date || ArrayBuffer.isView(value)) return value;
  if (Array.isArray(value)) return value.map(unwrapTensors);
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, unwrapTensors(v)]));
}

/** Replaces the typed arrays of a result value, which can only be tensors, with `Tensor`s. */
export function restoreTensors(value: QueryValue): QueryValue {
  if (value === null || typeof value !== "object") return value;
  if (value instanceof Float32Array || value instanceof Float64Array) {
    return new Tensor(value);
  }
  if (value instanceof Date || value instanceof Tensor || ArrayBuffer.isView(value)) return value;
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i += 1) value[i] = restoreTensors(value[i]!);
    return value;
  }
  for (const key of Object.keys(value)) value[key] = restoreTensors(value[key]!);
  return value;
}

/** Extracts a structured `{ code, message }` pair from any thrown Rust/WASM or JS error. */
export function serializeError(err: unknown): SerializedError {
  if (err && typeof err === "object") {
    const e = err as { code?: unknown; message?: unknown };
    const message = typeof e.message === "string" ? e.message : String(err);
    if (typeof e.code === "string" && e.code.length > 0) {
      return { code: e.code, message };
    }
    const match = /^\[(ERR_HUPALUDB[A-Z0-9_]*)\]\s*/.exec(message);
    if (match) {
      return { code: match[1]!, message };
    }
    return { code: "ERR_HUPALUDB", message };
  }
  return { code: "ERR_HUPALUDB", message: String(err) };
}

/** Attaches a message listener uniformly across Browser `Worker`/`MessagePort` and Node `worker_threads`. */
export function onPortMessage(
  port: MessagePortLike,
  handler: (data: unknown) => void,
): () => void {
  if (typeof port.addEventListener === "function") {
    const wrapped = (ev: { data?: unknown }) => handler(ev.data);
    port.addEventListener("message", wrapped);
    return () => port.removeEventListener?.("message", wrapped);
  }
  if (typeof port.on === "function") {
    port.on("message", handler);
    return () => port.off?.("message", handler);
  }
  throw new Error("Port does not implement addEventListener or on()");
}

/** Attaches an error listener uniformly across Browser `Worker` and Node `worker_threads`. */
export function onPortError(
  port: MessagePortLike,
  handler: (err: unknown) => void,
): () => void {
  if (typeof port.addEventListener === "function") {
    const wrapped = (ev: unknown) => handler(ev);
    port.addEventListener("error", wrapped);
    return () => port.removeEventListener?.("error", wrapped);
  }
  if (typeof port.on === "function") {
    port.on("error", handler);
    return () => port.off?.("error", handler);
  }
  return () => {};
}
