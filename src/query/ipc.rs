//! TucoDB Columnar IPC (`TIPC` v1): a zero-dependency, Arrow-IPC-inspired binary streaming
//! protocol for passing query results across HTTP, WebAssembly, Python, and Node.js.
//!
//! # Design Highlights
//! - **8-byte aligned framing & buffers:** Every message header and every column buffer starts at
//!   an 8-byte boundary relative to the start of the stream, enabling true zero-copy typed views
//!   (`BigInt64Array`, `Float64Array`, `Float32Array`, Python `memoryview`, Rust slices).
//! - **Per-batch physical column encoding:** MQL is schema-optional, so each `RecordBatch` picks
//!   the tightest homogeneous Arrow-style encoding per column (`Bool`, `Int64`, `Float64`,
//!   `Decimal`, `DateTime`, `Utf8`, `Label`, `Key`, `Edge`, `Node`, `FixedTensorF32`,
//!   `FixedTensorF64`, `Null`), seamlessly falling back to compact binary `Mixed`
//!   for heterogeneous columns, tensors that differ in type or dimension, or nested
//!   `List`/`Dict`/`Path` values.
//! - **Zero external dependencies:** Compiles identically on native targets and `wasm32`.

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Write};
use std::sync::Arc;

use crate::catalog::datetime::{DateTime, DateTimeType};
use crate::catalog::decimal::Decimal;
use crate::catalog::node_name::NodeName;
use crate::catalog::resolved::{
    ResolvedNode, ResolvedPath, ResolvedPathStep, ResolvedValue, ValueResolver,
};
use crate::catalog::tensor::Tensor;
use crate::catalog::value::Value;
use crate::error::{DatabaseError, Result};

/// 4-byte stream magic header for TucoDB Columnar IPC.
pub const IPC_MAGIC: [u8; 4] = *b"TIPC";
/// Current TIPC wire format version.
pub const IPC_VERSION: u16 = 1;
/// HTTP `Content-Type` / `Accept` media type for TIPC streams.
pub const IPC_MIME_TYPE: &str = "application/vnd.tucodb.ipc";
/// Default number of rows per `RecordBatch`.
pub const DEFAULT_IPC_BATCH_SIZE: usize = 4096;

/// Size in bytes of the stream header (`"TIPC" + version: u16 + flags: u16`).
pub const STREAM_HEADER_SIZE: usize = 8;
/// Size in bytes of each message envelope header (`msg_type: u8 + reserved: [u8; 3] + body_len: u32`).
pub const MESSAGE_HEADER_SIZE: usize = 8;
/// Size in bytes of each fixed-stride column descriptor inside a `RecordBatch`.
pub const COLUMN_DESC_SIZE: usize = 40;

/// Stream header flag indicating the query spanned 2+ graphs, so clients that render edges as
/// text should qualify them as `_e<id>@<graph>` rather than `_e<id>`.
///
/// Single-graph server/workspace streams leave this bit `0` while still carrying canonical graph
/// provenance via [`COL_FLAG_HAS_GRAPH`] / `QUALIFIED_EDGE` / `QUALIFIED_PATH` for programmatic
/// consumers (such as multi-tab UI Graph Views and inspectors).
pub const STREAM_FLAG_MULTI_GRAPH: u16 = 0x0001;

/// Column flag indicating that a non-empty LSB-first validity bitmap is present (`null_count > 0`).
pub const COL_FLAG_HAS_VALIDITY: u8 = 0x01;
/// Column flag on `ColumnEncoding::Edge` indicating multi-graph provenance is present:
/// `buf1` holds a graph-name dictionary (`count: u16` + `count` entries of `len: u32 + UTF-8`),
/// and `buf2` holds `u16[n]` dictionary indices (empty when `count == 1`).
pub const COL_FLAG_HAS_GRAPH: u8 = 0x02;

/// Top-level message type tags inside a TIPC stream.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcMessageType {
    Schema = 1,
    RecordBatch = 2,
    EndOfStream = 3,
    Error = 4,
}

impl TryFrom<u8> for IpcMessageType {
    type Error = DatabaseError;

    fn try_from(v: u8) -> Result<Self> {
        match v {
            1 => Ok(Self::Schema),
            2 => Ok(Self::RecordBatch),
            3 => Ok(Self::EndOfStream),
            4 => Ok(Self::Error),
            other => Err(DatabaseError::QueryExecution(format!(
                "Unknown TIPC message type: {other}"
            ))),
        }
    }
}

/// Physical columnar encoding selected per column per `RecordBatch`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnEncoding {
    Null = 0,
    Bool = 1,
    Int64 = 2,
    Float64 = 3,
    Decimal = 4,
    DateTime = 5,
    Utf8 = 6,
    Label = 7,
    Key = 8,
    Edge = 9,
    Node = 10,
    FixedTensorF32 = 11,
    FixedTensorF64 = 12,
    Mixed = 13,
}

impl TryFrom<u8> for ColumnEncoding {
    type Error = DatabaseError;

    fn try_from(v: u8) -> Result<Self> {
        match v {
            0 => Ok(Self::Null),
            1 => Ok(Self::Bool),
            2 => Ok(Self::Int64),
            3 => Ok(Self::Float64),
            4 => Ok(Self::Decimal),
            5 => Ok(Self::DateTime),
            6 => Ok(Self::Utf8),
            7 => Ok(Self::Label),
            8 => Ok(Self::Key),
            9 => Ok(Self::Edge),
            10 => Ok(Self::Node),
            11 => Ok(Self::FixedTensorF32),
            12 => Ok(Self::FixedTensorF64),
            13 => Ok(Self::Mixed),
            other => Err(DatabaseError::QueryExecution(format!(
                "Unknown TIPC column encoding: {other}"
            ))),
        }
    }
}

/// NodeName discriminator tags used in `Node` columns and `Mixed` values.
mod node_kind {
    pub const STRING: u8 = 0;
    pub const UINT64: u8 = 1;
    pub const HEX: u8 = 2;
    pub const UUID: u8 = 3;
}

/// Temporal discriminator tags used in `DateTime` columns and `Mixed` values.
mod dt_kind {
    pub const DATE: u8 = 0;
    pub const DATETIME: u8 = 1;
    pub const TIME: u8 = 2;
}

/// Tensor dtype tags used in `Mixed` values.
mod tensor_dtype {
    pub const F32: u8 = 0;
    pub const F64: u8 = 1;
}

/// Recursive binary value tags used inside `Mixed` columns.
mod val_tag {
    pub const NULL: u8 = 0;
    pub const BOOL: u8 = 1;
    pub const INT: u8 = 2;
    pub const DOUBLE: u8 = 3;
    pub const DECIMAL: u8 = 4;
    pub const DATETIME: u8 = 5;
    pub const STRING: u8 = 6;
    pub const LABEL: u8 = 7;
    pub const KEY: u8 = 8;
    pub const EDGE: u8 = 9;
    pub const NODE: u8 = 10;
    pub const TENSOR: u8 = 11;
    pub const LIST: u8 = 12;
    pub const DICT: u8 = 13;
    pub const PATH: u8 = 14;
    pub const QUALIFIED_EDGE: u8 = 15;
    pub const QUALIFIED_PATH: u8 = 16;
}

#[inline]
const fn align8(n: usize) -> usize {
    (n + 7) & !7
}

#[inline]
fn to_u32(n: usize, what: &str) -> Result<u32> {
    u32::try_from(n)
        .map_err(|_| DatabaseError::QueryExecution(format!("TIPC {what} exceeds 4 GiB limit")))
}

// ============================================================================
// Reusable Column-Major Batch Accumulator
// ============================================================================

/// Reusable column-major batch accumulator for zero-per-row-allocation TIPC encoding.
///
/// Instead of allocating a `Vec<ResolvedValue>` per row and then striding across rows to encode
/// columns, `IpcBatchBuffer` allocates one `Vec<ResolvedValue>` per projected column once and
/// reuses its capacity across batches via [`clear`](Self::clear). Each column is then scanned and
/// encoded as a contiguous `&[ResolvedValue]` slice.
pub struct IpcBatchBuffer {
    columns: Vec<Vec<ResolvedValue>>,
    num_rows: usize,
}

impl IpcBatchBuffer {
    /// Creates a reusable batch buffer for `num_cols` columns pre-sized for `row_capacity` rows.
    pub fn new(num_cols: usize, row_capacity: usize) -> Self {
        let cap = row_capacity.min(4096);
        let columns = (0..num_cols).map(|_| Vec::with_capacity(cap)).collect();
        Self {
            columns,
            num_rows: 0,
        }
    }

    /// Number of columns in this buffer.
    #[inline]
    pub fn num_cols(&self) -> usize {
        self.columns.len()
    }

    /// Number of rows currently accumulated in this buffer.
    #[inline]
    pub fn num_rows(&self) -> usize {
        self.num_rows
    }

    /// Returns `true` when no rows are currently buffered.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.num_rows == 0
    }

    /// Contiguous column slices (`columns().len() == num_cols()`, each of length `num_rows()`).
    #[inline]
    pub fn columns(&self) -> &[Vec<ResolvedValue>] {
        &self.columns
    }

    /// Clears all buffered rows while preserving allocated column capacities for reuse.
    pub fn clear(&mut self) {
        for col in &mut self.columns {
            col.clear();
        }
        self.num_rows = 0;
    }

    /// Resolves raw engine [`Value`]s from a single row directly into the column vectors without
    /// allocating an intermediate `Vec<ResolvedValue>`.
    ///
    /// If resolution fails partway through the row, any columns already appended for this row are
    /// rolled back so the buffer remains rectangular.
    pub fn push_row(&mut self, values: Vec<Value>, resolver: &mut ValueResolver<'_>) -> Result<()> {
        let target_row = self.num_rows;
        let num_cols = self.columns.len();
        let mut iter = values.into_iter();
        for c in 0..num_cols {
            let resolved = match iter.next() {
                Some(v) => match resolver.resolve(v) {
                    Ok(rv) => rv,
                    Err(e) => {
                        for prev in &mut self.columns[..c] {
                            prev.truncate(target_row);
                        }
                        return Err(e);
                    }
                },
                None => ResolvedValue::Null,
            };
            self.columns[c].push(resolved);
        }
        self.num_rows = target_row + 1;
        Ok(())
    }

    /// Appends an already-resolved row directly into the column vectors.
    pub fn push_resolved_row(&mut self, values: impl IntoIterator<Item = ResolvedValue>) {
        let mut iter = values.into_iter();
        for col in &mut self.columns {
            col.push(iter.next().unwrap_or(ResolvedValue::Null));
        }
        self.num_rows += 1;
    }
}

// ============================================================================
// Streaming Encoder
// ============================================================================

/// Writes framed, 8-byte-aligned TIPC messages into any [`Write`] sink.
///
/// Reuses an internal `Vec<u8>` arena across `RecordBatch` frames so steady-state multi-batch
/// encoding performs zero per-column and zero per-batch heap allocations.
pub struct IpcStreamWriter<W: Write> {
    writer: W,
    header_written: bool,
    stream_flags: u16,
    body_buf: Vec<u8>,
}

impl<W: Write> IpcStreamWriter<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer,
            header_written: false,
            stream_flags: 0,
            body_buf: Vec::new(),
        }
    }

    /// Sets raw stream header flags (`bytes[6..8]`) before the header is written.
    pub fn with_stream_flags(mut self, flags: u16) -> Self {
        self.stream_flags = flags;
        self
    }

    /// Sets or clears [`STREAM_FLAG_MULTI_GRAPH`] in the stream header.
    pub fn with_multi_graph(mut self, multi_graph: bool) -> Self {
        if multi_graph {
            self.stream_flags |= STREAM_FLAG_MULTI_GRAPH;
        } else {
            self.stream_flags &= !STREAM_FLAG_MULTI_GRAPH;
        }
        self
    }

    /// Returns a mutable reference to the underlying writer.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Consumes the writer and returns the inner sink.
    pub fn into_inner(self) -> W {
        self.writer
    }

    /// Flushes the underlying writer.
    pub fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }

    /// Writes the 8-byte TIPC stream header (`"TIPC"` + version + flags).
    pub fn write_header(&mut self) -> Result<()> {
        if self.header_written {
            return Ok(());
        }
        let mut hdr = [0u8; STREAM_HEADER_SIZE];
        hdr[0..4].copy_from_slice(&IPC_MAGIC);
        hdr[4..6].copy_from_slice(&IPC_VERSION.to_le_bytes());
        hdr[6..8].copy_from_slice(&self.stream_flags.to_le_bytes());
        self.writer.write_all(&hdr)?;
        self.header_written = true;
        Ok(())
    }

    /// Writes a `Schema` message declaring column names.
    pub fn write_schema(&mut self, columns: &[String]) -> Result<()> {
        self.write_header()?;
        self.body_buf.clear();
        encode_schema_body_into(columns, &mut self.body_buf)?;
        let body = std::mem::take(&mut self.body_buf);
        let res = self.write_frame(IpcMessageType::Schema, &body);
        self.body_buf = body;
        res
    }

    /// Encodes and writes a columnar `RecordBatch` message from a column-major
    /// [`IpcBatchBuffer`], reusing this writer's internal arena buffer with zero double-copying.
    ///
    /// Empty batches are a no-op (use `write_schema` + `write_eos` for 0-row results).
    pub fn write_batch_buffer(&mut self, batch: &IpcBatchBuffer) -> Result<()> {
        self.write_batch_columns(batch.num_rows(), batch.columns())
    }

    /// Encodes and writes a columnar `RecordBatch` message directly from column slices.
    ///
    /// Empty batches (`num_rows == 0`) are a no-op.
    pub fn write_batch_columns(
        &mut self,
        num_rows: usize,
        columns: &[Vec<ResolvedValue>],
    ) -> Result<()> {
        if num_rows == 0 {
            return Ok(());
        }
        self.write_header()?;
        self.body_buf.clear();
        encode_record_batch_body_columns(num_rows, columns, &mut self.body_buf)?;
        let body = std::mem::take(&mut self.body_buf);
        let res = self.write_frame(IpcMessageType::RecordBatch, &body);
        self.body_buf = body;
        res
    }

    /// Encodes and writes a columnar `RecordBatch` message for row-major `rows`.
    ///
    /// Empty batches are a no-op (use `write_schema` + `write_eos` for 0-row results).
    pub fn write_batch(&mut self, num_cols: usize, rows: &[Vec<ResolvedValue>]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.write_header()?;
        self.body_buf.clear();
        encode_record_batch_body_into(num_cols, rows, &mut self.body_buf)?;
        let body = std::mem::take(&mut self.body_buf);
        let res = self.write_frame(IpcMessageType::RecordBatch, &body);
        self.body_buf = body;
        res
    }

    /// Writes an `EndOfStream` message with total row count and query elapsed time.
    pub fn write_eos(&mut self, total_rows: u64, elapsed_ms: f64) -> Result<()> {
        self.write_header()?;
        let mut body = [0u8; 16];
        body[0..8].copy_from_slice(&total_rows.to_le_bytes());
        body[8..16].copy_from_slice(&elapsed_ms.to_le_bytes());
        self.write_frame(IpcMessageType::EndOfStream, &body)
    }

    /// Writes an in-stream `Error` message (used when an error occurs after streaming began).
    pub fn write_error(&mut self, code: &str, message: &str) -> Result<()> {
        self.write_header()?;
        let code_b = code.as_bytes();
        let msg_b = message.as_bytes();
        self.body_buf.clear();
        self.body_buf.reserve(8 + code_b.len() + msg_b.len());
        self.body_buf
            .extend_from_slice(&to_u32(code_b.len(), "error code")?.to_le_bytes());
        self.body_buf
            .extend_from_slice(&to_u32(msg_b.len(), "error message")?.to_le_bytes());
        self.body_buf.extend_from_slice(code_b);
        self.body_buf.extend_from_slice(msg_b);
        let body = std::mem::take(&mut self.body_buf);
        let res = self.write_frame(IpcMessageType::Error, &body);
        self.body_buf = body;
        res
    }

    fn write_frame(&mut self, msg_type: IpcMessageType, body: &[u8]) -> Result<()> {
        let body_len = to_u32(body.len(), "message body")?;
        let mut hdr = [0u8; MESSAGE_HEADER_SIZE];
        hdr[0] = msg_type as u8;
        hdr[4..8].copy_from_slice(&body_len.to_le_bytes());
        self.writer.write_all(&hdr)?;
        self.writer.write_all(body)?;
        let pad = align8(body.len()) - body.len();
        if pad > 0 {
            let zeros = [0u8; 7];
            self.writer.write_all(&zeros[..pad])?;
        }
        Ok(())
    }
}

/// Encodes a single column-major [`IpcBatchBuffer`] into a complete standalone TIPC stream
/// (`Header` + `Schema` + `RecordBatch` + `EndOfStream`).
pub fn encode_ipc_batch_buffer(
    columns: &[String],
    batch: &IpcBatchBuffer,
    elapsed_ms: f64,
) -> Result<Vec<u8>> {
    let mut writer = IpcStreamWriter::new(Vec::with_capacity(1024));
    writer.write_schema(columns)?;
    writer.write_batch_buffer(batch)?;
    writer.write_eos(batch.num_rows() as u64, elapsed_ms)?;
    Ok(writer.into_inner())
}

/// Encodes an entire materialized result set into a single TIPC byte buffer.
pub fn encode_ipc_stream(
    columns: &[String],
    rows: &[Vec<ResolvedValue>],
    batch_size: usize,
    elapsed_ms: f64,
) -> Result<Vec<u8>> {
    let batch_size = batch_size.clamp(1, 65_536);
    let mut writer = IpcStreamWriter::new(Vec::with_capacity(1024));
    writer.write_schema(columns)?;
    for chunk in rows.chunks(batch_size) {
        writer.write_batch(columns.len(), chunk)?;
    }
    writer.write_eos(rows.len() as u64, elapsed_ms)?;
    Ok(writer.into_inner())
}

/// Encodes the body of a `Schema` message.
pub fn encode_schema_body(columns: &[String]) -> Result<Vec<u8>> {
    let mut body = Vec::with_capacity(4 + columns.iter().map(|c| 4 + c.len()).sum::<usize>());
    encode_schema_body_into(columns, &mut body)?;
    Ok(body)
}

fn encode_schema_body_into(columns: &[String], body: &mut Vec<u8>) -> Result<()> {
    body.reserve(4 + columns.iter().map(|c| 4 + c.len()).sum::<usize>());
    body.extend_from_slice(&to_u32(columns.len(), "column count")?.to_le_bytes());
    for col in columns {
        let b = col.as_bytes();
        body.extend_from_slice(&to_u32(b.len(), "column name")?.to_le_bytes());
        body.extend_from_slice(b);
    }
    Ok(())
}

/// Infers the tightest physical [`ColumnEncoding`] (and optional fixed tensor dim) from a
/// contiguous column slice.
fn infer_column_encoding_slice(col: &[ResolvedValue]) -> (ColumnEncoding, u16, u32, bool) {
    let mut enc: Option<ColumnEncoding> = None;
    let mut tensor_dim: Option<usize> = None;
    let mut null_count: u32 = 0;
    let mut edge_has_graph: Option<bool> = None;

    for (row_idx, val) in col.iter().enumerate() {
        match val {
            ResolvedValue::Null => {
                null_count += 1;
                continue;
            }
            ResolvedValue::Bool(_) => enc = merge_enc(enc, ColumnEncoding::Bool),
            ResolvedValue::Int(_) => enc = merge_enc(enc, ColumnEncoding::Int64),
            ResolvedValue::Double(_) => enc = merge_enc(enc, ColumnEncoding::Float64),
            ResolvedValue::Decimal(_) => enc = merge_enc(enc, ColumnEncoding::Decimal),
            ResolvedValue::DateTime(_) => enc = merge_enc(enc, ColumnEncoding::DateTime),
            ResolvedValue::String(_) => enc = merge_enc(enc, ColumnEncoding::Utf8),
            ResolvedValue::Label(_) => enc = merge_enc(enc, ColumnEncoding::Label),
            ResolvedValue::Key(_) => enc = merge_enc(enc, ColumnEncoding::Key),
            ResolvedValue::Edge(_) => match edge_has_graph {
                None | Some(false) => {
                    edge_has_graph = Some(false);
                    enc = merge_enc(enc, ColumnEncoding::Edge);
                }
                Some(true) => enc = Some(ColumnEncoding::Mixed),
            },
            ResolvedValue::ScopedEdge { .. } => match edge_has_graph {
                None | Some(true) => {
                    edge_has_graph = Some(true);
                    enc = merge_enc(enc, ColumnEncoding::Edge);
                }
                Some(false) => enc = Some(ColumnEncoding::Mixed),
            },
            ResolvedValue::Node(_) => enc = merge_enc(enc, ColumnEncoding::Node),
            ResolvedValue::Tensor(t) => {
                let (want_enc, dim) = match t {
                    Tensor::F32(v) => (ColumnEncoding::FixedTensorF32, v.len()),
                    Tensor::F64(v) => (ColumnEncoding::FixedTensorF64, v.len()),
                };
                match enc {
                    // `extra` holds `dim - 1` in 16 bits.
                    None if (1..=65_536).contains(&dim) => {
                        enc = Some(want_enc);
                        tensor_dim = Some(dim);
                    }
                    Some(cur) if cur == want_enc && tensor_dim == Some(dim) => {}
                    _ => enc = Some(ColumnEncoding::Mixed),
                }
            }
            ResolvedValue::List(_) | ResolvedValue::Dict(_) | ResolvedValue::Path(_) => {
                enc = Some(ColumnEncoding::Mixed);
            }
        }
        if enc == Some(ColumnEncoding::Mixed) {
            for rem in &col[row_idx + 1..] {
                if matches!(rem, ResolvedValue::Null) {
                    null_count += 1;
                }
            }
            return (ColumnEncoding::Mixed, 0, null_count, false);
        }
    }

    let final_enc = enc.unwrap_or(ColumnEncoding::Null);
    let extra = match (final_enc, tensor_dim) {
        (ColumnEncoding::FixedTensorF32 | ColumnEncoding::FixedTensorF64, Some(d)) => {
            (d - 1) as u16
        }
        _ => 0,
    };
    let has_graph = final_enc == ColumnEncoding::Edge && edge_has_graph == Some(true);
    (final_enc, extra, null_count, has_graph)
}

#[inline]
fn merge_enc(cur: Option<ColumnEncoding>, next: ColumnEncoding) -> Option<ColumnEncoding> {
    match cur {
        None => Some(next),
        Some(c) if c == next => Some(c),
        Some(_) => Some(ColumnEncoding::Mixed),
    }
}

/// Encodes the body of a `RecordBatch` message (8-byte header + 40-byte column descriptors +
/// 8-byte-aligned buffer arena) from row-major `rows`.
pub fn encode_record_batch_body(num_cols: usize, rows: &[Vec<ResolvedValue>]) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    encode_record_batch_body_into(num_cols, rows, &mut body)?;
    Ok(body)
}

fn encode_record_batch_body_into(
    num_cols: usize,
    rows: &[Vec<ResolvedValue>],
    body: &mut Vec<u8>,
) -> Result<()> {
    let mut batch = IpcBatchBuffer::new(num_cols, rows.len());
    for row in rows {
        for (c, col_vec) in batch.columns.iter_mut().enumerate() {
            col_vec.push(row.get(c).cloned().unwrap_or(ResolvedValue::Null));
        }
        batch.num_rows += 1;
    }
    encode_record_batch_body_columns(batch.num_rows(), batch.columns(), body)
}

/// Encodes a `RecordBatch` body directly from column-major slices into a reusable `body` buffer
/// in a single pass per column (zero temporary per-column `Vec<u8>`s and zero double-copying).
pub fn encode_record_batch_body_columns(
    num_rows: usize,
    columns: &[Vec<ResolvedValue>],
    body: &mut Vec<u8>,
) -> Result<()> {
    let num_cols = columns.len();
    let num_rows_u32 = to_u32(num_rows, "row count")?;
    let num_cols_u32 = to_u32(num_cols, "column count")?;

    let header_and_descs_len = 8 + num_cols * COLUMN_DESC_SIZE;
    body.clear();
    body.resize(header_and_descs_len, 0);
    body[0..4].copy_from_slice(&num_rows_u32.to_le_bytes());
    body[4..8].copy_from_slice(&num_cols_u32.to_le_bytes());

    for (c, col) in columns.iter().enumerate() {
        let slice = if col.len() >= num_rows {
            &col[..num_rows]
        } else {
            col.as_slice()
        };
        let desc_off = 8 + c * COLUMN_DESC_SIZE;
        encode_column_into_body(slice, num_rows, desc_off, body)?;
    }

    let _ = to_u32(body.len(), "record batch")?;
    Ok(())
}

#[inline]
fn pad_arena_8(body: &mut Vec<u8>) {
    let aligned = align8(body.len());
    if aligned > body.len() {
        body.resize(aligned, 0);
    }
}

struct ColDescriptor {
    encoding: ColumnEncoding,
    extra_flags: u8,
    extra: u16,
    null_count: u32,
    validity: (u32, u32),
    b0: (u32, u32),
    b1: (u32, u32),
    b2: (u32, u32),
}

#[inline]
fn write_col_descriptor(body: &mut [u8], d: usize, desc: ColDescriptor) {
    let flags = (if desc.validity.1 > 0 {
        COL_FLAG_HAS_VALIDITY
    } else {
        0
    }) | desc.extra_flags;
    body[d] = desc.encoding as u8;
    body[d + 1] = flags;
    body[d + 2..d + 4].copy_from_slice(&desc.extra.to_le_bytes());
    body[d + 4..d + 8].copy_from_slice(&desc.null_count.to_le_bytes());
    body[d + 8..d + 12].copy_from_slice(&desc.validity.0.to_le_bytes());
    body[d + 12..d + 16].copy_from_slice(&desc.validity.1.to_le_bytes());
    body[d + 16..d + 20].copy_from_slice(&desc.b0.0.to_le_bytes());
    body[d + 20..d + 24].copy_from_slice(&desc.b0.1.to_le_bytes());
    body[d + 24..d + 28].copy_from_slice(&desc.b1.0.to_le_bytes());
    body[d + 28..d + 32].copy_from_slice(&desc.b1.1.to_le_bytes());
    body[d + 32..d + 36].copy_from_slice(&desc.b2.0.to_le_bytes());
    body[d + 36..d + 40].copy_from_slice(&desc.b2.1.to_le_bytes());
}

fn encode_column_into_body(
    col: &[ResolvedValue],
    n: usize,
    desc_off: usize,
    body: &mut Vec<u8>,
) -> Result<()> {
    let (encoding, extra, inferred_nulls, has_graph) = infer_column_encoding_slice(col);
    let missing_tail = n.saturating_sub(col.len()) as u32;
    let null_count = inferred_nulls + missing_tail;

    if encoding == ColumnEncoding::Null {
        write_col_descriptor(
            body,
            desc_off,
            ColDescriptor {
                encoding: ColumnEncoding::Null,
                extra_flags: 0,
                extra: 0,
                null_count: n as u32,
                validity: (0, 0),
                b0: (0, 0),
                b1: (0, 0),
                b2: (0, 0),
            },
        );
        return Ok(());
    }

    // 1. Validity bitmap written directly into `body` (omitted when null_count == 0).
    let validity_desc = if null_count > 0 {
        pad_arena_8(body);
        let val_start = body.len();
        let byte_len = n.div_ceil(8);
        body.resize(val_start + byte_len, 0);
        for (i, v) in col.iter().enumerate() {
            if !matches!(v, ResolvedValue::Null) {
                body[val_start + (i >> 3)] |= 1u8 << (i & 7);
            }
        }
        (
            to_u32(val_start, "validity offset")?,
            to_u32(byte_len, "validity length")?,
        )
    } else {
        (0, 0)
    };

    let b0_desc;
    let mut b1_desc = (0u32, 0u32);
    let mut b2_desc = (0u32, 0u32);

    // 2. Column data buffers written directly into `body` (zero temporary Vec<u8>s!).
    match encoding {
        ColumnEncoding::Null => unreachable!(),
        ColumnEncoding::Bool => {
            pad_arena_8(body);
            let start = body.len();
            let byte_len = n.div_ceil(8);
            body.resize(start + byte_len, 0);
            for (i, v) in col.iter().enumerate() {
                if matches!(v, ResolvedValue::Bool(true)) {
                    body[start + (i >> 3)] |= 1u8 << (i & 7);
                }
            }
            b0_desc = (to_u32(start, "bool offset")?, to_u32(byte_len, "bool len")?);
        }
        ColumnEncoding::Int64 => {
            pad_arena_8(body);
            let start = body.len();
            body.reserve(n * 8);
            for v in col {
                let x = match v {
                    ResolvedValue::Int(x) => *x,
                    _ => 0,
                };
                body.extend_from_slice(&x.to_le_bytes());
            }
            if missing_tail > 0 {
                body.resize(start + n * 8, 0);
            }
            b0_desc = (to_u32(start, "int64 offset")?, to_u32(n * 8, "int64 len")?);
        }
        ColumnEncoding::Float64 => {
            pad_arena_8(body);
            let start = body.len();
            body.reserve(n * 8);
            for v in col {
                let x = match v {
                    ResolvedValue::Double(x) => *x,
                    _ => 0.0,
                };
                body.extend_from_slice(&x.to_le_bytes());
            }
            if missing_tail > 0 {
                body.resize(start + n * 8, 0);
            }
            b0_desc = (to_u32(start, "f64 offset")?, to_u32(n * 8, "f64 len")?);
        }
        ColumnEncoding::Decimal => {
            pad_arena_8(body);
            let start = body.len();
            body.reserve(n * 8);
            for v in col {
                let units = match v {
                    ResolvedValue::Decimal(d) => d.units(),
                    _ => 0,
                };
                body.extend_from_slice(&units.to_le_bytes());
            }
            if missing_tail > 0 {
                body.resize(start + n * 8, 0);
            }
            b0_desc = (
                to_u32(start, "decimal offset")?,
                to_u32(n * 8, "decimal len")?,
            );
        }
        ColumnEncoding::DateTime => {
            // b0: kinds[n] (u8), b1: offsets[n+1] (u32), b2: UTF-8 ISO bytes
            pad_arena_8(body);
            let b0_start = body.len();
            body.resize(b0_start + n, 0);

            pad_arena_8(body);
            let b1_start = body.len();
            let b1_len = (n + 1) * 4;
            body.resize(b1_start + b1_len, 0);

            pad_arena_8(body);
            let b2_start = body.len();
            for i in 0..n {
                if let Some(ResolvedValue::DateTime(dt)) = col.get(i) {
                    body[b0_start + i] = match dt.kind() {
                        DateTimeType::Date => dt_kind::DATE,
                        DateTimeType::DateTime => dt_kind::DATETIME,
                        DateTimeType::Time => dt_kind::TIME,
                    };
                    let iso = dt.to_iso_string();
                    body.extend_from_slice(iso.as_bytes());
                }
                let rel = to_u32(body.len() - b2_start, "datetime buffer")?;
                let off_pos = b1_start + (i + 1) * 4;
                body[off_pos..off_pos + 4].copy_from_slice(&rel.to_le_bytes());
            }
            let b2_len = body.len() - b2_start;
            b0_desc = (to_u32(b0_start, "dt kinds offset")?, to_u32(n, "dt kinds")?);
            b1_desc = (
                to_u32(b1_start, "dt offsets offset")?,
                to_u32(b1_len, "dt offsets")?,
            );
            if b2_len > 0 {
                b2_desc = (
                    to_u32(b2_start, "dt data offset")?,
                    to_u32(b2_len, "dt data")?,
                );
            }
        }
        ColumnEncoding::Utf8 | ColumnEncoding::Label | ColumnEncoding::Key => {
            // b0: offsets[n+1] (u32), b1: UTF-8 bytes
            pad_arena_8(body);
            let b0_start = body.len();
            let b0_len = (n + 1) * 4;
            body.resize(b0_start + b0_len, 0);

            pad_arena_8(body);
            let b1_start = body.len();
            for i in 0..n {
                if let Some(
                    ResolvedValue::String(s) | ResolvedValue::Label(s) | ResolvedValue::Key(s),
                ) = col.get(i)
                {
                    body.extend_from_slice(s.as_bytes());
                }
                let rel = to_u32(body.len() - b1_start, "string buffer")?;
                let off_pos = b0_start + (i + 1) * 4;
                body[off_pos..off_pos + 4].copy_from_slice(&rel.to_le_bytes());
            }
            let b1_len = body.len() - b1_start;
            b0_desc = (
                to_u32(b0_start, "str offsets offset")?,
                to_u32(b0_len, "str offsets")?,
            );
            if b1_len > 0 {
                b1_desc = (
                    to_u32(b1_start, "str data offset")?,
                    to_u32(b1_len, "str data")?,
                );
            }
        }
        ColumnEncoding::Edge => {
            pad_arena_8(body);
            let start = body.len();
            body.reserve(n * 8);
            if has_graph {
                let mut dict_list: Vec<&str> = Vec::new();
                let mut dict_map: HashMap<&str, u16> = HashMap::new();
                let mut row_indices: Vec<u16> = Vec::with_capacity(n);

                for v in col {
                    match v {
                        ResolvedValue::ScopedEdge { id, graph } => {
                            body.extend_from_slice(&id.to_le_bytes());
                            let idx = if let Some(&existing) = dict_map.get(graph.as_ref()) {
                                existing
                            } else {
                                let new_idx = u16::try_from(dict_list.len()).map_err(|_| {
                                    DatabaseError::QueryExecution(
                                        "TIPC edge graph dictionary exceeds u16::MAX entries"
                                            .into(),
                                    )
                                })?;
                                dict_list.push(graph.as_ref());
                                dict_map.insert(graph.as_ref(), new_idx);
                                new_idx
                            };
                            row_indices.push(idx);
                        }
                        _ => {
                            body.extend_from_slice(&0u64.to_le_bytes());
                            row_indices.push(0);
                        }
                    }
                }
                if missing_tail > 0 {
                    body.resize(start + n * 8, 0);
                    row_indices.resize(n, 0);
                }
                b0_desc = (to_u32(start, "edge offset")?, to_u32(n * 8, "edge len")?);

                // b1: graph dictionary (`count: u16` + `count` entries of `len: u32 + UTF-8`)
                pad_arena_8(body);
                let b1_start = body.len();
                let count_u16 = dict_list.len() as u16;
                body.extend_from_slice(&count_u16.to_le_bytes());
                for g in &dict_list {
                    body.extend_from_slice(&to_u32(g.len(), "edge graph name")?.to_le_bytes());
                    body.extend_from_slice(g.as_bytes());
                }
                let b1_len = body.len() - b1_start;
                b1_desc = (
                    to_u32(b1_start, "edge graph dict offset")?,
                    to_u32(b1_len, "edge graph dict len")?,
                );

                // b2: per-row u16 indices ONLY when > 1 distinct graph appears in this batch
                if dict_list.len() > 1 {
                    pad_arena_8(body);
                    let b2_start = body.len();
                    body.reserve(n * 2);
                    for idx in row_indices {
                        body.extend_from_slice(&idx.to_le_bytes());
                    }
                    b2_desc = (
                        to_u32(b2_start, "edge graph idx offset")?,
                        to_u32(n * 2, "edge graph idx len")?,
                    );
                }
            } else {
                for v in col {
                    let id = match v {
                        ResolvedValue::Edge(id) => *id,
                        _ => 0,
                    };
                    body.extend_from_slice(&id.to_le_bytes());
                }
                if missing_tail > 0 {
                    body.resize(start + n * 8, 0);
                }
                b0_desc = (to_u32(start, "edge offset")?, to_u32(n * 8, "edge len")?);
            }
        }
        ColumnEncoding::Node => {
            // b0: ids[n] (u64), b1: offsets[n+1] (u32), b2: name payloads
            pad_arena_8(body);
            let b0_start = body.len();
            let b0_len = n * 8;
            body.resize(b0_start + b0_len, 0);

            pad_arena_8(body);
            let b1_start = body.len();
            let b1_len = (n + 1) * 4;
            body.resize(b1_start + b1_len, 0);

            pad_arena_8(body);
            let b2_start = body.len();
            for i in 0..n {
                if let Some(ResolvedValue::Node(node)) = col.get(i) {
                    let id_pos = b0_start + i * 8;
                    body[id_pos..id_pos + 8].copy_from_slice(&node.id.to_le_bytes());
                    write_node_name_entry(body, &node.name);
                }
                let rel = to_u32(body.len() - b2_start, "node name buffer")?;
                let off_pos = b1_start + (i + 1) * 4;
                body[off_pos..off_pos + 4].copy_from_slice(&rel.to_le_bytes());
            }
            let b2_len = body.len() - b2_start;
            b0_desc = (
                to_u32(b0_start, "node ids offset")?,
                to_u32(b0_len, "node ids")?,
            );
            b1_desc = (
                to_u32(b1_start, "node offsets offset")?,
                to_u32(b1_len, "node offsets")?,
            );
            if b2_len > 0 {
                b2_desc = (
                    to_u32(b2_start, "node names offset")?,
                    to_u32(b2_len, "node names")?,
                );
            }
        }
        ColumnEncoding::FixedTensorF32 => {
            let dim = extra as usize + 1;
            let total_bytes = n * dim * 4;
            pad_arena_8(body);
            let start = body.len();
            body.reserve(total_bytes);
            for v in col {
                if let ResolvedValue::Tensor(Tensor::F32(vals)) = v {
                    for &x in vals.iter() {
                        body.extend_from_slice(&x.to_le_bytes());
                    }
                } else {
                    body.resize(body.len() + dim * 4, 0);
                }
            }
            if missing_tail > 0 {
                body.resize(start + total_bytes, 0);
            }
            b0_desc = (
                to_u32(start, "tensor f32 offset")?,
                to_u32(total_bytes, "tensor f32 len")?,
            );
        }
        ColumnEncoding::FixedTensorF64 => {
            let dim = extra as usize + 1;
            let total_bytes = n * dim * 8;
            pad_arena_8(body);
            let start = body.len();
            body.reserve(total_bytes);
            for v in col {
                if let ResolvedValue::Tensor(Tensor::F64(vals)) = v {
                    for &x in vals.iter() {
                        body.extend_from_slice(&x.to_le_bytes());
                    }
                } else {
                    body.resize(body.len() + dim * 8, 0);
                }
            }
            if missing_tail > 0 {
                body.resize(start + total_bytes, 0);
            }
            b0_desc = (
                to_u32(start, "tensor f64 offset")?,
                to_u32(total_bytes, "tensor f64 len")?,
            );
        }
        ColumnEncoding::Mixed => {
            pad_arena_8(body);
            let b0_start = body.len();
            let b0_len = (n + 1) * 4;
            body.resize(b0_start + b0_len, 0);

            pad_arena_8(body);
            let b1_start = body.len();
            for i in 0..n {
                if let Some(val) = col.get(i)
                    && !matches!(val, ResolvedValue::Null)
                {
                    write_mixed_value(body, val)?;
                }
                let rel = to_u32(body.len() - b1_start, "mixed value buffer")?;
                let off_pos = b0_start + (i + 1) * 4;
                body[off_pos..off_pos + 4].copy_from_slice(&rel.to_le_bytes());
            }
            let b1_len = body.len() - b1_start;
            b0_desc = (
                to_u32(b0_start, "mixed offsets")?,
                to_u32(b0_len, "mixed offsets len")?,
            );
            if b1_len > 0 {
                b1_desc = (
                    to_u32(b1_start, "mixed data")?,
                    to_u32(b1_len, "mixed data len")?,
                );
            }
        }
    }

    write_col_descriptor(
        body,
        desc_off,
        ColDescriptor {
            encoding,
            extra_flags: if has_graph { COL_FLAG_HAS_GRAPH } else { 0 },
            extra,
            null_count,
            validity: validity_desc,
            b0: b0_desc,
            b1: b1_desc,
            b2: b2_desc,
        },
    );
    Ok(())
}

fn write_node_name_entry(out: &mut Vec<u8>, name: &NodeName) {
    match name {
        NodeName::String(s) => {
            out.push(node_kind::STRING);
            out.extend_from_slice(s.as_bytes());
        }
        NodeName::Uint64(v) => {
            out.push(node_kind::UINT64);
            out.extend_from_slice(&v.to_le_bytes());
        }
        NodeName::Hex(bytes) => {
            out.push(node_kind::HEX);
            out.extend_from_slice(bytes);
        }
        NodeName::Uuid(bytes) => {
            out.push(node_kind::UUID);
            out.extend_from_slice(bytes);
        }
    }
}

fn write_tensor_payload(out: &mut Vec<u8>, t: &Tensor) -> Result<()> {
    match t {
        Tensor::F32(vals) => {
            out.push(tensor_dtype::F32);
            out.extend_from_slice(&to_u32(vals.len(), "tensor dim")?.to_le_bytes());
            for &x in vals.iter() {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        Tensor::F64(vals) => {
            out.push(tensor_dtype::F64);
            out.extend_from_slice(&to_u32(vals.len(), "tensor dim")?.to_le_bytes());
            for &x in vals.iter() {
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
    }
    Ok(())
}

fn write_mixed_node(out: &mut Vec<u8>, node: &ResolvedNode) -> Result<()> {
    out.extend_from_slice(&node.id.to_le_bytes());
    match &node.name {
        NodeName::String(s) => {
            out.push(node_kind::STRING);
            out.extend_from_slice(&to_u32(s.len(), "node string")?.to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        NodeName::Uint64(v) => {
            out.push(node_kind::UINT64);
            out.extend_from_slice(&8u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        NodeName::Hex(bytes) => {
            out.push(node_kind::HEX);
            out.extend_from_slice(&to_u32(bytes.len(), "node hex")?.to_le_bytes());
            out.extend_from_slice(bytes);
        }
        NodeName::Uuid(bytes) => {
            out.push(node_kind::UUID);
            out.extend_from_slice(&16u32.to_le_bytes());
            out.extend_from_slice(bytes);
        }
    }
    Ok(())
}

fn write_mixed_value(out: &mut Vec<u8>, val: &ResolvedValue) -> Result<()> {
    match val {
        ResolvedValue::Null => out.push(val_tag::NULL),
        ResolvedValue::Bool(b) => {
            out.push(val_tag::BOOL);
            out.push(u8::from(*b));
        }
        ResolvedValue::Int(i) => {
            out.push(val_tag::INT);
            out.extend_from_slice(&i.to_le_bytes());
        }
        ResolvedValue::Double(f) => {
            out.push(val_tag::DOUBLE);
            out.extend_from_slice(&f.to_le_bytes());
        }
        ResolvedValue::Decimal(d) => {
            out.push(val_tag::DECIMAL);
            out.extend_from_slice(&d.units().to_le_bytes());
        }
        ResolvedValue::DateTime(dt) => {
            out.push(val_tag::DATETIME);
            let k = match dt.kind() {
                DateTimeType::Date => dt_kind::DATE,
                DateTimeType::DateTime => dt_kind::DATETIME,
                DateTimeType::Time => dt_kind::TIME,
            };
            out.push(k);
            let iso = dt.to_iso_string();
            out.extend_from_slice(&to_u32(iso.len(), "datetime string")?.to_le_bytes());
            out.extend_from_slice(iso.as_bytes());
        }
        ResolvedValue::String(s) => {
            out.push(val_tag::STRING);
            out.extend_from_slice(&to_u32(s.len(), "string")?.to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        ResolvedValue::Label(s) => {
            out.push(val_tag::LABEL);
            out.extend_from_slice(&to_u32(s.len(), "label")?.to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        ResolvedValue::Key(s) => {
            out.push(val_tag::KEY);
            out.extend_from_slice(&to_u32(s.len(), "key")?.to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        ResolvedValue::Edge(id) => {
            out.push(val_tag::EDGE);
            out.extend_from_slice(&id.to_le_bytes());
        }
        ResolvedValue::ScopedEdge { id, graph } => {
            out.push(val_tag::QUALIFIED_EDGE);
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&to_u32(graph.len(), "scoped edge graph")?.to_le_bytes());
            out.extend_from_slice(graph.as_bytes());
        }
        ResolvedValue::Node(node) => {
            out.push(val_tag::NODE);
            write_mixed_node(out, node)?;
        }
        ResolvedValue::Tensor(t) => {
            out.push(val_tag::TENSOR);
            write_tensor_payload(out, t)?;
        }
        ResolvedValue::List(items) => {
            out.push(val_tag::LIST);
            out.extend_from_slice(&to_u32(items.len(), "list length")?.to_le_bytes());
            for item in items {
                write_mixed_value(out, item)?;
            }
        }
        ResolvedValue::Dict(map) => {
            out.push(val_tag::DICT);
            out.extend_from_slice(&to_u32(map.len(), "dict length")?.to_le_bytes());
            for (k, v) in map {
                out.extend_from_slice(&to_u32(k.len(), "dict key")?.to_le_bytes());
                out.extend_from_slice(k.as_bytes());
                write_mixed_value(out, v)?;
            }
        }
        ResolvedValue::Path(path) => {
            if let Some(graph) = &path.graph {
                out.push(val_tag::QUALIFIED_PATH);
                out.extend_from_slice(&to_u32(graph.len(), "path graph")?.to_le_bytes());
                out.extend_from_slice(graph.as_bytes());
            } else {
                out.push(val_tag::PATH);
            }
            out.extend_from_slice(&to_u32(path.nodes.len(), "path nodes")?.to_le_bytes());
            for node in &path.nodes {
                write_mixed_node(out, node)?;
            }
            out.extend_from_slice(&to_u32(path.steps.len(), "path steps")?.to_le_bytes());
            for step in &path.steps {
                out.extend_from_slice(&step.edge_id.to_le_bytes());
                out.push(u8::from(step.inverse));
                out.extend_from_slice(&to_u32(step.label.len(), "path step label")?.to_le_bytes());
                out.extend_from_slice(step.label.as_bytes());
            }
        }
    }
    Ok(())
}

// ============================================================================
// Reference Decoder (Rust)
// ============================================================================

/// A decoded TIPC stream containing schema, columnar batches, and stream metadata.
#[derive(Debug, Clone)]
pub struct DecodedIpcStream {
    pub stream_flags: u16,
    pub columns: Vec<String>,
    pub batches: Vec<DecodedBatch>,
    pub total_rows: u64,
    pub elapsed_ms: f64,
    pub error: Option<(String, String)>,
}

impl DecodedIpcStream {
    /// Returns `true` if the stream header sets [`STREAM_FLAG_MULTI_GRAPH`].
    #[inline]
    pub fn is_multi_graph(&self) -> bool {
        (self.stream_flags & STREAM_FLAG_MULTI_GRAPH) != 0
    }

    /// Materializes all batches into row-major `Vec<Vec<ResolvedValue>>`.
    pub fn into_rows(self) -> Vec<Vec<ResolvedValue>> {
        let total: usize = self.batches.iter().map(|b| b.num_rows).sum();
        let mut out = Vec::with_capacity(total);
        for batch in self.batches {
            out.extend(batch.into_rows());
        }
        out
    }
}

/// One decoded columnar `RecordBatch`.
#[derive(Debug, Clone)]
pub struct DecodedBatch {
    pub num_rows: usize,
    pub encodings: Vec<ColumnEncoding>,
    pub columns: Vec<Vec<ResolvedValue>>,
}

impl DecodedBatch {
    /// Transposes columnar values into row-major `Vec<Vec<ResolvedValue>>`.
    pub fn into_rows(self) -> Vec<Vec<ResolvedValue>> {
        let num_cols = self.columns.len();
        let mut rows: Vec<Vec<ResolvedValue>> = (0..self.num_rows)
            .map(|_| Vec::with_capacity(num_cols))
            .collect();
        for col in self.columns {
            for (r, val) in col.into_iter().enumerate() {
                rows[r].push(val);
            }
        }
        rows
    }
}

/// Decodes a complete TIPC byte slice into [`DecodedIpcStream`].
pub fn decode_ipc_stream(bytes: &[u8]) -> Result<DecodedIpcStream> {
    if bytes.len() < STREAM_HEADER_SIZE {
        return Err(DatabaseError::QueryExecution(
            "Truncated TIPC stream header".into(),
        ));
    }
    if bytes[0..4] != IPC_MAGIC {
        return Err(DatabaseError::QueryExecution(
            "Invalid TIPC stream magic header".into(),
        ));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != IPC_VERSION {
        return Err(DatabaseError::QueryExecution(format!(
            "Unsupported TIPC version {version} (expected {IPC_VERSION})"
        )));
    }
    let stream_flags = u16::from_le_bytes([bytes[6], bytes[7]]);

    let mut pos = STREAM_HEADER_SIZE;
    let mut columns = Vec::new();
    let mut batches = Vec::new();
    let mut total_rows = 0u64;
    let mut elapsed_ms = 0.0f64;
    let mut error = None;

    while pos < bytes.len() {
        if bytes.len() - pos < MESSAGE_HEADER_SIZE {
            return Err(DatabaseError::QueryExecution(
                "Truncated TIPC message header".into(),
            ));
        }
        let msg_type = IpcMessageType::try_from(bytes[pos])?;
        let body_len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        pos += MESSAGE_HEADER_SIZE;

        let padded_len = align8(body_len);
        if bytes.len() - pos < padded_len {
            return Err(DatabaseError::QueryExecution(
                "Truncated TIPC message body".into(),
            ));
        }
        let body = &bytes[pos..pos + body_len];
        pos += padded_len;

        match msg_type {
            IpcMessageType::Schema => {
                columns = decode_schema_body(body)?;
            }
            IpcMessageType::RecordBatch => {
                batches.push(decode_record_batch_body(body)?);
            }
            IpcMessageType::EndOfStream => {
                if body.len() < 16 {
                    return Err(DatabaseError::QueryExecution(
                        "Truncated TIPC EndOfStream message".into(),
                    ));
                }
                total_rows = u64::from_le_bytes(body[0..8].try_into().unwrap());
                elapsed_ms = f64::from_le_bytes(body[8..16].try_into().unwrap());
                break;
            }
            IpcMessageType::Error => {
                if body.len() < 8 {
                    return Err(DatabaseError::QueryExecution(
                        "Truncated TIPC Error message".into(),
                    ));
                }
                let code_len = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
                let msg_len = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
                if body.len() < 8 + code_len + msg_len {
                    return Err(DatabaseError::QueryExecution(
                        "Truncated TIPC Error payload".into(),
                    ));
                }
                let code = std::str::from_utf8(&body[8..8 + code_len])
                    .map_err(|e| DatabaseError::QueryExecution(format!("Invalid UTF-8: {e}")))?
                    .to_string();
                let msg = std::str::from_utf8(&body[8 + code_len..8 + code_len + msg_len])
                    .map_err(|e| DatabaseError::QueryExecution(format!("Invalid UTF-8: {e}")))?
                    .to_string();
                error = Some((code, msg));
                break;
            }
        }
    }

    Ok(DecodedIpcStream {
        stream_flags,
        columns,
        batches,
        total_rows,
        elapsed_ms,
        error,
    })
}

fn decode_schema_body(body: &[u8]) -> Result<Vec<String>> {
    let mut r = SliceReader::new(body);
    let num_cols = r.read_u32()? as usize;
    let mut cols = Vec::with_capacity(num_cols);
    for _ in 0..num_cols {
        let len = r.read_u32()? as usize;
        let s = r.read_str(len)?;
        cols.push(s.to_string());
    }
    Ok(cols)
}

fn slice_buf(body: &[u8], off: u32, len: u32) -> Result<&[u8]> {
    let start = off as usize;
    let end = start
        .checked_add(len as usize)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC buffer offset overflow".into()))?;
    body.get(start..end)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC buffer out of bounds".into()))
}

#[inline]
fn is_valid(validity: &[u8], row: usize) -> bool {
    validity.is_empty() || ((validity[row >> 3] >> (row & 7)) & 1) != 0
}

fn read_offset(buf: &[u8], idx: usize) -> Result<usize> {
    let start = idx
        .checked_mul(4)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC offset index overflow".into()))?;
    let end = start
        .checked_add(4)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC offset index overflow".into()))?;
    let bytes: [u8; 4] = buf
        .get(start..end)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC offset buffer out of bounds".into()))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes) as usize)
}

fn read_offset_slice<'a>(offsets: &[u8], data: &'a [u8], row: usize) -> Result<&'a [u8]> {
    let s0 = read_offset(offsets, row)?;
    let s1 = read_offset(offsets, row + 1)?;
    if s0 > s1 {
        return Err(DatabaseError::QueryExecution(
            "TIPC offsets are not monotonic".into(),
        ));
    }
    data.get(s0..s1)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC variable buffer out of bounds".into()))
}

fn require_buf_len(buf: &[u8], required: usize, label: &str) -> Result<()> {
    if buf.len() < required {
        return Err(DatabaseError::QueryExecution(format!(
            "Truncated TIPC {label} buffer (need {required} bytes, got {})",
            buf.len()
        )));
    }
    Ok(())
}

fn checked_byte_len(a: usize, b: usize, label: &str) -> Result<usize> {
    a.checked_mul(b)
        .ok_or_else(|| DatabaseError::QueryExecution(format!("TIPC {label} size overflow")))
}

fn decode_record_batch_body(body: &[u8]) -> Result<DecodedBatch> {
    if body.len() < 8 {
        return Err(DatabaseError::QueryExecution(
            "Truncated TIPC RecordBatch header".into(),
        ));
    }
    let num_rows = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
    let num_cols = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
    let desc_table_end = checked_byte_len(num_cols, COLUMN_DESC_SIZE, "descriptor table")?
        .checked_add(8)
        .ok_or_else(|| DatabaseError::QueryExecution("TIPC descriptor table overflow".into()))?;
    if body.len() < desc_table_end {
        return Err(DatabaseError::QueryExecution(
            "Truncated TIPC column descriptor table".into(),
        ));
    }

    let mut encodings = Vec::with_capacity(num_cols);
    let mut columns = Vec::with_capacity(num_cols);

    for c in 0..num_cols {
        let d = 8 + c * COLUMN_DESC_SIZE;
        let encoding = ColumnEncoding::try_from(body[d])?;
        let flags = body[d + 1];
        let extra = u16::from_le_bytes([body[d + 2], body[d + 3]]);
        let val_off = u32::from_le_bytes(body[d + 8..d + 12].try_into().unwrap());
        let val_len = u32::from_le_bytes(body[d + 12..d + 16].try_into().unwrap());
        let b0_off = u32::from_le_bytes(body[d + 16..d + 20].try_into().unwrap());
        let b0_len = u32::from_le_bytes(body[d + 20..d + 24].try_into().unwrap());
        let b1_off = u32::from_le_bytes(body[d + 24..d + 28].try_into().unwrap());
        let b1_len = u32::from_le_bytes(body[d + 28..d + 32].try_into().unwrap());
        let b2_off = u32::from_le_bytes(body[d + 32..d + 36].try_into().unwrap());
        let b2_len = u32::from_le_bytes(body[d + 36..d + 40].try_into().unwrap());

        let validity = if (flags & COL_FLAG_HAS_VALIDITY) != 0 {
            slice_buf(body, val_off, val_len)?
        } else {
            &[]
        };
        if !validity.is_empty() && validity.len() < num_rows.div_ceil(8) {
            return Err(DatabaseError::QueryExecution(
                "Truncated TIPC validity bitmap".into(),
            ));
        }

        let b0 = slice_buf(body, b0_off, b0_len)?;
        let b1 = slice_buf(body, b1_off, b1_len)?;
        let b2 = slice_buf(body, b2_off, b2_len)?;

        let mut col_vals = Vec::with_capacity(num_rows);
        match encoding {
            ColumnEncoding::Null => {
                col_vals.resize(num_rows, ResolvedValue::Null);
            }
            ColumnEncoding::Bool => {
                require_buf_len(b0, num_rows.div_ceil(8), "Bool")?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let bit = (b0[i >> 3] >> (i & 7)) & 1;
                        col_vals.push(ResolvedValue::Bool(bit != 0));
                    }
                }
            }
            ColumnEncoding::Int64 => {
                require_buf_len(b0, checked_byte_len(num_rows, 8, "Int64")?, "Int64")?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let v = i64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                        col_vals.push(ResolvedValue::Int(v));
                    }
                }
            }
            ColumnEncoding::Float64 => {
                require_buf_len(b0, checked_byte_len(num_rows, 8, "Float64")?, "Float64")?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let v = f64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                        col_vals.push(ResolvedValue::Double(v));
                    }
                }
            }
            ColumnEncoding::Decimal => {
                require_buf_len(b0, checked_byte_len(num_rows, 8, "Decimal")?, "Decimal")?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let units = i64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                        col_vals.push(ResolvedValue::Decimal(Decimal::from_units(units)));
                    }
                }
            }
            ColumnEncoding::DateTime => {
                require_buf_len(b0, num_rows, "DateTime kinds")?;
                require_buf_len(
                    b1,
                    checked_byte_len(num_rows + 1, 4, "DateTime offsets")?,
                    "DateTime offsets",
                )?;
                for (i, &kind) in b0.iter().enumerate().take(num_rows) {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let slice = read_offset_slice(b1, b2, i)?;
                        let iso = std::str::from_utf8(slice).map_err(|e| {
                            DatabaseError::QueryExecution(format!("Invalid UTF-8 datetime: {e}"))
                        })?;
                        let dt = parse_dt_kind(kind, iso)?;
                        col_vals.push(ResolvedValue::DateTime(dt));
                    }
                }
            }
            ColumnEncoding::Utf8 | ColumnEncoding::Label | ColumnEncoding::Key => {
                require_buf_len(
                    b0,
                    checked_byte_len(num_rows + 1, 4, "string offsets")?,
                    "string offsets",
                )?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let slice = read_offset_slice(b0, b1, i)?;
                        let text = std::str::from_utf8(slice).map_err(|e| {
                            DatabaseError::QueryExecution(format!("Invalid UTF-8 string: {e}"))
                        })?;
                        let arc: Arc<str> = Arc::from(text);
                        col_vals.push(match encoding {
                            ColumnEncoding::Utf8 => ResolvedValue::String(arc),
                            ColumnEncoding::Label => ResolvedValue::Label(arc),
                            ColumnEncoding::Key => ResolvedValue::Key(arc),
                            _ => unreachable!(),
                        });
                    }
                }
            }
            ColumnEncoding::Edge => {
                require_buf_len(b0, checked_byte_len(num_rows, 8, "Edge")?, "Edge")?;
                if (flags & COL_FLAG_HAS_GRAPH) != 0 {
                    let mut dr = SliceReader::new(b1);
                    let dict_count =
                        u16::from_le_bytes(dr.read_bytes(2)?.try_into().unwrap()) as usize;
                    if dict_count == 0 {
                        return Err(DatabaseError::QueryExecution(
                            "TIPC Edge column has COL_FLAG_HAS_GRAPH set with empty graph dictionary"
                                .into(),
                        ));
                    }
                    let mut dict: Vec<Arc<str>> = Vec::with_capacity(dict_count);
                    for _ in 0..dict_count {
                        let glen = dr.read_u32()? as usize;
                        dict.push(Arc::from(dr.read_str(glen)?));
                    }
                    if dict_count > 1 {
                        require_buf_len(
                            b2,
                            checked_byte_len(num_rows, 2, "Edge graph indices")?,
                            "Edge graph indices",
                        )?;
                    }
                    for i in 0..num_rows {
                        if !is_valid(validity, i) {
                            col_vals.push(ResolvedValue::Null);
                        } else {
                            let id = u64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                            let gidx = if dict_count == 1 || b2.is_empty() {
                                0usize
                            } else {
                                u16::from_le_bytes(b2[i * 2..i * 2 + 2].try_into().unwrap())
                                    as usize
                            };
                            let graph = dict.get(gidx).ok_or_else(|| {
                                DatabaseError::QueryExecution(format!(
                                    "TIPC Edge graph index {gidx} out of bounds (dict len {dict_count})"
                                ))
                            })?;
                            col_vals.push(ResolvedValue::ScopedEdge {
                                id,
                                graph: Arc::clone(graph),
                            });
                        }
                    }
                } else {
                    for i in 0..num_rows {
                        if !is_valid(validity, i) {
                            col_vals.push(ResolvedValue::Null);
                        } else {
                            let id = u64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                            col_vals.push(ResolvedValue::Edge(id));
                        }
                    }
                }
            }
            ColumnEncoding::Node => {
                require_buf_len(b0, checked_byte_len(num_rows, 8, "Node IDs")?, "Node IDs")?;
                require_buf_len(
                    b1,
                    checked_byte_len(num_rows + 1, 4, "Node offsets")?,
                    "Node offsets",
                )?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let id = u64::from_le_bytes(b0[i * 8..i * 8 + 8].try_into().unwrap());
                        let entry = read_offset_slice(b1, b2, i)?;
                        let name = decode_node_name_entry(entry)?;
                        col_vals.push(ResolvedValue::Node(Arc::new(ResolvedNode { id, name })));
                    }
                }
            }
            ColumnEncoding::FixedTensorF32 => {
                let dim = extra as usize + 1;
                let row_bytes = checked_byte_len(dim, 4, "FixedTensorF32 row")?;
                require_buf_len(
                    b0,
                    checked_byte_len(num_rows, row_bytes, "FixedTensorF32")?,
                    "FixedTensorF32",
                )?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let base = i * row_bytes;
                        let mut vals = Vec::with_capacity(dim);
                        for j in 0..dim {
                            let off = base + j * 4;
                            vals.push(f32::from_le_bytes(b0[off..off + 4].try_into().unwrap()));
                        }
                        col_vals.push(ResolvedValue::Tensor(Tensor::F32(Arc::from(vals))));
                    }
                }
            }
            ColumnEncoding::FixedTensorF64 => {
                let dim = extra as usize + 1;
                let row_bytes = checked_byte_len(dim, 8, "FixedTensorF64 row")?;
                require_buf_len(
                    b0,
                    checked_byte_len(num_rows, row_bytes, "FixedTensorF64")?,
                    "FixedTensorF64",
                )?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let base = i * row_bytes;
                        let mut vals = Vec::with_capacity(dim);
                        for j in 0..dim {
                            let off = base + j * 8;
                            vals.push(f64::from_le_bytes(b0[off..off + 8].try_into().unwrap()));
                        }
                        col_vals.push(ResolvedValue::Tensor(Tensor::F64(Arc::from(vals))));
                    }
                }
            }
            ColumnEncoding::Mixed => {
                require_buf_len(
                    b0,
                    checked_byte_len(num_rows + 1, 4, "Mixed offsets")?,
                    "Mixed offsets",
                )?;
                for i in 0..num_rows {
                    if !is_valid(validity, i) {
                        col_vals.push(ResolvedValue::Null);
                    } else {
                        let slice = read_offset_slice(b0, b1, i)?;
                        let mut r = SliceReader::new(slice);
                        col_vals.push(read_mixed_value(&mut r)?);
                    }
                }
            }
        }

        encodings.push(encoding);
        columns.push(col_vals);
    }

    Ok(DecodedBatch {
        num_rows,
        encodings,
        columns,
    })
}

fn parse_dt_kind(kind: u8, iso: &str) -> Result<DateTime> {
    let res = match kind {
        dt_kind::DATE => DateTime::parse_date(iso),
        dt_kind::DATETIME => DateTime::parse_datetime(iso),
        dt_kind::TIME => DateTime::parse_time(iso),
        other => Err(format!("Unknown TIPC DateTime kind: {other}")),
    };
    res.map_err(DatabaseError::QueryExecution)
}

fn decode_node_name_entry(entry: &[u8]) -> Result<NodeName> {
    if entry.is_empty() {
        return Err(DatabaseError::QueryExecution(
            "Empty TIPC node name entry".into(),
        ));
    }
    let kind = entry[0];
    let payload = &entry[1..];
    decode_node_name_parts(kind, payload)
}

fn decode_node_name_parts(kind: u8, payload: &[u8]) -> Result<NodeName> {
    match kind {
        node_kind::STRING => {
            let s = std::str::from_utf8(payload)
                .map_err(|e| DatabaseError::QueryExecution(format!("Invalid UTF-8 node: {e}")))?;
            Ok(NodeName::String(s.to_string()))
        }
        node_kind::UINT64 => {
            if payload.len() != 8 {
                return Err(DatabaseError::QueryExecution(
                    "Invalid TIPC uint64 node payload length".into(),
                ));
            }
            Ok(NodeName::Uint64(u64::from_le_bytes(
                payload.try_into().unwrap(),
            )))
        }
        node_kind::HEX => Ok(NodeName::from_hex_bytes(payload)),
        node_kind::UUID => {
            let arr: [u8; 16] = payload.try_into().map_err(|_| {
                DatabaseError::QueryExecution("Invalid TIPC UUID node payload length".into())
            })?;
            Ok(NodeName::Uuid(arr))
        }
        other => Err(DatabaseError::QueryExecution(format!(
            "Unknown TIPC node name kind: {other}"
        ))),
    }
}

struct SliceReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> SliceReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| DatabaseError::QueryExecution("TIPC slice overflow".into()))?;
        let slice = self.data.get(self.pos..end).ok_or_else(|| {
            DatabaseError::QueryExecution("Unexpected EOF in TIPC payload".into())
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read_bytes(4)?.try_into().unwrap()))
    }

    fn read_u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    fn read_i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    fn read_f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.read_bytes(4)?.try_into().unwrap()))
    }

    fn read_f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    fn read_str(&mut self, n: usize) -> Result<&'a str> {
        std::str::from_utf8(self.read_bytes(n)?)
            .map_err(|e| DatabaseError::QueryExecution(format!("Invalid UTF-8 in TIPC: {e}")))
    }
}

fn read_tensor_payload(r: &mut SliceReader<'_>) -> Result<Tensor> {
    let dtype = r.read_u8()?;
    let dim = r.read_u32()? as usize;
    match dtype {
        tensor_dtype::F32 => {
            let mut vals = Vec::with_capacity(dim);
            for _ in 0..dim {
                vals.push(r.read_f32()?);
            }
            Ok(Tensor::F32(Arc::from(vals)))
        }
        tensor_dtype::F64 => {
            let mut vals = Vec::with_capacity(dim);
            for _ in 0..dim {
                vals.push(r.read_f64()?);
            }
            Ok(Tensor::F64(Arc::from(vals)))
        }
        other => Err(DatabaseError::QueryExecution(format!(
            "Unknown TIPC tensor dtype: {other}"
        ))),
    }
}

fn read_mixed_node(r: &mut SliceReader<'_>) -> Result<ResolvedNode> {
    let id = r.read_u64()?;
    let kind = r.read_u8()?;
    let len = r.read_u32()? as usize;
    let payload = r.read_bytes(len)?;
    let name = decode_node_name_parts(kind, payload)?;
    Ok(ResolvedNode { id, name })
}

fn read_mixed_value(r: &mut SliceReader<'_>) -> Result<ResolvedValue> {
    let tag = r.read_u8()?;
    match tag {
        val_tag::NULL => Ok(ResolvedValue::Null),
        val_tag::BOOL => Ok(ResolvedValue::Bool(r.read_u8()? != 0)),
        val_tag::INT => Ok(ResolvedValue::Int(r.read_i64()?)),
        val_tag::DOUBLE => Ok(ResolvedValue::Double(r.read_f64()?)),
        val_tag::DECIMAL => Ok(ResolvedValue::Decimal(Decimal::from_units(r.read_i64()?))),
        val_tag::DATETIME => {
            let kind = r.read_u8()?;
            let len = r.read_u32()? as usize;
            let iso = r.read_str(len)?;
            Ok(ResolvedValue::DateTime(parse_dt_kind(kind, iso)?))
        }
        val_tag::STRING => {
            let len = r.read_u32()? as usize;
            Ok(ResolvedValue::String(Arc::from(r.read_str(len)?)))
        }
        val_tag::LABEL => {
            let len = r.read_u32()? as usize;
            Ok(ResolvedValue::Label(Arc::from(r.read_str(len)?)))
        }
        val_tag::KEY => {
            let len = r.read_u32()? as usize;
            Ok(ResolvedValue::Key(Arc::from(r.read_str(len)?)))
        }
        val_tag::EDGE => Ok(ResolvedValue::Edge(r.read_u64()?)),
        val_tag::QUALIFIED_EDGE => {
            let id = r.read_u64()?;
            let glen = r.read_u32()? as usize;
            let graph = Arc::from(r.read_str(glen)?);
            Ok(ResolvedValue::ScopedEdge { id, graph })
        }
        val_tag::NODE => Ok(ResolvedValue::Node(Arc::new(read_mixed_node(r)?))),
        val_tag::TENSOR => Ok(ResolvedValue::Tensor(read_tensor_payload(r)?)),
        val_tag::LIST => {
            let count = r.read_u32()? as usize;
            let mut items = Vec::with_capacity(count);
            for _ in 0..count {
                items.push(read_mixed_value(r)?);
            }
            Ok(ResolvedValue::List(items))
        }
        val_tag::DICT => {
            let count = r.read_u32()? as usize;
            let mut map = BTreeMap::new();
            for _ in 0..count {
                let klen = r.read_u32()? as usize;
                let k = r.read_str(klen)?.to_string();
                let v = read_mixed_value(r)?;
                map.insert(k, v);
            }
            Ok(ResolvedValue::Dict(map))
        }
        val_tag::PATH | val_tag::QUALIFIED_PATH => {
            let graph = if tag == val_tag::QUALIFIED_PATH {
                let glen = r.read_u32()? as usize;
                Some(Arc::from(r.read_str(glen)?))
            } else {
                None
            };
            let n_nodes = r.read_u32()? as usize;
            let mut nodes = Vec::with_capacity(n_nodes);
            for _ in 0..n_nodes {
                nodes.push(Arc::new(read_mixed_node(r)?));
            }
            let n_steps = r.read_u32()? as usize;
            let mut steps = Vec::with_capacity(n_steps);
            for _ in 0..n_steps {
                let edge_id = r.read_u64()?;
                let inverse = r.read_u8()? != 0;
                let llen = r.read_u32()? as usize;
                let label = Arc::from(r.read_str(llen)?);
                steps.push(ResolvedPathStep {
                    edge_id,
                    label,
                    inverse,
                });
            }
            Ok(ResolvedValue::Path(Box::new(ResolvedPath {
                nodes,
                steps,
                graph,
            })))
        }
        other => Err(DatabaseError::QueryExecution(format!(
            "Unknown TIPC mixed value tag: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Database, Params};

    #[test]
    fn round_trips_all_column_encodings_and_mixed_columns() {
        let cols: Vec<String> = [
            "c_null", "c_bool", "c_int", "c_dbl", "c_dec", "c_dt", "c_str", "c_lbl", "c_key",
            "c_edge", "c_node", "c_f32", "c_f64", "c_var_t", "c_mixed",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let n1 = Arc::new(ResolvedNode {
            id: 10,
            name: NodeName::String("Ada".into()),
        });
        let n2 = Arc::new(ResolvedNode {
            id: 11,
            name: NodeName::Uint64(42),
        });
        let n3 = Arc::new(ResolvedNode {
            id: 12,
            name: NodeName::hex_from_str("0xCAFE").unwrap(),
        });
        let n4 = Arc::new(ResolvedNode {
            id: 13,
            name: NodeName::uuid_from_str("123e4567-e89b-12d3-a456-426614174000").unwrap(),
        });

        let mut dict = BTreeMap::new();
        dict.insert("k".into(), ResolvedValue::Int(99));
        dict.insert(
            "nested".into(),
            ResolvedValue::List(vec![
                ResolvedValue::String(Arc::from("hi")),
                ResolvedValue::Null,
            ]),
        );

        let path = ResolvedValue::Path(Box::new(ResolvedPath {
            nodes: vec![Arc::clone(&n1), Arc::clone(&n2)],
            steps: vec![ResolvedPathStep {
                edge_id: 77,
                label: Arc::from("KNOWS"),
                inverse: false,
            }],
            graph: None,
        }));

        let rows = vec![
            vec![
                ResolvedValue::Null,
                ResolvedValue::Bool(true),
                ResolvedValue::Int(i64::MIN),
                ResolvedValue::Double(1.25),
                ResolvedValue::Decimal(Decimal::parse("19.95").unwrap()),
                ResolvedValue::DateTime(DateTime::parse_date("2025-01-15").unwrap()),
                ResolvedValue::String(Arc::from("hello\0world")),
                ResolvedValue::Label(Arc::from("Person")),
                ResolvedValue::Key(Arc::from("name")),
                ResolvedValue::Edge(1),
                ResolvedValue::Node(Arc::clone(&n1)),
                ResolvedValue::Tensor(Tensor::F32(Arc::from([1.0f32, -2.5, 0.25]))),
                ResolvedValue::Tensor(Tensor::F64(Arc::from([0.1f64, 0.2]))),
                ResolvedValue::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0]))),
                ResolvedValue::Int(123),
            ],
            vec![
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Double(f64::INFINITY),
                ResolvedValue::Null,
                ResolvedValue::DateTime(
                    DateTime::parse_datetime("2025-01-15T10:30:00.125Z").unwrap(),
                ),
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Node(Arc::clone(&n2)),
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::Tensor(Tensor::F64(Arc::from([1.0f64, 2.0, 3.0]))),
                ResolvedValue::Dict(dict),
            ],
            vec![
                ResolvedValue::Null,
                ResolvedValue::Bool(false),
                ResolvedValue::Int(i64::MAX),
                ResolvedValue::Double(f64::NEG_INFINITY),
                ResolvedValue::Decimal(Decimal::parse("-0.0001").unwrap()),
                ResolvedValue::DateTime(DateTime::parse_time("07:15:00+02:00").unwrap()),
                ResolvedValue::String(Arc::from("café")),
                ResolvedValue::Label(Arc::from("Engineer")),
                ResolvedValue::Key(Arc::from("age")),
                ResolvedValue::Edge(999),
                ResolvedValue::Node(Arc::clone(&n3)),
                ResolvedValue::Tensor(Tensor::F32(Arc::from([0.0f32, 0.5, 1.0]))),
                ResolvedValue::Tensor(Tensor::F64(Arc::from([-3.5f64, 4.5]))),
                ResolvedValue::Null,
                path,
            ],
            vec![
                ResolvedValue::Null,
                ResolvedValue::Bool(true),
                ResolvedValue::Int(0),
                ResolvedValue::Null,
                ResolvedValue::Decimal(Decimal::parse("0").unwrap()),
                ResolvedValue::Null,
                ResolvedValue::String(Arc::from("")),
                ResolvedValue::Label(Arc::from("Org")),
                ResolvedValue::Key(Arc::from("id")),
                ResolvedValue::Edge(0),
                ResolvedValue::Node(Arc::clone(&n4)),
                ResolvedValue::Tensor(Tensor::F32(Arc::from([3.0f32, 4.0, 5.0]))),
                ResolvedValue::Tensor(Tensor::F64(Arc::from([6.0f64, 7.0]))),
                ResolvedValue::Tensor(Tensor::F32(Arc::from([8.0f32, 9.0, 10.0]))),
                ResolvedValue::Null,
            ],
        ];

        let encoded = encode_ipc_stream(&cols, &rows, 10, 1.5).unwrap();
        // Verify 8-byte alignment of entire stream
        assert_eq!(encoded.len() % 8, 0);

        let decoded = decode_ipc_stream(&encoded).unwrap();
        assert_eq!(decoded.columns, cols);
        assert_eq!(decoded.total_rows, 4);
        assert_eq!(decoded.elapsed_ms, 1.5);
        assert!(decoded.error.is_none());
        assert_eq!(decoded.batches.len(), 1);

        // Verify tightest columnar encodings were inferred
        assert_eq!(
            decoded.batches[0].encodings,
            vec![
                ColumnEncoding::Null,
                ColumnEncoding::Bool,
                ColumnEncoding::Int64,
                ColumnEncoding::Float64,
                ColumnEncoding::Decimal,
                ColumnEncoding::DateTime,
                ColumnEncoding::Utf8,
                ColumnEncoding::Label,
                ColumnEncoding::Key,
                ColumnEncoding::Edge,
                ColumnEncoding::Node,
                ColumnEncoding::FixedTensorF32,
                ColumnEncoding::FixedTensorF64,
                ColumnEncoding::Mixed,
                ColumnEncoding::Mixed,
            ]
        );

        assert_eq!(decoded.into_rows(), rows);
    }

    #[test]
    fn database_query_ipc_streams_multi_batch() {
        let dir = tempfile::TempDir::new().unwrap();
        let db = Database::create(dir.path().join("ipc.db")).unwrap();
        db.execute(
            r#"INSERT
                (A :Person {name: "Ada", age: 36, emb: tensor([1.0, 0.5], FLOAT32)}),
                (B :Person {name: "Alan", age: 41, emb: tensor([0.0, 1.0], FLOAT32)}),
                (C :Person {name: "Grace", age: 85, emb: tensor([0.5, 0.5], FLOAT32)}),
                (A)-[:INSPIRED]->(B),
                (B)-[:KNOWS]->(C)
            "#,
        )
        .unwrap();

        let bytes = db
            .query_ipc(
                "MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age, ?p.emb ORDER BY ?p.age ASC",
                &Params::new(),
                2,
            )
            .unwrap();

        let decoded = decode_ipc_stream(&bytes).unwrap();
        assert_eq!(decoded.columns, vec!["?p", "?p.name", "?p.age", "?p.emb"]);
        assert_eq!(decoded.batches.len(), 2);
        assert_eq!(decoded.batches[0].num_rows, 2);
        assert_eq!(decoded.batches[1].num_rows, 1);
        assert_eq!(decoded.total_rows, 3);
        assert_eq!(
            decoded.batches[0].encodings,
            vec![
                ColumnEncoding::Node,
                ColumnEncoding::Utf8,
                ColumnEncoding::Int64,
                ColumnEncoding::FixedTensorF32,
            ]
        );
        let rows = decoded.into_rows();
        assert_eq!(rows[0][1], ResolvedValue::String(Arc::from("Ada")));
        assert_eq!(rows[1][2], ResolvedValue::Int(41));
        assert_eq!(rows[2][1], ResolvedValue::String(Arc::from("Grace")));
    }

    #[test]
    fn error_frame_round_trips() {
        let mut w = IpcStreamWriter::new(Vec::new());
        w.write_schema(&["?x".into()]).unwrap();
        w.write_error("TIMEOUT", "Query timed out").unwrap();
        let decoded = decode_ipc_stream(&w.into_inner()).unwrap();
        assert_eq!(decoded.columns, vec!["?x"]);
        assert_eq!(
            decoded.error,
            Some(("TIMEOUT".into(), "Query timed out".into()))
        );
    }

    #[test]
    fn batch_buffer_reuses_capacity_and_handles_empty_strings() {
        let cols = vec!["?s".to_string(), "?i".to_string(), "?n".to_string()];
        let mut buf = IpcBatchBuffer::new(3, 8);
        buf.push_resolved_row([
            ResolvedValue::String(Arc::from("")),
            ResolvedValue::Int(1),
            ResolvedValue::Null,
        ]);
        buf.push_resolved_row([
            ResolvedValue::String(Arc::from("")),
            ResolvedValue::Null,
            ResolvedValue::Null,
        ]);
        let cap_before = buf.columns()[0].capacity();

        let bytes = encode_ipc_batch_buffer(&cols, &buf, 0.5).unwrap();
        let decoded = decode_ipc_stream(&bytes).unwrap();
        assert_eq!(decoded.total_rows, 2);
        assert_eq!(
            decoded.batches[0].encodings,
            vec![
                ColumnEncoding::Utf8,
                ColumnEncoding::Int64,
                ColumnEncoding::Null
            ]
        );
        assert_eq!(
            decoded.batches[0].columns[0],
            vec![
                ResolvedValue::String(Arc::from("")),
                ResolvedValue::String(Arc::from(""))
            ]
        );
        assert_eq!(
            decoded.batches[0].columns[1],
            vec![ResolvedValue::Int(1), ResolvedValue::Null]
        );

        // Clearing keeps column vector capacities intact for the next batch.
        buf.clear();
        assert!(buf.is_empty());
        assert_eq!(buf.columns()[0].capacity(), cap_before);
    }

    #[test]
    fn zero_row_stream_round_trips() {
        let cols = vec!["?a".to_string(), "?b".to_string()];
        let bytes = encode_ipc_stream(&cols, &[], 4096, 0.25).unwrap();
        let decoded = decode_ipc_stream(&bytes).unwrap();
        assert_eq!(decoded.columns, cols);
        assert!(decoded.batches.is_empty());
        assert_eq!(decoded.total_rows, 0);
        assert_eq!(decoded.elapsed_ms, 0.25);
        assert!(decoded.error.is_none());
    }

    #[test]
    fn malformed_and_truncated_streams_return_err_without_panicking() {
        // 1. Empty / short header / bad magic / wrong version
        assert!(decode_ipc_stream(&[]).is_err());
        assert!(decode_ipc_stream(b"TIP").is_err());
        assert!(decode_ipc_stream(b"NOPE\x01\x00\x00\x00").is_err());
        assert!(decode_ipc_stream(b"TIPC\x02\x00\x00\x00").is_err());

        // 2. Valid stream truncated at every possible byte boundary (except valid frame boundaries)
        let valid = encode_ipc_stream(
            &["?i".into(), "?s".into(), "?t".into()],
            &[
                vec![
                    ResolvedValue::Int(1),
                    ResolvedValue::String(Arc::from("hi")),
                    ResolvedValue::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0]))),
                ],
                vec![
                    ResolvedValue::Null,
                    ResolvedValue::Null,
                    ResolvedValue::Null,
                ],
            ],
            2,
            0.1,
        )
        .unwrap();
        for cut in 1..valid.len() {
            // Must never panic; either returns Err or (at an exact frame boundary) Ok
            let _ = decode_ipc_stream(&valid[..cut]);
        }

        // 3. Unknown message type
        let mut bad_msg = b"TIPC\x01\x00\x00\x00".to_vec();
        bad_msg.extend_from_slice(&[99u8, 0, 0, 0, 0, 0, 0, 0]);
        assert!(decode_ipc_stream(&bad_msg).is_err());

        // 4. Truncated Int64 buffer inside RecordBatch (claims 4 rows, b0_len = 8 bytes)
        let mut bad_batch = Vec::new();
        bad_batch.extend_from_slice(&4u32.to_le_bytes()); // num_rows = 4
        bad_batch.extend_from_slice(&1u32.to_le_bytes()); // num_cols = 1
        let mut desc = [0u8; COLUMN_DESC_SIZE];
        desc[0] = ColumnEncoding::Int64 as u8;
        desc[16..20].copy_from_slice(&48u32.to_le_bytes()); // b0_off = 48
        desc[20..24].copy_from_slice(&8u32.to_le_bytes()); // b0_len = 8 (need 32!)
        bad_batch.extend_from_slice(&desc);
        bad_batch.extend_from_slice(&[0u8; 8]);
        assert!(decode_record_batch_body(&bad_batch).is_err());

        // 5. Inverted offsets in Utf8 column (s0 > s1)
        let mut bad_utf8 = Vec::new();
        bad_utf8.extend_from_slice(&1u32.to_le_bytes()); // num_rows = 1
        bad_utf8.extend_from_slice(&1u32.to_le_bytes()); // num_cols = 1
        let mut udesc = [0u8; COLUMN_DESC_SIZE];
        udesc[0] = ColumnEncoding::Utf8 as u8;
        udesc[16..20].copy_from_slice(&48u32.to_le_bytes()); // b0_off = 48 (offsets)
        udesc[20..24].copy_from_slice(&8u32.to_le_bytes()); // 2 offsets
        udesc[24..28].copy_from_slice(&56u32.to_le_bytes()); // b1_off = 56 (data)
        udesc[28..32].copy_from_slice(&4u32.to_le_bytes());
        bad_utf8.extend_from_slice(&udesc);
        bad_utf8.extend_from_slice(&3u32.to_le_bytes()); // s0 = 3
        bad_utf8.extend_from_slice(&1u32.to_le_bytes()); // s1 = 1 (inverted!)
        bad_utf8.extend_from_slice(b"abcd");
        assert!(decode_record_batch_body(&bad_utf8).is_err());

        // 6. Descriptor count overflow (num_cols = u32::MAX)
        let mut overflow_batch = Vec::new();
        overflow_batch.extend_from_slice(&1u32.to_le_bytes());
        overflow_batch.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_record_batch_body(&overflow_batch).is_err());

        // 7. Unknown column encoding
        let mut bad_enc = vec![0u8; 8 + COLUMN_DESC_SIZE];
        bad_enc[0..4].copy_from_slice(&1u32.to_le_bytes());
        bad_enc[4..8].copy_from_slice(&1u32.to_le_bytes());
        bad_enc[8] = 250;
        assert!(decode_record_batch_body(&bad_enc).is_err());
    }

    /// Canonical golden TIPC stream covering all 14 column encodings, multi-byte bitmaps (19 rows
    /// in batch 0 + 1 row in batch 1), BigInt precision (> 2^53), NaN/±Infinity, all 4 NodeName
    /// kinds, forward + inverse Path steps, tensors of different sizes, and nested List/Dict.
    ///
    /// Shared with Python, Node.js, `@tucodb/client`, and `@tucodb/wasm` golden tests via
    /// `tests/fixtures/ipc_golden.tipc`.
    fn build_golden_ipc_bytes() -> Vec<u8> {
        let cols: Vec<String> = [
            "?null_col",
            "?bool_col",
            "?i64_col",
            "?f64_col",
            "?dec_col",
            "?dt_col",
            "?str_col",
            "?lbl_col",
            "?key_col",
            "?edge_col",
            "?node_col",
            "?t32_col",
            "?t64_col",
            "?vt_col",
            "?mixed_col",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let uuid_bytes: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let node_str = Arc::new(ResolvedNode {
            id: 1,
            name: NodeName::String("Alice".into()),
        });
        let node_u64 = Arc::new(ResolvedNode {
            id: 2,
            name: NodeName::Uint64(12345),
        });
        let node_hex = Arc::new(ResolvedNode {
            id: 3,
            name: NodeName::from_hex_bytes(&[0xde, 0xad, 0xbe, 0xef]),
        });
        let node_uuid = Arc::new(ResolvedNode {
            id: 4,
            name: NodeName::Uuid(uuid_bytes),
        });
        let sample_path = ResolvedValue::Path(Box::new(ResolvedPath {
            nodes: vec![
                Arc::clone(&node_str),
                Arc::clone(&node_u64),
                Arc::clone(&node_str),
            ],
            steps: vec![
                ResolvedPathStep {
                    edge_id: 10,
                    label: Arc::from("KNOWS"),
                    inverse: false,
                },
                ResolvedPathStep {
                    edge_id: 11,
                    label: Arc::from("FOLLOWS"),
                    inverse: true,
                },
            ],
            graph: None,
        }));

        let mut dict_val = BTreeMap::new();
        dict_val.insert("a".to_string(), ResolvedValue::Int(1));
        dict_val.insert(
            "nested".to_string(),
            ResolvedValue::List(vec![ResolvedValue::Bool(false)]),
        );

        let mut rows: Vec<Vec<ResolvedValue>> = Vec::with_capacity(20);
        for i in 0..20usize {
            let b_val = if matches!(i, 0 | 7 | 8 | 15 | 16) {
                ResolvedValue::Null
            } else {
                ResolvedValue::Bool(i % 2 == 1)
            };
            let i64_val = match i {
                0 => ResolvedValue::Int(0),
                1 => ResolvedValue::Null,
                2 => ResolvedValue::Int(9_007_199_254_740_993), // > JS MAX_SAFE_INTEGER
                3 => ResolvedValue::Int(-9_007_199_254_740_993), // < JS MIN_SAFE_INTEGER
                4 => ResolvedValue::Int(i64::MAX),
                5 => ResolvedValue::Int(i64::MIN),
                17 => ResolvedValue::Null,
                _ => ResolvedValue::Int(i as i64 * 10),
            };
            let f64_val = match i {
                0 => ResolvedValue::Double(0.0),
                1 => ResolvedValue::Double(-1.5),
                2 => ResolvedValue::Double(f64::NAN),
                3 => ResolvedValue::Double(f64::INFINITY),
                4 => ResolvedValue::Double(f64::NEG_INFINITY),
                5 => ResolvedValue::Null,
                _ => ResolvedValue::Double(i as f64 + 0.25),
            };
            let dec_val = match i {
                0 => ResolvedValue::Decimal(Decimal::parse("0").unwrap()),
                1 => ResolvedValue::Decimal(Decimal::parse("12.3450").unwrap()),
                2 => ResolvedValue::Decimal(Decimal::parse("-0.0001").unwrap()),
                3 => ResolvedValue::Decimal(Decimal::parse("999999.9999").unwrap()),
                4 => ResolvedValue::Null,
                _ => ResolvedValue::Decimal(Decimal::from_units(i as i64 * 100)),
            };
            let dt_val = match i % 4 {
                0 => ResolvedValue::DateTime(DateTime::parse_date("2025-01-15").unwrap()),
                1 => ResolvedValue::DateTime(
                    DateTime::parse_datetime("2025-06-30T14:30:45Z").unwrap(),
                ),
                2 => ResolvedValue::DateTime(DateTime::parse_time("08:15:30").unwrap()),
                _ => ResolvedValue::Null,
            };
            let str_val = match i {
                0 => ResolvedValue::String(Arc::from("")),
                1 => ResolvedValue::String(Arc::from("hello")),
                2 => ResolvedValue::String(Arc::from("h\u{00e9}llo \u{1f680}")),
                3 => ResolvedValue::Null,
                _ => ResolvedValue::String(Arc::from(format!("row-{i}"))),
            };
            let lbl_val = if i == 2 {
                ResolvedValue::Null
            } else {
                ResolvedValue::Label(Arc::from(if i % 2 == 0 { "Person" } else { "Item" }))
            };
            let key_val = if i == 3 {
                ResolvedValue::Null
            } else {
                ResolvedValue::Key(Arc::from(if i % 2 == 0 { "name" } else { "embedding" }))
            };
            let edge_val = if i == 1 {
                ResolvedValue::Null
            } else {
                ResolvedValue::Edge(100 + i as u64)
            };
            let node_val = match i % 5 {
                0 => ResolvedValue::Node(Arc::clone(&node_str)),
                1 => ResolvedValue::Node(Arc::clone(&node_u64)),
                2 => ResolvedValue::Node(Arc::clone(&node_hex)),
                3 => ResolvedValue::Node(Arc::clone(&node_uuid)),
                _ => ResolvedValue::Null,
            };
            let t32_val = if i == 2 {
                ResolvedValue::Null
            } else {
                ResolvedValue::Tensor(Tensor::F32(Arc::from([i as f32, i as f32 + 0.5, -1.0])))
            };
            let t64_val = if i == 3 {
                ResolvedValue::Null
            } else {
                ResolvedValue::Tensor(Tensor::F64(Arc::from([i as f64 + 0.25, -20.5])))
            };
            let vt_val = match i % 4 {
                0 => ResolvedValue::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0]))),
                1 => ResolvedValue::Tensor(Tensor::F32(Arc::from([1.0f32, 2.0, 3.0, 4.0]))),
                2 => ResolvedValue::Tensor(Tensor::F64(Arc::from([9.5f64, -2.5, 0.0]))),
                _ => ResolvedValue::Null,
            };
            let mixed_val = match i {
                0 => ResolvedValue::Int(7),
                1 => ResolvedValue::String(Arc::from("mix")),
                2 => ResolvedValue::Bool(true),
                3 => ResolvedValue::List(vec![
                    ResolvedValue::Int(1),
                    ResolvedValue::String(Arc::from("a")),
                    ResolvedValue::Null,
                ]),
                4 => ResolvedValue::Dict(dict_val.clone()),
                5 => sample_path.clone(),
                6 => ResolvedValue::Decimal(Decimal::parse("1.25").unwrap()),
                7 => ResolvedValue::Tensor(Tensor::F32(Arc::from([0.5f32, 1.5]))),
                8 => ResolvedValue::Node(Arc::clone(&node_str)),
                9 => ResolvedValue::Edge(77),
                10 => ResolvedValue::Null,
                _ => ResolvedValue::Int(i as i64),
            };
            rows.push(vec![
                ResolvedValue::Null,
                b_val,
                i64_val,
                f64_val,
                dec_val,
                dt_val,
                str_val,
                lbl_val,
                key_val,
                edge_val,
                node_val,
                t32_val,
                t64_val,
                vt_val,
                mixed_val,
            ]);
        }

        // Batch 0 = 19 rows (spans 3 bitmap bytes), Batch 1 = 1 row (total 20 rows).
        encode_ipc_stream(&cols, &rows, 19, 1.25).unwrap()
    }

    #[test]
    fn golden_fixture_matches_encoder_and_decodes_cleanly() {
        let bytes = build_golden_ipc_bytes();
        let fixture_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("ipc_golden.tipc");

        if std::env::var_os("TUCODB_UPDATE_GOLDEN").is_some() || !fixture_path.exists() {
            std::fs::write(&fixture_path, &bytes).unwrap();
        }
        let on_disk = std::fs::read(&fixture_path).unwrap();
        assert_eq!(
            bytes, on_disk,
            "ipc_golden.tipc drifted from encoder output; re-run with TUCODB_UPDATE_GOLDEN=1 if intentional"
        );

        let decoded = decode_ipc_stream(&on_disk).unwrap();
        assert_eq!(decoded.total_rows, 20);
        assert_eq!(decoded.batches.len(), 2);
        assert_eq!(decoded.batches[0].num_rows, 19);
        assert_eq!(decoded.batches[1].num_rows, 1);
        assert_eq!(
            decoded.batches[0].encodings,
            vec![
                ColumnEncoding::Null,
                ColumnEncoding::Bool,
                ColumnEncoding::Int64,
                ColumnEncoding::Float64,
                ColumnEncoding::Decimal,
                ColumnEncoding::DateTime,
                ColumnEncoding::Utf8,
                ColumnEncoding::Label,
                ColumnEncoding::Key,
                ColumnEncoding::Edge,
                ColumnEncoding::Node,
                ColumnEncoding::FixedTensorF32,
                ColumnEncoding::FixedTensorF64,
                ColumnEncoding::Mixed,
                ColumnEncoding::Mixed,
            ]
        );
        // Verify NaN/±Infinity and BigInt extremes round-tripped accurately.
        assert_eq!(
            decoded.batches[0].columns[2][2],
            ResolvedValue::Int(9_007_199_254_740_993)
        );
        assert_eq!(
            decoded.batches[0].columns[2][4],
            ResolvedValue::Int(i64::MAX)
        );
        assert_eq!(
            decoded.batches[0].columns[2][5],
            ResolvedValue::Int(i64::MIN)
        );
        match &decoded.batches[0].columns[3][2] {
            ResolvedValue::Double(x) => assert!(x.is_nan()),
            other => panic!("expected NaN, got {other:?}"),
        }
        assert_eq!(
            decoded.batches[0].columns[3][3],
            ResolvedValue::Double(f64::INFINITY)
        );
        assert_eq!(
            decoded.batches[0].columns[3][4],
            ResolvedValue::Double(f64::NEG_INFINITY)
        );
    }

    #[test]
    fn round_trips_multi_graph_scoped_edges_and_qualified_paths() {
        let cols: Vec<String> = [
            "plain_edge",
            "one_graph_edge",
            "multi_graph_edge",
            "mixed_col",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let n1 = Arc::new(ResolvedNode {
            id: 0,
            name: NodeName::String("Ada".into()),
        });
        let n2 = Arc::new(ResolvedNode {
            id: 0,
            name: NodeName::String("Alan".into()),
        });
        let qpath = ResolvedValue::Path(Box::new(ResolvedPath {
            nodes: vec![Arc::clone(&n1), Arc::clone(&n2)],
            steps: vec![ResolvedPathStep {
                edge_id: 7,
                label: Arc::from("Paid"),
                inverse: false,
            }],
            graph: Some(Arc::from("org/team/finance")),
        }));
        let plain_path = ResolvedValue::Path(Box::new(ResolvedPath {
            nodes: vec![Arc::clone(&n1), Arc::clone(&n2)],
            steps: vec![ResolvedPathStep {
                edge_id: 1,
                label: Arc::from("Knows"),
                inverse: false,
            }],
            graph: None,
        }));

        let rows = vec![
            vec![
                ResolvedValue::Edge(0),
                ResolvedValue::ScopedEdge {
                    id: 10,
                    graph: Arc::from("finance"),
                },
                ResolvedValue::ScopedEdge {
                    id: 1,
                    graph: Arc::from("social"),
                },
                qpath.clone(),
            ],
            vec![
                ResolvedValue::Null,
                ResolvedValue::Null,
                ResolvedValue::ScopedEdge {
                    id: 2,
                    graph: Arc::from("org/team/finance"),
                },
                ResolvedValue::List(vec![
                    ResolvedValue::ScopedEdge {
                        id: 99,
                        graph: Arc::from("finance"),
                    },
                    ResolvedValue::Edge(5),
                ]),
            ],
            vec![
                ResolvedValue::Edge(42),
                ResolvedValue::ScopedEdge {
                    id: 11,
                    graph: Arc::from("finance"),
                },
                ResolvedValue::Null,
                plain_path.clone(),
            ],
        ];

        let mut buf = Vec::new();
        let mut writer = IpcStreamWriter::new(&mut buf).with_multi_graph(true);
        writer.write_schema(&cols).unwrap();
        writer.write_batch(cols.len(), &rows).unwrap();
        writer.write_eos(rows.len() as u64, 1.5).unwrap();

        let decoded = decode_ipc_stream(&buf).unwrap();
        assert!(decoded.is_multi_graph());
        assert_eq!(decoded.stream_flags, STREAM_FLAG_MULTI_GRAPH);
        assert_eq!(decoded.columns, cols);
        assert_eq!(decoded.batches.len(), 1);
        assert_eq!(
            decoded.batches[0].encodings,
            vec![
                ColumnEncoding::Edge,
                ColumnEncoding::Edge,
                ColumnEncoding::Edge,
                ColumnEncoding::Mixed,
            ]
        );
        let got_rows = decoded.into_rows();
        assert_eq!(got_rows, rows);
    }
}
