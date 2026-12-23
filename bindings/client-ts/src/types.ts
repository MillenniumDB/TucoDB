import type { Tensor } from "./tensor.js";

/** A value returned in a query result (graph entity IDs already resolved by the server). */
export type QueryValue =
  | null
  | boolean
  | number
  | bigint
  | string
  | Date
  | Uint8Array
  | Tensor
  | QueryValue[]
  | { [key: string]: QueryValue };

/** A value accepted as a `$param` binding. */
export type ParamValue =
  | null
  | undefined
  | boolean
  | number
  | bigint
  | string
  | Date
  | Tensor
  | Float32Array
  | Float64Array
  | ParamValue[]
  | { [key: string]: ParamValue };

export type Params = Record<string, ParamValue>;

export type TensorDType = "FLOAT32" | "F32" | "FLOAT64" | "F64" | "DOUBLE";

/** Structural subset of the standard Web/Node `AbortSignal` interface. */
export interface AbortSignalLike {
  readonly aborted: boolean;
  addEventListener(type: "abort", listener: () => void, options?: { once?: boolean }): void;
  removeEventListener?(type: "abort", listener: () => void): void;
  readonly reason?: unknown;
}

export interface ConnectOptions {
  /** Graph name or full nested path (e.g. `"social"` or `"org/team/social"`; default `"default"`). */
  database?: string;
  /** Optional namespace prefix combined with `database` (e.g. `namespace: "org/team", database: "social"`). */
  namespace?: string;
  /** Bearer token for authentication (falls back to `process.env.TUCODB_TOKEN` in Node). */
  authToken?: string;
  /** Default per-request timeout in milliseconds (default: 30000). */
  timeoutMs?: number;
  /** Wire protocol for `query()` and `queryStream()` (`"json"` default, or `"ipc"` for binary TIPC). */
  protocol?: "json" | "ipc";
}

export interface ListDatabasesOptions {
  /** Filter graphs to those inside this namespace (e.g. `"org/team"`). */
  namespace?: string;
  /** Include graphs in nested sub-namespaces (default: true). */
  recursive?: boolean;
}

export interface ImportQmOptions {
  /** Optional namespace prefix combined with `name`. */
  namespace?: string;
  /** Per-request timeout in milliseconds (defaults to at least 5 minutes for large uploads). */
  timeoutMs?: number;
}

export interface QueryOptions {
  /** Per-request timeout in milliseconds (overrides the client default). */
  timeoutMs?: number;
  /** Standard `AbortSignal` to cancel the request; closing the connection cancels server-side. */
  signal?: AbortSignalLike;
  /** NDJSON batch size for streaming (default: 256). */
  batchSize?: number;
}

export interface ExplainOptions {
  /** Execute the query and include runtime profiling (`EXPLAIN ANALYZE`). */
  analyze?: boolean;
  timeoutMs?: number;
  signal?: AbortSignalLike;
}

export interface ToObjectOptions {
  /** Strip leading `?` prefixes from variable column names (default: true). */
  stripPrefix?: boolean;
}

export interface MutationSummary {
  nodesCreated: number;
  nodesDeleted: number;
  edgesCreated: number;
  edgesDeleted: number;
  labelsAdded: number;
  labelsRemoved: number;
  propertiesSet: number;
  propertiesRemoved: number;
  indexesCreated: number;
  indexesDropped: number;
  isEmpty: boolean;
}

export interface DatabaseStats {
  nodeCount: number;
  edgeCount: number;
  nodeLabelCount: number;
  nodeKeyCount: number;
  edgeKeyCount: number;
  labelCount: number;
  keyCount: number;
  secondaryIndexCount: number;
  pageCount: number;
}

export interface ExplainReport {
  analyze: boolean;
  parseTimeMs: number;
  optimizeTimeMs: number;
  executionTimeMs?: number;
  totalTimeMs: number;
  resultRows?: number;
  totalVars: number;
  namedVars: number;
  anonymousVars: number;
  text: string;
}

export interface LabelSchema {
  id: number;
  name: string;
  nodeCount: number;
  edgeCount: number;
}

export interface PropertyKeySchema {
  id: number;
  name: string;
  nodeCount: number;
  edgeCount: number;
}

export interface TensorPropertySchema {
  keyId: number;
  keyName: string;
  dtype: string;
  dim: number;
  /** Nodes that hold a tensor of this type under this key. */
  nodeCount: number;
  /** Edges that hold a tensor of this type under this key. */
  edgeCount: number;
}

export interface SecondaryIndexSchema {
  id: number;
  name: string;
  kind: string;
  target: string;
  keyOrLabel: string;
  rootPage: number;
  auxPage: number;
}

export interface SchemaSummary {
  formatVersion: string;
  stats: DatabaseStats;
  labels: LabelSchema[];
  propertyKeys: PropertyKeySchema[];
  tensors: TensorPropertySchema[];
  secondaryIndexes: SecondaryIndexSchema[];
}

export interface DatabaseEntry {
  name: string;
  namespace: string;
  loaded: boolean;
  readOnly: boolean;
}

export interface NamespaceEntry {
  name: string;
  graphCount: number;
  directGraphCount: number;
}

export interface TokenMetadata {
  id: string;
  label: string;
  role: "admin" | "read-write" | "read-only";
  graphs: string[];
  createdAt?: string;
}

export interface MintedToken extends TokenMetadata {
  token: string;
}

export type TokenRole = "admin" | "read-write" | "read-only";