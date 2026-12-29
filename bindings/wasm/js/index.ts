/**
 * Browser-safe, 100%-async Main-Thread SDK for TucoDB WASM.
 *
 * All database execution and OPFS persistence run inside a Dedicated Web Worker so the
 * browser main thread never blocks.
 */
export {
  AsyncRowStream,
  Database,
  TucoClient,
  WriteTransaction,
  create,
  createClient,
  importQm,
  importQmAndOpen,
  open,
  openFromBundle,
  openFromBytes,
  openFromFile,
  openFromFiles,
  openOrCreate,
  type ClientOptions,
  type RunResult,
} from "./client.js";

export {
  CancelToken,
  GraphEdge,
  GraphNode,
  GraphPath,
  TucoError,
  QueryResult,
  Row,
  Tensor,
  formatAsciiTable,
  type AbortSignalLike,
  type CreateOptions,
  type DatabaseStats,
  type ExplainOptions,
  type ExplainReport,
  type GraphBundle,
  type GraphFileMap,
  type GraphFilesInput,
  type GraphPathStep,
  type ImportQmOptions,
  type ExportProgress,
  type ImportProgress,
  type ImportSummary,
  type MutationSummary,
  type OpenFileOptions,
  type OpenOptions,
  type ParamValue,
  type Params,
  type QueryOptions,
  type QueryValue,
  type StatementResult,
  type StorageMode,
  type StreamOptions,
  type TensorDType,
  type ToObjectOptions,
} from "./types.js";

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

export type { MessagePortLike } from "./protocol.js";
