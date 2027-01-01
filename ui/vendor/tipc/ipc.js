// Generated from bindings/wasm/js by ui/scripts/vendor-wasm.mjs. Do not edit.
import { GraphEdge, GraphNode, GraphPath, QueryResult, Tensor, TucoError, } from "./types.js";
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
function decodeEdgeGraphDict(buf) {
    if (buf.byteLength < 2) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC edge graph dictionary");
    }
    const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
    const count = dv.getUint16(0, true);
    if (count === 0) {
        throw new TucoError("ERR_TUCODB_IPC", "Empty TIPC edge graph dictionary");
    }
    let pos = 2;
    const out = new Array(count);
    for (let i = 0; i < count; i++) {
        if (pos + 4 > buf.byteLength) {
            throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC edge graph dictionary entry");
        }
        const glen = dv.getUint32(pos, true);
        pos += 4;
        if (pos + glen > buf.byteLength) {
            throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC edge graph name");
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
};
function align8(n) {
    return (n + 7) & ~7;
}
function columnKey(col, stripPrefix) {
    return stripPrefix && col.startsWith("?") ? col.slice(1) : col;
}
function findColumn(columns, name) {
    const stripped = name.startsWith("?") ? name.slice(1) : name;
    const idx = columns.findIndex((c) => c === name || (c.startsWith("?") && c.slice(1) === stripped));
    if (idx < 0)
        throw new TucoError("ERR_TUCODB_COLUMN", `Unknown column '${name}'`);
    return idx;
}
function formatDecimalUnits(units) {
    const neg = units < 0n;
    const abs = neg ? -units : units;
    const intPart = abs / 10000n;
    const fracPart = abs % 10000n;
    const sign = neg ? "-" : "";
    if (fracPart === 0n)
        return `${sign}${intPart}`;
    const fracStr = fracPart.toString().padStart(4, "0").replace(/0+$/, "");
    return `${sign}${intPart}.${fracStr}`;
}
function formatUuid(bytes) {
    let hex = "";
    for (let i = 0; i < 16; i++)
        hex += bytes[i].toString(16).padStart(2, "0");
    return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}
function decodeDateTimeValue(kind, iso) {
    if (kind !== 1)
        return iso;
    const hasTz = /Z$|[+-]\d{2}:\d{2}$/.test(iso);
    const d = new Date(hasTz ? iso : `${iso}Z`);
    const ms = d.getTime();
    if (Number.isNaN(ms) || ms < -8_640_000_000_000_000 || ms > 8_640_000_000_000_000) {
        return iso;
    }
    return d;
}
function decodeNodeNamePayload(kind, payload) {
    switch (kind) {
        case 0:
            return utf8Decoder.decode(payload);
        case 1: {
            if (payload.length !== 8) {
                throw new TucoError("ERR_TUCODB_IPC", "Invalid u64 Node payload in TIPC stream");
            }
            const dv = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
            return `_n${dv.getBigUint64(0, true).toString()}`;
        }
        case 2:
            return payload.slice();
        case 3:
            if (payload.length !== 16) {
                throw new TucoError("ERR_TUCODB_IPC", "Invalid UUID Node payload in TIPC stream");
            }
            return formatUuid(payload);
        default:
            throw new TucoError("ERR_TUCODB_IPC", `Unknown Node name kind ${kind} in TIPC stream`);
    }
}
function bigintToJsInt(v) {
    return v >= MIN_SAFE_BIGINT && v <= MAX_SAFE_BIGINT ? Number(v) : v;
}
function decodeMixedAt(bytes, state, qualifyEdges = false) {
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (state.pos >= bytes.length) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated Mixed value in TIPC stream");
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
            const id = Number(dv.getBigUint64(state.pos, true));
            state.pos += 8;
            return new GraphEdge(id);
        }
        case 15: {
            const id = Number(dv.getBigUint64(state.pos, true));
            state.pos += 8;
            const glen = dv.getUint32(state.pos, true);
            state.pos += 4;
            const graph = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + glen));
            state.pos += glen;
            return new GraphEdge(id, graph, qualifyEdges);
        }
        case 10: {
            const id = Number(dv.getBigUint64(state.pos, true));
            state.pos += 8;
            const nameKind = bytes[state.pos++];
            const nameLen = dv.getUint32(state.pos, true);
            state.pos += 4;
            const payload = bytes.subarray(state.pos, state.pos + nameLen);
            state.pos += nameLen;
            return new GraphNode(id, decodeNodeNamePayload(nameKind, payload));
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
            throw new TucoError("ERR_TUCODB_IPC", `Unknown tensor dtype ${dtype} in Mixed value`);
        }
        case 12: {
            const count = dv.getUint32(state.pos, true);
            state.pos += 4;
            const out = new Array(count);
            for (let i = 0; i < count; i++)
                out[i] = decodeMixedAt(bytes, state, qualifyEdges);
            return out;
        }
        case 13: {
            const count = dv.getUint32(state.pos, true);
            state.pos += 4;
            const out = {};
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
            let graph;
            if (tag === 16) {
                const glen = dv.getUint32(state.pos, true);
                state.pos += 4;
                graph = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + glen));
                state.pos += glen;
            }
            const nNodes = dv.getUint32(state.pos, true);
            state.pos += 4;
            const nodes = new Array(nNodes);
            for (let i = 0; i < nNodes; i++) {
                const nid = Number(dv.getBigUint64(state.pos, true));
                state.pos += 8;
                const kind = bytes[state.pos++];
                const nlen = dv.getUint32(state.pos, true);
                state.pos += 4;
                const payload = bytes.subarray(state.pos, state.pos + nlen);
                state.pos += nlen;
                nodes[i] = new GraphNode(nid, decodeNodeNamePayload(kind, payload));
            }
            const nSteps = dv.getUint32(state.pos, true);
            state.pos += 4;
            const steps = new Array(nSteps);
            for (let i = 0; i < nSteps; i++) {
                const eid = Number(dv.getBigUint64(state.pos, true));
                state.pos += 8;
                const inverse = bytes[state.pos++] !== 0;
                const llen = dv.getUint32(state.pos, true);
                state.pos += 4;
                const label = utf8Decoder.decode(bytes.subarray(state.pos, state.pos + llen));
                state.pos += llen;
                const here = nodes[i];
                const next = nodes[i + 1];
                steps[i] = {
                    edge: new GraphEdge(eid, graph, qualifyEdges),
                    label,
                    from: inverse ? next : here,
                    to: inverse ? here : next,
                };
            }
            return new GraphPath(nodes, steps, graph);
        }
        default:
            throw new TucoError("ERR_TUCODB_IPC", `Unknown Mixed tag ${tag} in TIPC stream`);
    }
}
function alignedSlice(buf, align) {
    return buf.byteOffset % align === 0 ? buf : new Uint8Array(buf);
}
function asUint32View(buf) {
    const b = alignedSlice(buf, 4);
    return new Uint32Array(b.buffer, b.byteOffset, b.byteLength >>> 2);
}
/** Zero-copy columnar view over a single column inside a TIPC {@link ColumnarBatch}. */
export class ColumnView {
    name;
    encoding;
    length;
    nullCount;
    dim;
    validity;
    _buf0;
    _buf1;
    _buf2;
    _i64;
    _u64;
    _f64;
    _f32;
    _offsets;
    _graphDict;
    _graphIndices;
    _qualifyEdges;
    constructor(name, encoding, length, nullCount, dim, validity, buf0, buf1, buf2, graphDict = null, qualifyEdges = false) {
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
    isValid(index) {
        if (this.encoding === ColumnEncoding.Null)
            return false;
        if (this.validity === null)
            return true;
        return (this.validity[index >>> 3] & (1 << (index & 7))) !== 0;
    }
    isNull(index) {
        return !this.isValid(index);
    }
    asInt64() {
        if (this.encoding !== ColumnEncoding.Int64 && this.encoding !== ColumnEncoding.Decimal) {
            return null;
        }
        if (!this._i64) {
            const b = alignedSlice(this._buf0, 8);
            this._i64 = new BigInt64Array(b.buffer, b.byteOffset, this.length);
        }
        return this._i64;
    }
    asFloat64() {
        if (this.encoding !== ColumnEncoding.Float64 &&
            this.encoding !== ColumnEncoding.FixedTensorF64) {
            return null;
        }
        if (!this._f64) {
            const b = alignedSlice(this._buf0, 8);
            const count = this.encoding === ColumnEncoding.FixedTensorF64
                ? this.length * (this.dim ?? 0)
                : this.length;
            this._f64 = new Float64Array(b.buffer, b.byteOffset, count);
        }
        return this._f64;
    }
    asFloat32() {
        if (this.encoding !== ColumnEncoding.FixedTensorF32)
            return null;
        if (!this._f32) {
            const b = alignedSlice(this._buf0, 4);
            this._f32 = new Float32Array(b.buffer, b.byteOffset, this.length * (this.dim ?? 0));
        }
        return this._f32;
    }
    asUint64() {
        if (this.encoding !== ColumnEncoding.Edge && this.encoding !== ColumnEncoding.Node) {
            return null;
        }
        if (!this._u64) {
            const b = alignedSlice(this._buf0, 8);
            this._u64 = new BigUint64Array(b.buffer, b.byteOffset, this.length);
        }
        return this._u64;
    }
    asBoolBitmap() {
        return this.encoding === ColumnEncoding.Bool ? this._buf0 : null;
    }
    _getOffsets(buf) {
        if (!this._offsets)
            this._offsets = asUint32View(buf);
        return this._offsets;
    }
    get(index) {
        const i = index < 0 ? this.length + index : index;
        if (i < 0 || i >= this.length) {
            throw new RangeError(`Column index ${index} out of range (length ${this.length})`);
        }
        if (!this.isValid(i))
            return null;
        switch (this.encoding) {
            case ColumnEncoding.Null:
                return null;
            case ColumnEncoding.Bool:
                return (this._buf0[i >>> 3] & (1 << (i & 7))) !== 0;
            case ColumnEncoding.Int64:
                return bigintToJsInt(this.asInt64()[i]);
            case ColumnEncoding.Float64:
                return this.asFloat64()[i];
            case ColumnEncoding.Decimal:
                return formatDecimalUnits(this.asInt64()[i]);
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
                const id = Number(this.asUint64()[i]);
                if (this._graphDict !== null) {
                    let graph;
                    if (this._graphDict.length === 1 || this._buf2.byteLength === 0) {
                        graph = this._graphDict[0];
                    }
                    else {
                        if (!this._graphIndices) {
                            const b = alignedSlice(this._buf2, 2);
                            this._graphIndices = new Uint16Array(b.buffer, b.byteOffset, this.length);
                        }
                        graph = this._graphDict[this._graphIndices[i]];
                    }
                    return new GraphEdge(id, graph, this._qualifyEdges);
                }
                return new GraphEdge(id);
            }
            case ColumnEncoding.Node: {
                const id = Number(this.asUint64()[i]);
                const offsets = this._getOffsets(this._buf1);
                const raw = this._buf2.subarray(offsets[i], offsets[i + 1]);
                if (raw.length < 1) {
                    throw new TucoError("ERR_TUCODB_IPC", "Truncated Node payload in TIPC stream");
                }
                return new GraphNode(id, decodeNodeNamePayload(raw[0], raw.subarray(1)));
            }
            case ColumnEncoding.FixedTensorF32: {
                const dim = this.dim;
                const f32 = this.asFloat32();
                return new Tensor(f32.subarray(i * dim, (i + 1) * dim));
            }
            case ColumnEncoding.FixedTensorF64: {
                const dim = this.dim;
                const f64 = this.asFloat64();
                return new Tensor(f64.subarray(i * dim, (i + 1) * dim));
            }
            case ColumnEncoding.Mixed: {
                const offsets = this._getOffsets(this._buf0);
                const slice = this._buf1.subarray(offsets[i], offsets[i + 1]);
                return decodeMixedAt(slice, { pos: 0 }, this._qualifyEdges);
            }
        }
    }
    toArray() {
        const out = new Array(this.length);
        for (let i = 0; i < this.length; i++)
            out[i] = this.get(i);
        return out;
    }
    *[Symbol.iterator]() {
        for (let i = 0; i < this.length; i++)
            yield this.get(i);
    }
}
export class ColumnarBatch {
    columns;
    numRows;
    columnViews;
    constructor(columns, numRows, columnViews) {
        this.columns = columns;
        this.numRows = numRows;
        this.columnViews = columnViews;
    }
    get numCols() {
        return this.columnViews.length;
    }
    column(nameOrIndex) {
        const idx = typeof nameOrIndex === "number"
            ? nameOrIndex < 0
                ? this.columnViews.length + nameOrIndex
                : nameOrIndex
            : findColumn(this.columns, nameOrIndex);
        if (idx < 0 || idx >= this.columnViews.length) {
            throw new RangeError(`Column index ${nameOrIndex} out of range`);
        }
        return this.columnViews[idx];
    }
    toRows() {
        const rows = new Array(this.numRows);
        const nCols = this.columnViews.length;
        for (let r = 0; r < this.numRows; r++) {
            const row = new Array(nCols);
            for (let c = 0; c < nCols; c++)
                row[c] = this.columnViews[c].get(r);
            rows[r] = row;
        }
        return rows;
    }
    toObjects(options = {}) {
        const strip = options.stripPrefix ?? true;
        const keys = this.columns.map((c) => columnKey(c, strip));
        const nCols = this.columnViews.length;
        const out = new Array(this.numRows);
        for (let r = 0; r < this.numRows; r++) {
            const obj = {};
            for (let c = 0; c < nCols; c++)
                obj[keys[c]] = this.columnViews[c].get(r);
            out[r] = obj;
        }
        return out;
    }
    /** Converts this batch into a column-oriented object `{ [columnName]: QueryValue[] }`. */
    toColumns(options = {}) {
        const strip = options.stripPrefix ?? true;
        const out = {};
        for (let c = 0; c < this.columnViews.length; c++) {
            out[columnKey(this.columns[c] ?? `col${c}`, strip)] = this.columnViews[c].toArray();
        }
        return out;
    }
}
export class IpcResult {
    columns;
    batches;
    totalRows;
    elapsedMs;
    constructor(columns, batches, totalRows, elapsedMs) {
        this.columns = columns;
        this.batches = batches;
        this.totalRows = totalRows;
        this.elapsedMs = elapsedMs;
    }
    get length() {
        return this.totalRows;
    }
    toRows() {
        const rows = [];
        for (const batch of this.batches) {
            for (const row of batch.toRows())
                rows.push(row);
        }
        return rows;
    }
    toObjects(options = {}) {
        const out = [];
        for (const batch of this.batches) {
            for (const obj of batch.toObjects(options))
                out.push(obj);
        }
        return out;
    }
    /** Converts all batches into a column-oriented object `{ [columnName]: QueryValue[] }`. */
    toColumns(options = {}) {
        const strip = options.stripPrefix ?? true;
        const keys = this.columns.map((c) => columnKey(c, strip));
        const out = {};
        for (const k of keys)
            out[k] = [];
        for (const batch of this.batches) {
            for (let c = 0; c < batch.columnViews.length; c++) {
                const arr = out[keys[c]] ?? (out[keys[c]] = []);
                const view = batch.columnViews[c];
                for (let r = 0; r < view.length; r++)
                    arr.push(view.get(r));
            }
        }
        return out;
    }
    /** Converts this columnar result into a row-oriented {@link QueryResult}. */
    toQueryResult() {
        return new QueryResult([...this.columns], this.toRows());
    }
    toString() {
        return this.toQueryResult().toString();
    }
    [Symbol.iterator]() {
        return this.batches[Symbol.iterator]();
    }
}
function decodeSchemaBody(body) {
    if (body.length < 4) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC Schema message");
    }
    const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
    const numCols = dv.getUint32(0, true);
    let pos = 4;
    const cols = new Array(numCols);
    for (let i = 0; i < numCols; i++) {
        const len = dv.getUint32(pos, true);
        pos += 4;
        cols[i] = utf8Decoder.decode(body.subarray(pos, pos + len));
        pos += len;
    }
    return cols;
}
function decodeRecordBatchBody(columns, body, qualifyEdges = false) {
    if (body.length < 8) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC RecordBatch header");
    }
    const dv = new DataView(body.buffer, body.byteOffset, body.byteLength);
    const numRows = dv.getUint32(0, true);
    const numCols = dv.getUint32(4, true);
    const descEnd = 8 + numCols * COL_DESC_SIZE;
    if (body.length < descEnd) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC RecordBatch descriptors");
    }
    const sliceBuf = (off, len) => {
        if (len === 0)
            return body.subarray(0, 0);
        if (off + len > body.length) {
            throw new TucoError("ERR_TUCODB_IPC", "TIPC buffer out of bounds");
        }
        return body.subarray(off, off + len);
    };
    const views = new Array(numCols);
    for (let c = 0; c < numCols; c++) {
        const base = 8 + c * COL_DESC_SIZE;
        const encoding = body[base];
        if (encoding > ColumnEncoding.Mixed) {
            throw new TucoError("ERR_TUCODB_IPC", `Unknown TIPC column encoding ${encoding}`);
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
        const validity = (flags & COL_FLAG_HAS_VALIDITY) !== 0 ? sliceBuf(valOff, valLen) : null;
        if (validity !== null && validity.byteLength < Math.ceil(numRows / 8)) {
            throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC validity bitmap");
        }
        const dim = encoding === ColumnEncoding.FixedTensorF32 || encoding === ColumnEncoding.FixedTensorF64
            ? extra + 1
            : null;
        const b0 = sliceBuf(b0Off, b0Len);
        const b1 = sliceBuf(b1Off, b1Len);
        const b2 = sliceBuf(b2Off, b2Len);
        validateColumnBuffers(encoding, numRows, dim, b0, b1);
        let graphDict = null;
        if (encoding === ColumnEncoding.Edge && (flags & COL_FLAG_HAS_GRAPH) !== 0) {
            graphDict = decodeEdgeGraphDict(b1);
            if (graphDict.length > 1 && b2.byteLength < numRows * 2) {
                throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC Edge graph indices buffer");
            }
        }
        views[c] = new ColumnView(columns[c] ?? `col${c}`, encoding, numRows, nullCount, dim, validity, b0, b1, b2, graphDict, qualifyEdges);
    }
    return new ColumnarBatch(columns, numRows, views);
}
function validateColumnBuffers(encoding, numRows, dim, b0, b1) {
    const req = (buf, minBytes, label) => {
        if (buf.byteLength < minBytes) {
            throw new TucoError("ERR_TUCODB_IPC", `Truncated TIPC ${label} buffer`);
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
function validateStreamHeader(buf, offset) {
    if (buf[offset] !== 0x54 ||
        buf[offset + 1] !== 0x49 ||
        buf[offset + 2] !== 0x50 ||
        buf[offset + 3] !== 0x43) {
        throw new TucoError("ERR_TUCODB_IPC", "Invalid TIPC magic header");
    }
    const dv = new DataView(buf.buffer, buf.byteOffset + offset, STREAM_HEADER_SIZE);
    const version = dv.getUint16(4, true);
    if (version !== IPC_VERSION) {
        throw new TucoError("ERR_TUCODB_IPC", `Unsupported TIPC version ${version}`);
    }
    return dv.getUint16(6, true);
}
export class IpcStreamDecoder {
    _chunks = [];
    _size = 0;
    /** Bytes to wait for before there is anything new to decode. */
    _need = STREAM_HEADER_SIZE;
    _headerParsed = false;
    _streamFlags = 0;
    _columns = [];
    get columns() {
        return this._columns;
    }
    get isMultiGraph() {
        return (this._streamFlags & STREAM_FLAG_MULTI_GRAPH) !== 0;
    }
    push(chunk) {
        if (chunk.byteLength === 0)
            return [];
        // A frame may span many chunks: join them once it is complete, not at every chunk.
        this._chunks.push(chunk);
        this._size += chunk.byteLength;
        if (this._size < this._need)
            return [];
        let data = chunk;
        if (this._chunks.length > 1) {
            data = new Uint8Array(this._size);
            let at = 0;
            for (const c of this._chunks) {
                data.set(c, at);
                at += c.byteLength;
            }
        }
        let pos = 0;
        const frames = [];
        if (!this._headerParsed) {
            this._streamFlags = validateStreamHeader(data, 0);
            this._headerParsed = true;
            pos = STREAM_HEADER_SIZE;
        }
        this._need = MESSAGE_HEADER_SIZE;
        while (pos + MESSAGE_HEADER_SIZE <= data.byteLength) {
            const dv = new DataView(data.buffer, data.byteOffset + pos, MESSAGE_HEADER_SIZE);
            const msgType = data[pos];
            const bodyLen = dv.getUint32(4, true);
            const paddedLen = align8(bodyLen);
            const frameEnd = pos + MESSAGE_HEADER_SIZE + paddedLen;
            if (frameEnd > data.byteLength) {
                this._need = frameEnd - pos;
                break;
            }
            const bodyStart = pos + MESSAGE_HEADER_SIZE;
            const bodySlice = data.subarray(bodyStart, bodyStart + bodyLen);
            pos = frameEnd;
            switch (msgType) {
                case MSG_SCHEMA:
                    this._columns = decodeSchemaBody(bodySlice);
                    frames.push({ type: "schema", columns: [...this._columns] });
                    break;
                case MSG_RECORD_BATCH:
                    frames.push({
                        type: "batch",
                        batch: decodeRecordBatchBody(this._columns, new Uint8Array(bodySlice), this.isMultiGraph),
                    });
                    break;
                case MSG_END_OF_STREAM: {
                    const eosDv = new DataView(bodySlice.buffer, bodySlice.byteOffset, bodySlice.byteLength);
                    frames.push({
                        type: "eos",
                        totalRows: Number(eosDv.getBigUint64(0, true)),
                        elapsedMs: eosDv.getFloat64(8, true),
                    });
                    break;
                }
                case MSG_ERROR: {
                    const errDv = new DataView(bodySlice.buffer, bodySlice.byteOffset, bodySlice.byteLength);
                    const codeLen = errDv.getUint32(0, true);
                    const msgLen = errDv.getUint32(4, true);
                    const code = utf8Decoder.decode(bodySlice.subarray(8, 8 + codeLen));
                    const message = utf8Decoder.decode(bodySlice.subarray(8 + codeLen, 8 + codeLen + msgLen));
                    frames.push({ type: "error", code, message });
                    break;
                }
                default:
                    throw new TucoError("ERR_TUCODB_IPC", `Unknown TIPC message type ${msgType}`);
            }
        }
        this._chunks = pos < data.byteLength ? [data.slice(pos)] : [];
        this._size = data.byteLength - pos;
        return frames;
    }
    finish() {
        if (this._size > 0) {
            throw new TucoError("ERR_TUCODB_IPC", `Unexpected ${this._size} trailing bytes in TIPC stream`);
        }
    }
}
export function decodeIpcStream(bytes) {
    if (bytes.byteLength < STREAM_HEADER_SIZE) {
        throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC stream header");
    }
    const aligned = bytes.byteOffset % 8 === 0 ? bytes : new Uint8Array(bytes);
    const streamFlags = validateStreamHeader(aligned, 0);
    const qualifyEdges = (streamFlags & STREAM_FLAG_MULTI_GRAPH) !== 0;
    let pos = STREAM_HEADER_SIZE;
    let columns = [];
    const batches = [];
    let totalRows = 0;
    let elapsedMs = 0;
    let sawEos = false;
    while (pos < aligned.byteLength) {
        if (pos + MESSAGE_HEADER_SIZE > aligned.byteLength) {
            throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC message header");
        }
        const dv = new DataView(aligned.buffer, aligned.byteOffset + pos, MESSAGE_HEADER_SIZE);
        const msgType = aligned[pos];
        const bodyLen = dv.getUint32(4, true);
        const paddedLen = align8(bodyLen);
        const bodyStart = pos + MESSAGE_HEADER_SIZE;
        const frameEnd = bodyStart + paddedLen;
        if (frameEnd > aligned.byteLength) {
            throw new TucoError("ERR_TUCODB_IPC", "Truncated TIPC message body");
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
                const eosDv = new DataView(body.buffer, body.byteOffset, body.byteLength);
                totalRows = Number(eosDv.getBigUint64(0, true));
                elapsedMs = eosDv.getFloat64(8, true);
                sawEos = true;
                break;
            }
            case MSG_ERROR: {
                const errDv = new DataView(body.buffer, body.byteOffset, body.byteLength);
                const codeLen = errDv.getUint32(0, true);
                const msgLen = errDv.getUint32(4, true);
                const code = utf8Decoder.decode(body.subarray(8, 8 + codeLen));
                const message = utf8Decoder.decode(body.subarray(8 + codeLen, 8 + codeLen + msgLen));
                throw new TucoError(code || "ERR_TUCODB_IPC", message);
            }
            default:
                throw new TucoError("ERR_TUCODB_IPC", `Unknown TIPC message type ${msgType}`);
        }
    }
    if (!sawEos) {
        totalRows = batches.reduce((acc, b) => acc + b.numRows, 0);
    }
    return new IpcResult(columns, batches, totalRows, elapsedMs);
}
