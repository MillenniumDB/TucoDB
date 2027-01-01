import { DatabaseError, raiseApiError } from "./errors.js";
import { formatTable } from "./table.js";
import { Tensor } from "./tensor.js";
import type { QueryValue, ToObjectOptions } from "./types.js";

/** Media type for the TucoDB Columnar IPC (TIPC) binary wire protocol. */
export const IPC_MIME_TYPE = "application/vnd.tucodb.ipc";

/** Current TIPC protocol version. */
export const IPC_VERSION = 1;

const STREAM_HEADER_SIZE = 8;
const MESSAGE_HEADER_SIZE = 8;
const COL_DESC_SIZE = 40;
const STREAM_FLAG_MULTI_GRAPH = 0x0001;
const COL_FLAG_HAS_VALIDITY = 0x01;
const COL_FLAG_HAS_GRAPH = 0x02;

function formatScopedEdge(id: bigint, graph: string): string {
  if (/^[A-Za-z_][A-Za-z0-9_-]*$/.test(graph)) {
    return `_e${id.toString()}@${graph}`;
  }
  const escaped = graph.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  return `_e${id.toString()}@"${escaped}"`;
}

function decodeEdgeGraphDict(buf: Uint8Array): string[] {
  if (buf.byteLength < 2) {
    throw new DatabaseError("Truncated TIPC edge graph dictionary", "ERR_TUCODB_IPC");
  }
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const count = dv.getUint16(0, true);
  if (count === 0) {
    throw new DatabaseError("Empty TIPC edge graph dictionary", "ERR_TUCODB_IPC");
  }
  let pos = 2;
  const out: string[] = new Array(count);
  for (let i = 0; i < count; i++) {
    if (pos + 4 > buf.byteLength) {
      throw new DatabaseError("Truncated TIPC edge graph dictionary entry", "ERR_TUCODB_IPC");
    }
    const glen = dv.getUint32(pos, true);
    pos += 4;
    if (pos + glen > buf.byteLength) {
      throw new DatabaseError("Truncated TIPC edge graph name", "ERR_TUCODB_IPC");
    }
    out[i] = utf8Decoder.decode(buf.subarray(pos, pos + glen));
    pos += glen;
  }
  return out;
}

const MSG_SCHEMA = 1;
const MSG_RECORD_BATCH = 2;
const MSG_END_OF_STREAM = 3;
const MSG_ERROR = 4;

const MAX_SAFE_BIGINT = 9007199254740991n;
const MIN_SAFE_BIGINT = -9007199254740991n;

const utf8Decoder = new TextDecoder("utf-8", { fatal: true });

/** Physical per-column encoding tags inside a TIPC `RecordBatch`. */
export const ColumnEncoding = {
  Null: 0,
  Bool: 1,
  Int64: 2,
  Float64: 3,
  Decimal: 4,
  DateTime: 5,
  Utf8: 6,
  Label: 7,
  Key: 8,
  Edge: 9,
  Node: 10,
  FixedTensorF32: 11,
  FixedTensorF64: 12,
  Mixed: 13,
} as const;

export type ColumnEncoding = (typeof ColumnEncoding)[keyof typeof ColumnEncoding];

function align8(n: number): number {
  return (n + 7) & ~7;
}

function columnKey(col: string, stripPrefix: boolean): string {
  return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
}

function findColumn(columns: readonly string[], name: string): number {
  const stripped = name.startsWith("?") ? name.slice(1) : name;
  const idx = columns.findIndex(
    (c) => c === name || (c.startsWith("?") && c.slice(1) === stripped),
  );
  if (idx < 0) throw new DatabaseError(`Unknown column '${name}'`, "ERR_TUCODB_COLUMN");
  return idx;
}

function formatDecimalUnits(units: bigint): string {
  const neg = units < 0n;
  const abs = neg ? -units : units;
  const intPart = abs / 10000n;
  const fracPart = abs % 10000n;
  const sign = neg ? "-" : "";
  if (fracPart === 0n) return `${sign}${intPart}`;
  const fracStr = fracPart.toString().padStart(4, "0").replace(/0+$/, "");
  return `${sign}${intPart}.${fracStr}`;
}

function formatUuid(bytes: Uint8Array): string {
  let hex = "";
  for (let i = 0; i < 16; i++) {
    hex += bytes[i].toString(16).padStart(2, "0");
  }
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

function decodeDateTimeValue(kind: number, iso: string): Date | string {
  if (kind !== 1) return iso;
  const hasTz = /Z$|[+-]\d{2}:\d{2}$/.test(iso);
  const d = new Date(hasTz ? iso : `${iso}Z`);
  const ms = d.getTime();
  if (Number.isNaN(ms) || ms < -8_640_000_000_000_000 || ms > 8_640_000_000_000_000) {
    return iso;
  }
  return d;
}

function decodeNodeName(bytes: Uint8Array): string | Uint8Array {
  if (bytes.length < 1) {
    throw new DatabaseError("Truncated Node payload in TIPC stream", "ERR_TUCODB_IPC");
  }
  const kind = bytes[0];
  const payload = bytes.subarray(1);
  switch (kind) {
    case 0:
      return utf8Decoder.decode(payload);
    case 1: {
      if (payload.length !== 8) {
        throw new DatabaseError("Invalid u64 Node payload in TIPC stream", "ERR_TUCODB_IPC");
      }
      const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
      return `_n${dv.getBigUint64(0, true).toString()}`;
    }
    case 2:
      return payload.slice();
    case 3:
      if (payload.length !== 16) {
        throw new DatabaseError("Invalid UUID Node payload in TIPC stream", "ERR_TUCODB_IPC");
      }
      return formatUuid(payload);
    default:
      throw new DatabaseError(`Unknown Node name kind ${kind} in TIPC stream`, "ERR_TUCODB_IPC");
  }
}

function nodeNameDisplay(kind: number, payload: Uint8Array): string {
  switch (kind) {
    case 0:
      return utf8Decoder.decode(payload);
    case 1: {
      const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
      return `_n${dv.getBigUint64(0, true).toString()}`;
    }
    case 2: {
      let hex = "0x";
      for (let i = 0; i < payload.length; i++) hex += payload[i].toString(16).padStart(2, "0");
      return hex;
    }
    case 3:
      return formatUuid(payload);
    default:
      throw new DatabaseError(`Unknown Node name kind ${kind} in TIPC stream`, "ERR_TUCODB_IPC");
  }
}

function bigintToJsInt(v: bigint): number | bigint {
  return v >= MIN_SAFE_BIGINT && v <= MAX_SAFE_BIGINT ? Number(v) : v;
}

function decodeMixedAt(
  bytes: Uint8Array,
  state: { pos: number },
  qualifyEdges = false,
): QueryValue {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (state.pos >= bytes.length) {
    throw new DatabaseError("Truncated Mixed value in TIPC stream", "ERR_TUCODB_IPC");
  }
  const tag = bytes[state.pos++];
  switch (tag) {
    case 0:
      return null;
    case 1:
      return bytes[state.pos++] !== 0;
    case 2: {
      const v = dv.getBigInt64(state.pos, true);
      state.pos += 8;
      return bigintToJsInt(v);
    }
    case 3: {
      const v = dv.getFloat64(state.pos, true);
      state.pos += 8;
      return v;
    }
    case 4: {
      const units = dv.getBigInt64(state.pos, true);
      state.pos += 8;
      return formatDecimalUnits(units);
    }
    case 5: {
      const kind = bytes[state.pos++];
      const len = dv.getUint32(state.pos, true);
      state.pos += 4;
      const iso = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + len));
      state.pos += len;
      return decodeDateTimeValue(kind, iso);
    }
    case 6:
    case 7:
    case 8: {
      const len = dv.getUint32(state.pos, true);
      state.pos += 4;
      const s = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + len));
      state.pos += len;
      return s;
    }
    case 9: {
      const id = dv.getBigUint64(state.pos, true);
      state.pos += 8;
      return `_e${id.toString()}`;
    }
    case 15: {
      const id = dv.getBigUint64(state.pos, true);
      state.pos += 8;
      const glen = dv.getUint32(state.pos, true);
      state.pos += 4;
      const graph = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + glen));
      state.pos += glen;
      return qualifyEdges ? formatScopedEdge(id, graph) : `_e${id.toString()}`;
    }
    case 10: {
      // Node: id(u64) + name_kind(u8) + name_len(u32) + payload
      state.pos += 8; // skip internal u64 id
      const nameKind = bytes[state.pos++];
      const nameLen = dv.getUint32(state.pos, true);
      state.pos += 4;
      const payload = bytes.subarray(state.pos, state.pos + nameLen);
      state.pos += nameLen;
      const framed = new Uint8Array(1 + nameLen);
      framed[0] = nameKind;
      framed.set(payload, 1);
      return decodeNodeName(framed);
    }
    case 11: {
      const dtype = bytes[state.pos++];
      const dim = dv.getUint32(state.pos, true);
      state.pos += 4;
      if (dtype === 0) {
        const arr = new Float32Array(dim);
        for (let i = 0; i < dim; i++) {
          arr[i] = dv.getFloat32(state.pos, true);
          state.pos += 4;
        }
        return new Tensor(arr);
      }
      if (dtype === 1) {
        const arr = new Float64Array(dim);
        for (let i = 0; i < dim; i++) {
          arr[i] = dv.getFloat64(state.pos, true);
          state.pos += 8;
        }
        return new Tensor(arr);
      }
      throw new DatabaseError(`Unknown tensor dtype ${dtype} in Mixed value`, "ERR_TUCODB_IPC");
    }
    case 12: {
      const count = dv.getUint32(state.pos, true);
      state.pos += 4;
      const out: QueryValue[] = new Array(count);
      for (let i = 0; i < count; i++) out[i] = decodeMixedAt(bytes, state, qualifyEdges);
      return out;
    }
    case 13: {
      const count = dv.getUint32(state.pos, true);
      state.pos += 4;
      const out: Record<string, QueryValue> = {};
      for (let i = 0; i < count; i++) {
        const klen = dv.getUint32(state.pos, true);
        state.pos += 4;
        const key = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + klen));
        state.pos += klen;
        out[key] = decodeMixedAt(bytes, state, qualifyEdges);
      }
      return out;
    }
    case 14:
    case 16: {
      if (tag === 16) {
        const glen = dv.getUint32(state.pos, true);
        state.pos += 4 + glen;
      }
      const nNodes = dv.getUint32(state.pos, true);
      state.pos += 4;
      const nodes: string[] = new Array(nNodes);
      for (let i = 0; i < nNodes; i++) {
        state.pos += 8; // node id
        const kind = bytes[state.pos++];
        const nlen = dv.getUint32(state.pos, true);
        state.pos += 4;
        const payload = bytes.subarray(state.pos, state.pos + nlen);
        state.pos += nlen;
        nodes[i] = nodeNameDisplay(kind, payload);
      }
      const nSteps = dv.getUint32(state.pos, true);
      state.pos += 4;
      let out = `(${nodes[0] ?? ""})`;
      for (let i = 0; i < nSteps; i++) {
        state.pos += 8; // edge id
        const inverse = bytes[state.pos++] !== 0;
        const llen = dv.getUint32(state.pos, true);
        state.pos += 4;
        const label = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + llen));
        state.pos += llen;
        const arrow = inverse ? "<-[" : "-[";
        const tail = inverse ? "]-" : "]->";
        out += `${arrow}:${label}${tail}(${nodes[i + 1] ?? "?"})`;
      }
      return out;
    }
    default:
      throw new DatabaseError(`Unknown Mixed tag ${tag} in TIPC stream`, "ERR_TUCODB_IPC");
  }
}

function alignedSlice(buf: Uint8Array, align: number): Uint8Array {
  // Use `new Uint8Array(buf)` rather than `buf.slice()` so Node `Buffer` inputs actually copy
  // into a fresh 8-byte-aligned ArrayBuffer (`Buffer.prototype.slice` returns an unaligned view).
  if (buf.byteOffset % align === 0) return buf;
  return new Uint8Array(buf);
}

function asUint32View(buf: Uint8Array): Uint32Array {
  const b = alignedSlice(buf, 4);
  return new Uint32Array(b.buffer, b.byteOffset, b.byteLength >>> 2);
}

/**
 * Columnar view over a single column inside a TIPC {@link ColumnarBatch}.
 *
 * Numeric, tensor, edge, and node-ID buffers are 8-byte aligned on the wire so the typed-array
 * getters (`asInt64`, `asFloat64`, `asFloat32`, `asUint64`) return **zero-copy** views directly
 * into the underlying `ArrayBuffer` (provided the batch buffer itself is 8-byte aligned).
 */
export class ColumnView implements Iterable<QueryValue> {
  readonly name: string;
  readonly encoding: ColumnEncoding;
  readonly length: number;
  readonly nullCount: number;
  /** Fixed tensor dimension for `FixedTensorF32` / `FixedTensorF64`, otherwise `null`. */
  readonly dim: number | null;
  /** LSB-first validity bitmask (`1` = valid, `0` = null), or `null` when there are no nulls. */
  readonly validity: Uint8Array | null;

  private readonly _buf0: Uint8Array;
  private readonly _buf1: Uint8Array;
  private readonly _buf2: Uint8Array;

  private _i64?: BigInt64Array;
  private _u64?: BigUint64Array;
  private _f64?: Float64Array;
  private _f32?: Float32Array;
  private _offsets?: Uint32Array;
  private readonly _graphDict: string[] | null;
  private _graphIndices?: Uint16Array;
  private readonly _qualifyEdges: boolean;

  constructor(
    name: string,
    encoding: ColumnEncoding,
    length: number,
    nullCount: number,
    dim: number | null,
    validity: Uint8Array | null,
    buf0: Uint8Array,
    buf1: Uint8Array,
    buf2: Uint8Array,
    graphDict: string[] | null = null,
    qualifyEdges = false,
  ) {
    this.name = name;
    this.encoding = encoding;
    this.length = length;
    this.nullCount = nullCount;
    this.dim = dim;
    this.validity = validity;
    this._buf0 = buf0;
    this._buf1 = buf1;
    this._buf2 = buf2;
    this._graphDict = graphDict;
    this._qualifyEdges = qualifyEdges;
  }

  /** Returns the canonical graph name for row `index` on an `Edge` column, or `null` if absent. */
  graphAt(index: number): string | null {
    const i = index < 0 ? this.length + index : index;
    if (i < 0 || i >= this.length || !this.isValid(i) || this._graphDict === null) return null;
    if (this._graphDict.length === 1 || this._buf2.byteLength === 0) {
      return this._graphDict[0];
    }
    if (!this._graphIndices) {
      const b = alignedSlice(this._buf2, 2);
      this._graphIndices = new Uint16Array(b.buffer, b.byteOffset, this.length);
    }
    return this._graphDict[this._graphIndices[i]];
  }

  /** Returns `true` if row `index` is non-null. */
  isValid(index: number): boolean {
    if (this.encoding === ColumnEncoding.Null) return false;
    if (this.validity === null) return true;
    return (this.validity[index >>> 3] & (1 << (index & 7))) !== 0;
  }

  /** Returns `true` if row `index` is null. */
  isNull(index: number): boolean {
    return !this.isValid(index);
  }

  /**
   * Zero-copy `BigInt64Array` view for `Int64` or `Decimal` (fixed-point `10^-4` units) columns,
   * or `null` for other encodings.
   */
  asInt64(): BigInt64Array | null {
    if (this.encoding !== ColumnEncoding.Int64 && this.encoding !== ColumnEncoding.Decimal) {
      return null;
    }
    if (!this._i64) {
      const b = alignedSlice(this._buf0, 8);
      this._i64 = new BigInt64Array(b.buffer, b.byteOffset, this.length);
    }
    return this._i64;
  }

  /**
   * Zero-copy `Float64Array` view for `Float64` (`length`) or `FixedTensorF64` (flat
   * `length * dim` row-major matrix), or `null` for other encodings.
   */
  asFloat64(): Float64Array | null {
    if (
      this.encoding !== ColumnEncoding.Float64 &&
      this.encoding !== ColumnEncoding.FixedTensorF64
    ) {
      return null;
    }
    if (!this._f64) {
      const b = alignedSlice(this._buf0, 8);
      const count =
        this.encoding === ColumnEncoding.FixedTensorF64
          ? this.length * (this.dim ?? 0)
          : this.length;
      this._f64 = new Float64Array(b.buffer, b.byteOffset, count);
    }
    return this._f64;
  }

  /**
   * Zero-copy flat `Float32Array` (`length * dim` row-major matrix) for `FixedTensorF32` columns,
   * or `null` for other encodings.
   */
  asFloat32(): Float32Array | null {
    if (this.encoding !== ColumnEncoding.FixedTensorF32) return null;
    if (!this._f32) {
      const b = alignedSlice(this._buf0, 4);
      this._f32 = new Float32Array(b.buffer, b.byteOffset, this.length * (this.dim ?? 0));
    }
    return this._f32;
  }

  /**
   * Zero-copy `BigUint64Array` of internal graph IDs for `Edge` or `Node` columns, or `null`
   * for other encodings.
   */
  asUint64(): BigUint64Array | null {
    if (this.encoding !== ColumnEncoding.Edge && this.encoding !== ColumnEncoding.Node) {
      return null;
    }
    if (!this._u64) {
      const b = alignedSlice(this._buf0, 8);
      this._u64 = new BigUint64Array(b.buffer, b.byteOffset, this.length);
    }
    return this._u64;
  }

  /** Raw LSB-first bit-packed boolean buffer for `Bool` columns, or `null` for other encodings. */
  asBoolBitmap(): Uint8Array | null {
    return this.encoding === ColumnEncoding.Bool ? this._buf0 : null;
  }

  private _getOffsets(buf: Uint8Array): Uint32Array {
    if (!this._offsets) this._offsets = asUint32View(buf);
    return this._offsets;
  }

  /** Decodes a single cell at row `index` into its native JS {@link QueryValue}. */
  get(index: number): QueryValue {
    const i = index < 0 ? this.length + index : index;
    if (i < 0 || i >= this.length) {
      throw new RangeError(`Column index ${index} out of range (length ${this.length})`);
    }
    if (!this.isValid(i)) return null;

    switch (this.encoding) {
      case ColumnEncoding.Null:
        return null;
      case ColumnEncoding.Bool:
        return (this._buf0[i >>> 3] & (1 << (i & 7))) !== 0;
      case ColumnEncoding.Int64:
        return bigintToJsInt(this.asInt64()![i]);
      case ColumnEncoding.Float64:
        return this.asFloat64()![i];
      case ColumnEncoding.Decimal:
        return formatDecimalUnits(this.asInt64()![i]);
      case ColumnEncoding.DateTime: {
        const kind = this._buf0[i];
        const offsets = this._getOffsets(this._buf1);
        const iso = utf8Decoder.decode(this._buf2.subarray(offsets[i], offsets[i + 1]));
        return decodeDateTimeValue(kind, iso);
      }
      case ColumnEncoding.Utf8:
      case ColumnEncoding.Label:
      case ColumnEncoding.Key: {
        const offsets = this._getOffsets(this._buf0);
        return utf8Decoder.decode(this._buf1.subarray(offsets[i], offsets[i + 1]));
      }
      case ColumnEncoding.Edge: {
        const id = this.asUint64()![i];
        if (this._qualifyEdges && this._graphDict !== null) {
          const graph = this.graphAt(i);
          if (graph !== null) return formatScopedEdge(id, graph);
        }
        return `_e${id.toString()}`;
      }
      case ColumnEncoding.Node: {
        const offsets = this._getOffsets(this._buf1);
        return decodeNodeName(this._buf2.subarray(offsets[i], offsets[i + 1]));
      }
      case ColumnEncoding.FixedTensorF32: {
        const dim = this.dim!;
        const f32 = this.asFloat32()!;
        return new Tensor(f32.subarray(i * dim, (i + 1) * dim));
      }
      case ColumnEncoding.FixedTensorF64: {
        const dim = this.dim!;
        const f64 = this.asFloat64()!;
        return new Tensor(f64.subarray(i * dim, (i + 1) * dim));
      }
      case ColumnEncoding.Mixed: {
        const offsets = this._getOffsets(this._buf0);
        const slice = this._buf1.subarray(offsets[i], offsets[i + 1]);
        return decodeMixedAt(slice, { pos: 0 }, this._qualifyEdges);
      }
    }
  }

  /** Materializes all values in this column into a JS array. */
  toArray(): QueryValue[] {
    const out: QueryValue[] = new Array(this.length);
    for (let i = 0; i < this.length; i++) out[i] = this.get(i);
    return out;
  }

  *[Symbol.iterator](): IterableIterator<QueryValue> {
    for (let i = 0; i < this.length; i++) yield this.get(i);
  }
}

/** A single columnar batch decoded from a TIPC `RecordBatch` frame. */
export class ColumnarBatch {
  readonly columns: readonly string[];
  readonly numRows: number;
  readonly columnViews: readonly ColumnView[];

  constructor(columns: readonly string[], numRows: number, columnViews: readonly ColumnView[]) {
    this.columns = columns;
    this.numRows = numRows;
    this.columnViews = columnViews;
  }

  get numCols(): number {
    return this.columnViews.length;
  }

  /** Returns a {@link ColumnView} by 0-based index or column name (with or without `?`). */
  column(nameOrIndex: string | number): ColumnView {
    const idx =
      typeof nameOrIndex === "number"
        ? nameOrIndex < 0
          ? this.columnViews.length + nameOrIndex
          : nameOrIndex
        : findColumn(this.columns, nameOrIndex);
    if (idx < 0 || idx >= this.columnViews.length) {
      throw new RangeError(`Column index ${nameOrIndex} out of range`);
    }
    return this.columnViews[idx];
  }

  /** Converts this columnar batch into row-major JS arrays. */
  toRows(): QueryValue[][] {
    const rows: QueryValue[][] = new Array(this.numRows);
    const nCols = this.columnViews.length;
    for (let r = 0; r < this.numRows; r++) {
      const row: QueryValue[] = new Array(nCols);
      for (let c = 0; c < nCols; c++) row[c] = this.columnViews[c].get(r);
      rows[r] = row;
    }
    return rows;
  }

  /** Converts this columnar batch into an array of plain JS objects. */
  toObjects(options: ToObjectOptions = {}): Record<string, QueryValue>[] {
    const strip = options.stripPrefix ?? true;
    const keys = this.columns.map((c) => columnKey(c, strip));
    const nCols = this.columnViews.length;
    const out: Record<string, QueryValue>[] = new Array(this.numRows);
    for (let r = 0; r < this.numRows; r++) {
      const obj: Record<string, QueryValue> = {};
      for (let c = 0; c < nCols; c++) obj[keys[c]] = this.columnViews[c].get(r);
      out[r] = obj;
    }
    return out;
  }

  /** Converts this columnar batch into a column-oriented object `{ [columnName]: QueryValue[] }`. */
  toColumns(options: ToObjectOptions = {}): Record<string, QueryValue[]> {
    const strip = options.stripPrefix ?? true;
    const out: Record<string, QueryValue[]> = {};
    for (let c = 0; c < this.columnViews.length; c++) {
      out[columnKey(this.columns[c] ?? `col${c}`, strip)] = this.columnViews[c].toArray();
    }
    return out;
  }
}

/** Complete materialized result decoded from a TIPC stream. */
export class IpcResult implements Iterable<ColumnarBatch> {
  readonly columns: readonly string[];
  readonly batches: readonly ColumnarBatch[];
  readonly totalRows: number;
  readonly elapsedMs: number;

  constructor(
    columns: readonly string[],
    batches: readonly ColumnarBatch[],
    totalRows: number,
    elapsedMs: number,
  ) {
    this.columns = columns;
    this.batches = batches;
    this.totalRows = totalRows;
    this.elapsedMs = elapsedMs;
  }

  get length(): number {
    return this.totalRows;
  }

  /** Converts all batches into row-major JS arrays. */
  toRows(): QueryValue[][] {
    const rows: QueryValue[][] = [];
    for (const batch of this.batches) {
      for (const row of batch.toRows()) rows.push(row);
    }
    return rows;
  }

  /** Converts all batches into plain JS objects. */
  toObjects(options: ToObjectOptions = {}): Record<string, QueryValue>[] {
    const out: Record<string, QueryValue>[] = [];
    for (const batch of this.batches) {
      for (const obj of batch.toObjects(options)) out.push(obj);
    }
    return out;
  }

  /** Converts all batches into a column-oriented object `{ [columnName]: QueryValue[] }`. */
  toColumns(options: ToObjectOptions = {}): Record<string, QueryValue[]> {
    const strip = options.stripPrefix ?? true;
    const keys = this.columns.map((c) => columnKey(c, strip));
    const out: Record<string, QueryValue[]> = {};
    for (const k of keys) out[k] = [];
    for (const batch of this.batches) {
      for (let c = 0; c < batch.columnViews.length; c++) {
        const arr = out[keys[c]] ?? (out[keys[c]] = []);
        const view = batch.columnViews[c];
        for (let r = 0; r < view.length; r++) arr.push(view.get(r));
      }
    }
    return out;
  }

  /** Formats all rows as an ASCII table (matching `QueryResult.toString()`). */
  toString(): string {
    return formatTable([...this.columns], this.toRows());
  }

  [Symbol.iterator](): IterableIterator<ColumnarBatch> {
    return this.batches[Symbol.iterator]();
  }
}

/** Frame emitted by {@link IpcStreamDecoder.push}. */
export type IpcFrame =
  | { type: "schema"; columns: string[] }
  | { type: "batch"; batch: ColumnarBatch }
  | { type: "eos"; totalRows: number; elapsedMs: number }
  | { type: "error"; code: string; message: string };

function decodeSchemaBody(body: Uint8Array): string[] {
  if (body.length < 4) {
    throw new DatabaseError("Truncated TIPC Schema message", "ERR_TUCODB_IPC");
  }
  const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
  const numCols = dv.getUint32(0, true);
  let pos = 4;
  const cols: string[] = new Array(numCols);
  for (let i = 0; i < numCols; i++) {
    if (pos + 4 > body.length) {
      throw new DatabaseError("Truncated column name length in TIPC Schema", "ERR_TUCODB_IPC");
    }
    const len = dv.getUint32(pos, true);
    pos += 4;
    if (pos + len > body.length) {
      throw new DatabaseError("Truncated column name in TIPC Schema", "ERR_TUCODB_IPC");
    }
    cols[i] = utf8Decoder.decode(body.subarray(pos, pos + len));
    pos += len;
  }
  return cols;
}

function decodeRecordBatchBody(
  columns: readonly string[],
  body: Uint8Array,
  qualifyEdges = false,
): ColumnarBatch {
  if (body.length < 8) {
    throw new DatabaseError("Truncated TIPC RecordBatch header", "ERR_TUCODB_IPC");
  }
  const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
  const numRows = dv.getUint32(0, true);
  const numCols = dv.getUint32(4, true);
  const descEnd = 8 + numCols * COL_DESC_SIZE;
  if (body.length < descEnd) {
    throw new DatabaseError("Truncated TIPC RecordBatch descriptors", "ERR_TUCODB_IPC");
  }

  const sliceBuf = (off: number, len: number): Uint8Array => {
    if (len === 0) return body.subarray(0, 0);
    if (off + len > body.length) {
      throw new DatabaseError("TIPC buffer out of bounds", "ERR_TUCODB_IPC");
    }
    return body.subarray(off, off + len);
  };

  const views: ColumnView[] = new Array(numCols);
  for (let c = 0; c < numCols; c++) {
    const base = 8 + c * COL_DESC_SIZE;
    const encoding = body[base] as ColumnEncoding;
    if (encoding > ColumnEncoding.Mixed) {
      throw new DatabaseError(`Unknown TIPC column encoding ${encoding}`, "ERR_TUCODB_IPC");
    }
    const flags = body[base + 1];
    const extra = dv.getUint16(base + 2, true);
    const nullCount = dv.getUint32(base + 4, true);
    const valOff = dv.getUint32(base + 8, true);
    const valLen = dv.getUint32(base + 12, true);
    const b0Off = dv.getUint32(base + 16, true);
    const b0Len = dv.getUint32(base + 20, true);
    const b1Off = dv.getUint32(base + 24, true);
    const b1Len = dv.getUint32(base + 28, true);
    const b2Off = dv.getUint32(base + 32, true);
    const b2Len = dv.getUint32(base + 36, true);

    const hasValidity = (flags & COL_FLAG_HAS_VALIDITY) !== 0;
    const validity = hasValidity ? sliceBuf(valOff, valLen) : null;
    if (validity !== null && validity.byteLength < Math.ceil(numRows / 8)) {
      throw new DatabaseError("Truncated TIPC validity bitmap", "ERR_TUCODB_IPC");
    }
    const dim =
      encoding === ColumnEncoding.FixedTensorF32 || encoding === ColumnEncoding.FixedTensorF64
        ? extra + 1
        : null;
    const b0 = sliceBuf(b0Off, b0Len);
    const b1 = sliceBuf(b1Off, b1Len);
    const b2 = sliceBuf(b2Off, b2Len);
    validateColumnBuffers(encoding, numRows, dim, b0, b1);
    let graphDict: string[] | null = null;
    if (encoding === ColumnEncoding.Edge && (flags & COL_FLAG_HAS_GRAPH) !== 0) {
      graphDict = decodeEdgeGraphDict(b1);
      if (graphDict.length > 1 && b2.byteLength < numRows * 2) {
        throw new DatabaseError("Truncated TIPC Edge graph indices buffer", "ERR_TUCODB_IPC");
      }
    }

    views[c] = new ColumnView(
      columns[c] ?? `col${c}`,
      encoding,
      numRows,
      nullCount,
      dim,
      validity,
      b0,
      b1,
      b2,
      graphDict,
      qualifyEdges,
    );
  }
  return new ColumnarBatch(columns, numRows, views);
}

function validateColumnBuffers(
  encoding: ColumnEncoding,
  numRows: number,
  dim: number | null,
  b0: Uint8Array,
  b1: Uint8Array,
): void {
  const req = (buf: Uint8Array, minBytes: number, label: string) => {
    if (buf.byteLength < minBytes) {
      throw new DatabaseError(`Truncated TIPC ${label} buffer`, "ERR_TUCODB_IPC");
    }
  };
  switch (encoding) {
    case ColumnEncoding.Bool:
      req(b0, Math.ceil(numRows / 8), "Bool");
      break;
    case ColumnEncoding.Int64:
    case ColumnEncoding.Float64:
    case ColumnEncoding.Decimal:
    case ColumnEncoding.Edge:
      req(b0, numRows * 8, "fixed64");
      break;
    case ColumnEncoding.DateTime:
      req(b0, numRows, "DateTime kinds");
      req(b1, (numRows + 1) * 4, "DateTime offsets");
      break;
    case ColumnEncoding.Utf8:
    case ColumnEncoding.Label:
    case ColumnEncoding.Key:
    case ColumnEncoding.Mixed:
      req(b0, (numRows + 1) * 4, "offsets");
      break;
    case ColumnEncoding.Node:
      req(b0, numRows * 8, "Node IDs");
      req(b1, (numRows + 1) * 4, "Node offsets");
      break;
    case ColumnEncoding.FixedTensorF32:
      req(b0, numRows * (dim ?? 0) * 4, "FixedTensorF32");
      break;
    case ColumnEncoding.FixedTensorF64:
      req(b0, numRows * (dim ?? 0) * 8, "FixedTensorF64");
      break;
  }
}

function validateStreamHeader(buf: Uint8Array, offset: number): number {
  if (
    buf[offset] !== 0x54 ||
    buf[offset + 1] !== 0x49 ||
    buf[offset + 2] !== 0x50 ||
    buf[offset + 3] !== 0x43
  ) {
    throw new DatabaseError("Invalid TIPC magic header", "ERR_TUCODB_IPC");
  }
  const dv = new DataView(buf.buffer, buf.byteOffset + offset, STREAM_HEADER_SIZE);
  const version = dv.getUint16(4, true);
  if (version !== IPC_VERSION) {
    throw new DatabaseError(`Unsupported TIPC version ${version}`, "ERR_TUCODB_IPC");
  }
  return dv.getUint16(6, true);
}

/**
 * Incremental streaming decoder for TIPC (`application/vnd.tucodb.ipc`) byte streams.
 *
 * Feed chunks from a `ReadableStream` / HTTP response via {@link push} to receive decoded
 * {@link ColumnarBatch} frames as soon as each batch completes on the wire.
 */
export class IpcStreamDecoder {
  private _buf: Uint8Array = new Uint8Array(0);
  private _headerParsed = false;
  private _streamFlags = 0;
  private _columns: string[] = [];

  get columns(): readonly string[] {
    return this._columns;
  }

  get isMultiGraph(): boolean {
    return (this._streamFlags & STREAM_FLAG_MULTI_GRAPH) !== 0;
  }

  /** Appends an incoming byte chunk and returns any complete frames decoded from it. */
  push(chunk: Uint8Array): IpcFrame[] {
    if (chunk.byteLength === 0) return [];
    let data: Uint8Array;
    if (this._buf.byteLength === 0) {
      data = chunk;
    } else {
      data = new Uint8Array(this._buf.byteLength + chunk.byteLength);
      data.set(this._buf, 0);
      data.set(chunk, this._buf.byteLength);
    }

    let pos = 0;
    const frames: IpcFrame[] = [];

    if (!this._headerParsed) {
      if (data.byteLength < STREAM_HEADER_SIZE) {
        this._buf = data.slice();
        return frames;
      }
      this._streamFlags = validateStreamHeader(data, 0);
      this._headerParsed = true;
      pos = STREAM_HEADER_SIZE;
    }

    while (pos + MESSAGE_HEADER_SIZE <= data.byteLength) {
      const dv = new DataView(data.buffer, data.byteOffset + pos, MESSAGE_HEADER_SIZE);
      const msgType = data[pos];
      const bodyLen = dv.getUint32(4, true);
      const paddedLen = align8(bodyLen);
      const frameEnd = pos + MESSAGE_HEADER_SIZE + paddedLen;
      if (frameEnd > data.byteLength) break;

      const bodyStart = pos + MESSAGE_HEADER_SIZE;
      const bodySlice = data.subarray(bodyStart, bodyStart + bodyLen);
      pos = frameEnd;

      switch (msgType) {
        case MSG_SCHEMA: {
          this._columns = decodeSchemaBody(bodySlice);
          frames.push({ type: "schema", columns: [...this._columns] });
          break;
        }
        case MSG_RECORD_BATCH: {
          // Copy each streamed batch into its own 8-byte-aligned ArrayBuffer so typed arrays
          // are zero-copy inside the batch and old transport chunks can be GC'd immediately.
          const ownedBody = new Uint8Array(bodySlice);
          frames.push({
            type: "batch",
            batch: decodeRecordBatchBody(this._columns, ownedBody, this.isMultiGraph),
          });
          break;
        }
        case MSG_END_OF_STREAM: {
          if (bodySlice.byteLength < 16) {
            throw new DatabaseError("Truncated TIPC EndOfStream message", "ERR_TUCODB_IPC");
          }
          const eosDv = new DataView(
            bodySlice.buffer,
            bodySlice.byteOffset,
            bodySlice.byteLength,
          );
          const totalRows = Number(eosDv.getBigUint64(0, true));
          const elapsedMs = eosDv.getFloat64(8, true);
          frames.push({ type: "eos", totalRows, elapsedMs });
          break;
        }
        case MSG_ERROR: {
          if (bodySlice.byteLength < 8) {
            throw new DatabaseError("Truncated TIPC Error message", "ERR_TUCODB_IPC");
          }
          const errDv = new DataView(
            bodySlice.buffer,
            bodySlice.byteOffset,
            bodySlice.byteLength,
          );
          const codeLen = errDv.getUint32(0, true);
          const msgLen = errDv.getUint32(4, true);
          const code = utf8Decoder.decode(bodySlice.subarray(8, 8 + codeLen));
          const message = utf8Decoder.decode(bodySlice.subarray(8 + codeLen, 8 + codeLen + msgLen));
          frames.push({ type: "error", code, message });
          break;
        }
        default:
          throw new DatabaseError(`Unknown TIPC message type ${msgType}`, "ERR_TUCODB_IPC");
      }
    }

    this._buf = pos < data.byteLength ? data.slice(pos) : new Uint8Array(0);
    return frames;
  }

  /** Verifies that no trailing truncated bytes remain after the stream ended. */
  finish(): void {
    if (this._buf.byteLength > 0) {
      throw new DatabaseError(
        `Unexpected ${this._buf.byteLength} trailing bytes in TIPC stream`,
        "ERR_TUCODB_IPC",
      );
    }
  }
}

/**
 * Decodes a complete TIPC byte buffer into an {@link IpcResult} with **zero-copy** column views.
 *
 * Throws a typed {@link DatabaseError} subclass if the stream contains a TIPC `Error` frame.
 */
export function decodeIpcStream(bytes: Uint8Array): IpcResult {
  if (bytes.byteLength < STREAM_HEADER_SIZE) {
    throw new DatabaseError("Truncated TIPC stream header", "ERR_TUCODB_IPC");
  }
  // Ensure 8-byte base alignment once so every RecordBatch body is naturally 8-byte aligned.
  const aligned = bytes.byteOffset % 8 === 0 ? bytes : new Uint8Array(bytes);
  const streamFlags = validateStreamHeader(aligned, 0);
  const qualifyEdges = (streamFlags & STREAM_FLAG_MULTI_GRAPH) !== 0;

  let pos = STREAM_HEADER_SIZE;
  let columns: string[] = [];
  const batches: ColumnarBatch[] = [];
  let totalRows = 0;
  let elapsedMs = 0;
  let sawEos = false;

  while (pos < aligned.byteLength) {
    if (pos + MESSAGE_HEADER_SIZE > aligned.byteLength) {
      throw new DatabaseError("Truncated TIPC message header", "ERR_TUCODB_IPC");
    }
    const dv = new DataView(aligned.buffer, aligned.byteOffset + pos, MESSAGE_HEADER_SIZE);
    const msgType = aligned[pos];
    const bodyLen = dv.getUint32(4, true);
    const paddedLen = align8(bodyLen);
    const bodyStart = pos + MESSAGE_HEADER_SIZE;
    const frameEnd = bodyStart + paddedLen;
    if (frameEnd > aligned.byteLength) {
      throw new DatabaseError("Truncated TIPC message body", "ERR_TUCODB_IPC");
    }
    const body = aligned.subarray(bodyStart, bodyStart + bodyLen);
    pos = frameEnd;

    switch (msgType) {
      case MSG_SCHEMA:
        columns = decodeSchemaBody(body);
        break;
      case MSG_RECORD_BATCH:
        batches.push(decodeRecordBatchBody(columns, body, qualifyEdges));
        break;
      case MSG_END_OF_STREAM: {
        if (body.byteLength < 16) {
          throw new DatabaseError("Truncated TIPC EndOfStream message", "ERR_TUCODB_IPC");
        }
        const eosDv = new DataView(body.buffer, body.byteOffset, body.byteLength);
        totalRows = Number(eosDv.getBigUint64(0, true));
        elapsedMs = eosDv.getFloat64(8, true);
        sawEos = true;
        break;
      }
      case MSG_ERROR: {
        if (body.byteLength < 8) {
          throw new DatabaseError("Truncated TIPC Error message", "ERR_TUCODB_IPC");
        }
        const errDv = new DataView(body.buffer, body.byteOffset, body.byteLength);
        const codeLen = errDv.getUint32(0, true);
        const msgLen = errDv.getUint32(4, true);
        const code = utf8Decoder.decode(body.subarray(8, 8 + codeLen));
        const message = utf8Decoder.decode(body.subarray(8 + codeLen, 8 + codeLen + msgLen));
        raiseApiError(400, JSON.stringify({ error: { code, message } }));
        break;
      }
      default:
        throw new DatabaseError(`Unknown TIPC message type ${msgType}`, "ERR_TUCODB_IPC");
    }
  }

  if (!sawEos) {
    totalRows = batches.reduce((acc, b) => acc + b.numRows, 0);
  }
  return new IpcResult(columns, batches, totalRows, elapsedMs);
}
