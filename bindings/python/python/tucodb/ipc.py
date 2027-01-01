"""Zero-copy columnar decoder for the TucoDB Columnar IPC (TIPC) binary protocol.

Wire specification: ``docs/reference/ipc-protocol.md``.
Media type: ``application/vnd.tucodb.ipc``.

Uses only the Python standard library (``struct``, ``memoryview``, ``decimal``, ``datetime``,
``uuid``, ``array``) plus TucoDB's native ``Tensor`` and exception classes. Numeric, tensor,
edge, and node-ID columns expose zero-copy typed ``memoryview`` slices that interoperate directly
with NumPy (``np.asarray(col.as_float32()).reshape(len(col), col.dim)``) and PyArrow without
per-cell Python object allocation.
"""

from __future__ import annotations

import array
import datetime as _dt
import decimal
import enum
import struct
import sys
import uuid
from dataclasses import dataclass
from typing import Any, Iterator

from ._tucodb import (
    CorruptedDatabaseError,
    DatabaseError,
    DatabaseLockedError,
    IncompatibleFormatError,
    NeedsRecoveryError,
    ParameterError,
    ParseError,
    QueryCancelledError,
    QueryError,
    Tensor,
)

__all__ = [
    "IPC_MIME_TYPE",
    "IPC_VERSION",
    "ColumnEncoding",
    "ColumnView",
    "ColumnarBatch",
    "IpcResult",
    "IpcFrame",
    "IpcStreamDecoder",
    "decode_ipc_stream",
]

IPC_MIME_TYPE = "application/vnd.tucodb.ipc"
IPC_VERSION = 1

_STREAM_HEADER_SIZE = 8
_MESSAGE_HEADER_SIZE = 8
_COL_DESC_SIZE = 40
_STREAM_FLAG_MULTI_GRAPH = 0x0001
_COL_FLAG_HAS_VALIDITY = 0x01
_COL_FLAG_HAS_GRAPH = 0x02

_MSG_SCHEMA = 1
_MSG_RECORD_BATCH = 2
_MSG_END_OF_STREAM = 3
_MSG_ERROR = 4

_DESC_STRUCT = struct.Struct("<BBHI8I")
_MSG_HDR_STRUCT = struct.Struct("<B3xI")
_EOS_STRUCT = struct.Struct("<Qd")
_ERR_HDR_STRUCT = struct.Struct("<II")
_U16_STRUCT = struct.Struct("<H")
_U32_STRUCT = struct.Struct("<I")
_I64_STRUCT = struct.Struct("<q")
_U64_STRUCT = struct.Struct("<Q")
_F64_STRUCT = struct.Struct("<d")

_IS_LITTLE_ENDIAN = sys.byteorder == "little"

_CODE_TO_EXC: dict[str, type[Exception]] = {
    "PARSE_ERROR": ParseError,
    "INVALID_PARAMETER": ParameterError,
    "QUERY_EXECUTION": QueryError,
    "CANCELLED": QueryCancelledError,
    "DATABASE_LOCKED": DatabaseLockedError,
    "CORRUPTED_DATABASE": CorruptedDatabaseError,
    "INCOMPATIBLE_FORMAT": IncompatibleFormatError,
    "NEEDS_RECOVERY": NeedsRecoveryError,
}


def _raise_ipc_error(code: str, message: str) -> None:
    if code == "TIMEOUT":
        raise TimeoutError(message)
    if code in ("UNAUTHORIZED", "FORBIDDEN", "READ_ONLY"):
        raise PermissionError(message)
    exc = _CODE_TO_EXC.get(code, DatabaseError)
    raise exc(message)


class ColumnEncoding(enum.IntEnum):
    """Physical per-column encoding tags inside a TIPC ``RecordBatch``."""

    NULL = 0
    BOOL = 1
    INT64 = 2
    FLOAT64 = 3
    DECIMAL = 4
    DATETIME = 5
    UTF8 = 6
    LABEL = 7
    KEY = 8
    EDGE = 9
    NODE = 10
    FIXED_TENSOR_F32 = 11
    FIXED_TENSOR_F64 = 12
    MIXED = 13


def _align8(n: int) -> int:
    return (n + 7) & ~7


def _column_key(col: str, strip_prefix: bool) -> str:
    return col[1:] if strip_prefix and col.startswith("?") else col


def _find_column(columns: tuple[str, ...], name: str) -> int:
    stripped = name[1:] if name.startswith("?") else name
    for idx, col in enumerate(columns):
        if col == name or (col.startswith("?") and col[1:] == stripped):
            return idx
    raise KeyError(f"Unknown column {name!r}")


def _decode_decimal_units(units: int) -> decimal.Decimal:
    # Decimal uses fixed scale 10^-4; normalize matches Rust Display / values.rs.
    d = decimal.Decimal(units).scaleb(-4)
    return d


def _decode_datetime(kind: int, iso: str) -> Any:
    try:
        if kind == 0:  # Date
            d = _dt.date.fromisoformat(iso)
            if not (1 <= d.year <= 9999) or "Z" in iso or "+" in iso[10:]:
                return iso
            return d
        if kind == 2:  # Time
            return _dt.time.fromisoformat(iso)
        # kind == 1: DateTime / DateTimeStamp
        obj = _dt.datetime.fromisoformat(iso)
        if not (1 <= obj.year <= 9999):
            return iso
        return obj
    except ValueError:
        return iso


def _decode_node_name(buf: memoryview) -> Any:
    if len(buf) < 1:
        raise DatabaseError("Truncated Node payload in TIPC stream")
    kind = buf[0]
    payload = buf[1:]
    if kind == 0:
        return bytes(payload).decode("utf-8")
    if kind == 1:
        if len(payload) != 8:
            raise DatabaseError("Invalid u64 Node payload in TIPC stream")
        (val,) = _U64_STRUCT.unpack_from(payload, 0)
        return f"_n{val}"
    if kind == 2:
        return bytes(payload)
    if kind == 3:
        if len(payload) != 16:
            raise DatabaseError("Invalid UUID Node payload in TIPC stream")
        return uuid.UUID(bytes=bytes(payload))
    raise DatabaseError(f"Unknown Node name kind {kind} in TIPC stream")


def _node_display_name(kind: int, payload: memoryview) -> str:
    if kind == 0:
        return bytes(payload).decode("utf-8")
    if kind == 1:
        (val,) = _U64_STRUCT.unpack_from(payload, 0)
        return f"_n{val}"
    if kind == 2:
        return "0x" + bytes(payload).hex()
    if kind == 3:
        return str(uuid.UUID(bytes=bytes(payload)))
    raise DatabaseError(f"Unknown Node name kind {kind} in TIPC stream")


def _decode_tensor_raw(dtype: int, dim: int, raw: memoryview) -> Tensor:
    if dtype == 0:
        code = "f"
    elif dtype == 1:
        code = "d"
    else:
        raise DatabaseError(f"Unknown tensor dtype {dtype} in TIPC stream")
    arr = array.array(code)
    arr.frombytes(raw)
    if not _IS_LITTLE_ENDIAN:
        arr.byteswap()
    if len(arr) != dim:
        raise DatabaseError("Tensor dimension mismatch in TIPC stream")
    return Tensor(arr)


def _decode_mixed_at(
    buf: memoryview, pos: int, qualify_edges: bool = False
) -> tuple[Any, int]:
    if pos >= len(buf):
        raise DatabaseError("Truncated Mixed value in TIPC stream")
    tag = buf[pos]
    pos += 1
    if tag == 0:
        return None, pos
    if tag == 1:
        return buf[pos] != 0, pos + 1
    if tag == 2:
        (v,) = _I64_STRUCT.unpack_from(buf, pos)
        return v, pos + 8
    if tag == 3:
        (v,) = _F64_STRUCT.unpack_from(buf, pos)
        return v, pos + 8
    if tag == 4:
        (units,) = _I64_STRUCT.unpack_from(buf, pos)
        return _decode_decimal_units(units), pos + 8
    if tag == 5:
        kind = buf[pos]
        pos += 1
        (slen,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        iso = bytes(buf[pos : pos + slen]).decode("utf-8")
        return _decode_datetime(kind, iso), pos + slen
    if tag in (6, 7, 8):
        (slen,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        s = bytes(buf[pos : pos + slen]).decode("utf-8")
        return s, pos + slen
    if tag == 9:
        (eid,) = _U64_STRUCT.unpack_from(buf, pos)
        return f"_e{eid}", pos + 8
    if tag == 15:
        (eid,) = _U64_STRUCT.unpack_from(buf, pos)
        pos += 8
        (glen,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        graph = bytes(buf[pos : pos + glen]).decode("utf-8")
        rendered = _format_scoped_edge(eid, graph) if qualify_edges else f"_e{eid}"
        return rendered, pos + glen
    if tag == 10:
        pos += 8  # internal node id
        kind = buf[pos]
        pos += 1
        (nlen,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        payload = buf[pos : pos + nlen]
        pos += nlen
        if kind == 0:
            return bytes(payload).decode("utf-8"), pos
        if kind == 1:
            (val,) = _U64_STRUCT.unpack_from(payload, 0)
            return f"_n{val}", pos
        if kind == 2:
            return bytes(payload), pos
        if kind == 3:
            return uuid.UUID(bytes=bytes(payload)), pos
        raise DatabaseError(f"Unknown Node name kind {kind} in Mixed value")
    if tag == 11:
        dtype = buf[pos]
        pos += 1
        (dim,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        elem_size = 4 if dtype == 0 else 8
        raw = buf[pos : pos + dim * elem_size]
        return _decode_tensor_raw(dtype, dim, raw), pos + dim * elem_size
    if tag == 12:
        (count,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        items = []
        for _ in range(count):
            val, pos = _decode_mixed_at(buf, pos, qualify_edges)
            items.append(val)
        return items, pos
    if tag == 13:
        (count,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        out: dict[str, Any] = {}
        for _ in range(count):
            (klen,) = _U32_STRUCT.unpack_from(buf, pos)
            pos += 4
            key = bytes(buf[pos : pos + klen]).decode("utf-8")
            pos += klen
            val, pos = _decode_mixed_at(buf, pos, qualify_edges)
            out[key] = val
        return out, pos
    if tag in (14, 16):
        if tag == 16:
            (glen,) = _U32_STRUCT.unpack_from(buf, pos)
            pos += 4 + glen  # graph name (textual path without edge IDs omits @graph)
        (n_nodes,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        nodes: list[str] = []
        for _ in range(n_nodes):
            pos += 8  # node id
            kind = buf[pos]
            pos += 1
            (nlen,) = _U32_STRUCT.unpack_from(buf, pos)
            pos += 4
            nodes.append(_node_display_name(kind, buf[pos : pos + nlen]))
            pos += nlen
        (n_steps,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        parts = [f"({nodes[0]})"] if nodes else ["()"]
        for i in range(n_steps):
            pos += 8  # edge id
            inverse = buf[pos] != 0
            pos += 1
            (llen,) = _U32_STRUCT.unpack_from(buf, pos)
            pos += 4
            label = bytes(buf[pos : pos + llen]).decode("utf-8")
            pos += llen
            arrow = "<-[" if inverse else "-["
            tail = "]-" if inverse else "]->"
            nxt = nodes[i + 1] if i + 1 < len(nodes) else "?"
            parts.append(f"{arrow}:{label}{tail}({nxt})")
        return "".join(parts), pos
    raise DatabaseError(f"Unknown Mixed tag {tag} in TIPC stream")


def _format_scoped_edge(eid: int, graph: str) -> str:
    if graph and (graph[0].isalpha() or graph[0] == "_") and all(
        ch.isalnum() or ch in ("_", "-") for ch in graph
    ):
        return f"_e{eid}@{graph}"
    escaped = graph.replace("\\", "\\\\").replace('"', '\\"')
    return f'_e{eid}@"{escaped}"'


def _decode_edge_graph_dict(buf: memoryview) -> tuple[str, ...]:
    if len(buf) < 2:
        raise DatabaseError("Truncated TIPC edge graph dictionary")
    (count,) = _U16_STRUCT.unpack_from(buf, 0)
    if count == 0:
        raise DatabaseError("Empty TIPC edge graph dictionary")
    pos = 2
    out: list[str] = []
    for _ in range(count):
        if pos + 4 > len(buf):
            raise DatabaseError("Truncated TIPC edge graph dictionary entry")
        (glen,) = _U32_STRUCT.unpack_from(buf, pos)
        pos += 4
        if pos + glen > len(buf):
            raise DatabaseError("Truncated TIPC edge graph name")
        out.append(bytes(buf[pos : pos + glen]).decode("utf-8"))
        pos += glen
    return tuple(out)


def _cast_view(buf: memoryview, fmt: str) -> memoryview:
    if _IS_LITTLE_ENDIAN:
        return buf.cast(fmt)
    # Big-endian fallback: byte-swap into a new little-endian-decoded array.
    arr = array.array(fmt)
    arr.frombytes(buf)
    arr.byteswap()
    return memoryview(arr)


class ColumnView:
    """Zero-copy columnar view over a single column in a TIPC :class:`ColumnarBatch`."""

    __slots__ = (
        "name",
        "encoding",
        "length",
        "null_count",
        "dim",
        "validity",
        "_buf0",
        "_buf1",
        "_buf2",
        "_i64",
        "_u64",
        "_f64",
        "_f32",
        "_offsets",
        "_graph_dict",
        "_graph_indices",
        "_qualify_edges",
    )

    def __init__(
        self,
        name: str,
        encoding: ColumnEncoding,
        length: int,
        null_count: int,
        dim: int | None,
        validity: memoryview | None,
        buf0: memoryview,
        buf1: memoryview,
        buf2: memoryview,
        graph_dict: tuple[str, ...] | None = None,
        qualify_edges: bool = False,
    ) -> None:
        self.name = name
        self.encoding = encoding
        self.length = length
        self.null_count = null_count
        self.dim = dim
        self.validity = validity
        self._buf0 = buf0
        self._buf1 = buf1
        self._buf2 = buf2
        self._i64: memoryview | None = None
        self._u64: memoryview | None = None
        self._f64: memoryview | None = None
        self._f32: memoryview | None = None
        self._offsets: memoryview | None = None
        self._graph_dict = graph_dict
        self._graph_indices: memoryview | None = None
        self._qualify_edges = qualify_edges

    def graph_at(self, index: int) -> str | None:
        """Returns the canonical graph name for row ``index`` on an ``Edge`` column, if present."""
        i = self.length + index if index < 0 else index
        if i < 0 or i >= self.length or not self.is_valid(i) or self._graph_dict is None:
            return None
        if len(self._graph_dict) == 1 or len(self._buf2) == 0:
            return self._graph_dict[0]
        if self._graph_indices is None:
            self._graph_indices = _cast_view(self._buf2[: self.length * 2], "H")
        return self._graph_dict[int(self._graph_indices[i])]

    def __len__(self) -> int:
        return self.length

    def is_valid(self, index: int) -> bool:
        if self.encoding == ColumnEncoding.NULL:
            return False
        if self.validity is None:
            return True
        return bool(self.validity[index >> 3] & (1 << (index & 7)))

    def is_null(self, index: int) -> bool:
        return not self.is_valid(index)

    def as_int64(self) -> memoryview | None:
        """Zero-copy ``memoryview`` of signed 64-bit ints (``Int64`` or ``Decimal`` ``10^-4`` units)."""
        if self.encoding not in (ColumnEncoding.INT64, ColumnEncoding.DECIMAL):
            return None
        if self._i64 is None:
            self._i64 = _cast_view(self._buf0, "q")
        return self._i64

    def as_float64(self) -> memoryview | None:
        """Zero-copy ``memoryview`` of 64-bit floats (``Float64`` or flat ``FixedTensorF64``)."""
        if self.encoding not in (ColumnEncoding.FLOAT64, ColumnEncoding.FIXED_TENSOR_F64):
            return None
        if self._f64 is None:
            self._f64 = _cast_view(self._buf0, "d")
        return self._f64

    def as_float32(self) -> memoryview | None:
        """Zero-copy flat ``memoryview`` of 32-bit floats for ``FixedTensorF32`` (``length * dim``)."""
        if self.encoding != ColumnEncoding.FIXED_TENSOR_F32:
            return None
        if self._f32 is None:
            self._f32 = _cast_view(self._buf0, "f")
        return self._f32

    def as_uint64(self) -> memoryview | None:
        """Zero-copy ``memoryview`` of unsigned 64-bit internal IDs for ``Edge`` or ``Node``."""
        if self.encoding not in (ColumnEncoding.EDGE, ColumnEncoding.NODE):
            return None
        if self._u64 is None:
            self._u64 = _cast_view(self._buf0, "Q")
        return self._u64

    def as_bool_bitmap(self) -> memoryview | None:
        """Raw LSB-first bit-packed boolean buffer for ``Bool`` columns."""
        return self._buf0 if self.encoding == ColumnEncoding.BOOL else None

    def _get_offsets(self, buf: memoryview) -> memoryview:
        if self._offsets is None:
            self._offsets = _cast_view(buf, "I")
        return self._offsets

    def __getitem__(self, index: int) -> Any:
        i = self.length + index if index < 0 else index
        if i < 0 or i >= self.length:
            raise IndexError(f"Column index {index} out of range (length {self.length})")
        if not self.is_valid(i):
            return None

        enc = self.encoding
        if enc == ColumnEncoding.NULL:
            return None
        if enc == ColumnEncoding.BOOL:
            return bool(self._buf0[i >> 3] & (1 << (i & 7)))
        if enc == ColumnEncoding.INT64:
            view = self.as_int64()
            assert view is not None
            return int(view[i])
        if enc == ColumnEncoding.FLOAT64:
            view = self.as_float64()
            assert view is not None
            return float(view[i])
        if enc == ColumnEncoding.DECIMAL:
            view = self.as_int64()
            assert view is not None
            return _decode_decimal_units(int(view[i]))
        if enc == ColumnEncoding.DATETIME:
            kind = self._buf0[i]
            offsets = self._get_offsets(self._buf1)
            iso = bytes(self._buf2[offsets[i] : offsets[i + 1]]).decode("utf-8")
            return _decode_datetime(kind, iso)
        if enc in (ColumnEncoding.UTF8, ColumnEncoding.LABEL, ColumnEncoding.KEY):
            offsets = self._get_offsets(self._buf0)
            return bytes(self._buf1[offsets[i] : offsets[i + 1]]).decode("utf-8")
        if enc == ColumnEncoding.EDGE:
            view = self.as_uint64()
            assert view is not None
            eid = int(view[i])
            if self._qualify_edges and self._graph_dict is not None:
                graph = self.graph_at(i)
                if graph is not None:
                    return _format_scoped_edge(eid, graph)
            return f"_e{eid}"
        if enc == ColumnEncoding.NODE:
            offsets = self._get_offsets(self._buf1)
            return _decode_node_name(self._buf2[offsets[i] : offsets[i + 1]])
        if enc == ColumnEncoding.FIXED_TENSOR_F32:
            dim = self.dim
            assert dim is not None
            raw = self._buf0[i * dim * 4 : (i + 1) * dim * 4]
            return _decode_tensor_raw(0, dim, raw)
        if enc == ColumnEncoding.FIXED_TENSOR_F64:
            dim = self.dim
            assert dim is not None
            raw = self._buf0[i * dim * 8 : (i + 1) * dim * 8]
            return _decode_tensor_raw(1, dim, raw)
        if enc == ColumnEncoding.MIXED:
            offsets = self._get_offsets(self._buf0)
            val, _ = _decode_mixed_at(
                self._buf1[offsets[i] : offsets[i + 1]], 0, self._qualify_edges
            )
            return val
        raise DatabaseError(f"Unsupported column encoding {enc}")

    def to_list(self) -> list[Any]:
        return [self[i] for i in range(self.length)]

    def to_numpy(self) -> Any:
        """Converts this column to a NumPy ``ndarray`` (zero-copy when numeric/tensor without nulls).

        Requires ``numpy`` to be installed (imported lazily; not a required dependency).
        - ``INT64`` / ``FLOAT64`` / ``EDGE`` / ``NODE`` (IDs) with no nulls -> zero-copy 1D array.
        - ``FIXED_TENSOR_F32`` / ``FIXED_TENSOR_F64`` with no nulls -> zero-copy 2D ``(N, dim)`` matrix.
        - Numeric columns with nulls -> ``numpy.ma.MaskedArray`` (zero-copy data buffer + boolean mask).
        - Other encodings (strings, mixed, decimal, datetime) -> ``np.array(self.to_list(), dtype=object)``.
        """
        import numpy as np

        enc = self.encoding
        if enc == ColumnEncoding.INT64:
            arr = np.asarray(self.as_int64())
        elif enc == ColumnEncoding.FLOAT64:
            arr = np.asarray(self.as_float64())
        elif enc in (ColumnEncoding.EDGE, ColumnEncoding.NODE):
            arr = np.asarray(self.as_uint64())
        elif enc == ColumnEncoding.FIXED_TENSOR_F32:
            assert self.dim is not None
            arr = np.asarray(self.as_float32()).reshape(self.length, self.dim)
        elif enc == ColumnEncoding.FIXED_TENSOR_F64:
            assert self.dim is not None
            arr = np.asarray(self.as_float64()).reshape(self.length, self.dim)
        elif enc == ColumnEncoding.BOOL and self.null_count == 0:
            bits = np.unpackbits(
                np.frombuffer(self._buf0, dtype=np.uint8), bitorder="little"
            )[: self.length]
            return bits.astype(np.bool_)
        else:
            return np.array(self.to_list(), dtype=object)

        if self.null_count == 0:
            return arr
        if arr.ndim == 2:
            row_mask = np.array([self.is_null(i) for i in range(self.length)], dtype=np.bool_)
            return np.ma.array(arr, mask=np.broadcast_to(row_mask[:, None], arr.shape))
        mask = np.array([self.is_null(i) for i in range(self.length)], dtype=np.bool_)
        return np.ma.array(arr, mask=mask)

    def to_pyarrow(self) -> Any:
        """Converts this column to a PyArrow ``Array`` (zero-copy buffers for numeric/tensor columns).

        Requires ``pyarrow`` to be installed (imported lazily; not a required dependency).
        """
        import pyarrow as pa

        enc = self.encoding
        val_buf = pa.py_buffer(self.validity) if self.validity is not None else None
        if enc == ColumnEncoding.INT64 and _IS_LITTLE_ENDIAN:
            return pa.Array.from_buffers(
                pa.int64(), self.length, [val_buf, pa.py_buffer(self._buf0)], self.null_count
            )
        if enc == ColumnEncoding.FLOAT64 and _IS_LITTLE_ENDIAN:
            return pa.Array.from_buffers(
                pa.float64(), self.length, [val_buf, pa.py_buffer(self._buf0)], self.null_count
            )
        if enc == ColumnEncoding.BOOL:
            return pa.Array.from_buffers(
                pa.bool_(), self.length, [val_buf, pa.py_buffer(self._buf0)], self.null_count
            )
        if enc == ColumnEncoding.FIXED_TENSOR_F32 and _IS_LITTLE_ENDIAN:
            assert self.dim is not None
            child = pa.Array.from_buffers(
                pa.float32(), self.length * self.dim, [None, pa.py_buffer(self._buf0)], 0
            )
            return pa.Array.from_buffers(
                pa.list_(pa.float32(), self.dim),
                self.length,
                [val_buf],
                self.null_count,
                children=[child],
            )
        if enc == ColumnEncoding.FIXED_TENSOR_F64 and _IS_LITTLE_ENDIAN:
            assert self.dim is not None
            child = pa.Array.from_buffers(
                pa.float64(), self.length * self.dim, [None, pa.py_buffer(self._buf0)], 0
            )
            return pa.Array.from_buffers(
                pa.list_(pa.float64(), self.dim),
                self.length,
                [val_buf],
                self.null_count,
                children=[child],
            )
        if enc in (ColumnEncoding.UTF8, ColumnEncoding.LABEL, ColumnEncoding.KEY) and _IS_LITTLE_ENDIAN:
            return pa.Array.from_buffers(
                pa.utf8(),
                self.length,
                [val_buf, pa.py_buffer(self._buf0), pa.py_buffer(self._buf1)],
                self.null_count,
            )
        if enc == ColumnEncoding.NULL:
            return pa.nulls(self.length)
        return pa.array(self.to_list())

    def __iter__(self) -> Iterator[Any]:
        for i in range(self.length):
            yield self[i]

    def __repr__(self) -> str:
        return (
            f"ColumnView(name={self.name!r}, encoding={self.encoding.name}, "
            f"length={self.length}, null_count={self.null_count})"
        )


class ColumnarBatch:
    """A single columnar batch decoded from a TIPC ``RecordBatch`` frame."""

    __slots__ = ("columns", "num_rows", "column_views")

    def __init__(
        self,
        columns: tuple[str, ...],
        num_rows: int,
        column_views: tuple[ColumnView, ...],
    ) -> None:
        self.columns = columns
        self.num_rows = num_rows
        self.column_views = column_views

    @property
    def num_cols(self) -> int:
        return len(self.column_views)

    def __len__(self) -> int:
        return self.num_rows

    def column(self, name_or_index: str | int) -> ColumnView:
        if isinstance(name_or_index, int):
            return self.column_views[name_or_index]
        return self.column_views[_find_column(self.columns, name_or_index)]

    def __getitem__(self, name_or_index: str | int) -> ColumnView:
        return self.column(name_or_index)

    def to_rows(self) -> list[list[Any]]:
        cols = [v.to_list() for v in self.column_views]
        return [[col[r] for col in cols] for r in range(self.num_rows)]

    def to_dicts(self, *, strip_prefix: bool = True) -> list[dict[str, Any]]:
        keys = [_column_key(c, strip_prefix) for c in self.columns]
        cols = [v.to_list() for v in self.column_views]
        return [{k: col[r] for k, col in zip(keys, cols)} for r in range(self.num_rows)]

    def to_columns(self, *, strip_prefix: bool = True) -> dict[str, list[Any]]:
        """Converts this batch into a column-oriented ``dict[str, list[Any]]`` (ready for pandas/polars)."""
        return {
            _column_key(c, strip_prefix): v.to_list()
            for c, v in zip(self.columns, self.column_views)
        }

    def to_pyarrow(self, *, strip_prefix: bool = True) -> Any:
        """Converts this batch to a ``pyarrow.RecordBatch`` (lazy ``pyarrow`` import)."""
        import pyarrow as pa

        names = [_column_key(c, strip_prefix) for c in self.columns]
        arrays = [v.to_pyarrow() for v in self.column_views]
        return pa.RecordBatch.from_arrays(arrays, names=names)

    def __repr__(self) -> str:
        return f"ColumnarBatch(columns={list(self.columns)!r}, num_rows={self.num_rows})"


class IpcResult:
    """Complete materialized result decoded from a TIPC stream."""

    __slots__ = ("columns", "batches", "total_rows", "elapsed_ms")

    def __init__(
        self,
        columns: tuple[str, ...],
        batches: list[ColumnarBatch],
        total_rows: int,
        elapsed_ms: float,
    ) -> None:
        self.columns = columns
        self.batches = batches
        self.total_rows = total_rows
        self.elapsed_ms = elapsed_ms

    def __len__(self) -> int:
        return self.total_rows

    def __iter__(self) -> Iterator[ColumnarBatch]:
        return iter(self.batches)

    def to_rows(self) -> list[list[Any]]:
        rows: list[list[Any]] = []
        for batch in self.batches:
            rows.extend(batch.to_rows())
        return rows

    def to_dicts(self, *, strip_prefix: bool = True) -> list[dict[str, Any]]:
        out: list[dict[str, Any]] = []
        for batch in self.batches:
            out.extend(batch.to_dicts(strip_prefix=strip_prefix))
        return out

    def to_columns(self, *, strip_prefix: bool = True) -> dict[str, list[Any]]:
        """Converts all batches into a column-oriented ``dict[str, list[Any]]``."""
        keys = [_column_key(c, strip_prefix) for c in self.columns]
        out: dict[str, list[Any]] = {k: [] for k in keys}
        for batch in self.batches:
            for k, view in zip(keys, batch.column_views):
                out[k].extend(view.to_list())
        return out

    def to_pyarrow(self, *, strip_prefix: bool = True) -> Any:
        """Converts all batches into a ``pyarrow.Table`` (lazy ``pyarrow`` import)."""
        import pyarrow as pa

        if not self.batches:
            names = [_column_key(c, strip_prefix) for c in self.columns]
            return pa.table({n: pa.array([]) for n in names})
        return pa.Table.from_batches([b.to_pyarrow(strip_prefix=strip_prefix) for b in self.batches])

    def __repr__(self) -> str:
        return (
            f"IpcResult(columns={list(self.columns)!r}, batches={len(self.batches)}, "
            f"total_rows={self.total_rows}, elapsed_ms={self.elapsed_ms:.3f})"
        )


@dataclass(frozen=True)
class IpcFrame:
    """Frame emitted by :meth:`IpcStreamDecoder.push`."""

    kind: str  # "schema" | "batch" | "eos" | "error"
    columns: tuple[str, ...] | None = None
    batch: ColumnarBatch | None = None
    total_rows: int = 0
    elapsed_ms: float = 0.0
    code: str = ""
    message: str = ""


def _validate_header(buf: memoryview) -> int:
    if len(buf) < _STREAM_HEADER_SIZE or bytes(buf[0:4]) != b"TIPC":
        raise DatabaseError("Invalid TIPC magic header")
    version, flags = struct.unpack_from("<HH", buf, 4)
    if version != IPC_VERSION:
        raise DatabaseError(f"Unsupported TIPC version {version}")
    return int(flags)


def _decode_schema_body(body: memoryview) -> tuple[str, ...]:
    if len(body) < 4:
        raise DatabaseError("Truncated TIPC Schema message")
    (num_cols,) = _U32_STRUCT.unpack_from(body, 0)
    pos = 4
    cols: list[str] = []
    for _ in range(num_cols):
        if pos + 4 > len(body):
            raise DatabaseError("Truncated column name length in TIPC Schema")
        (slen,) = _U32_STRUCT.unpack_from(body, pos)
        pos += 4
        if pos + slen > len(body):
            raise DatabaseError("Truncated column name in TIPC Schema")
        cols.append(bytes(body[pos : pos + slen]).decode("utf-8"))
        pos += slen
    return tuple(cols)


def _decode_record_batch_body(
    columns: tuple[str, ...], body: memoryview, qualify_edges: bool = False
) -> ColumnarBatch:
    if len(body) < 8:
        raise DatabaseError("Truncated TIPC RecordBatch header")
    num_rows, num_cols = struct.unpack_from("<II", body, 0)
    desc_end = 8 + num_cols * _COL_DESC_SIZE
    if len(body) < desc_end:
        raise DatabaseError("Truncated TIPC RecordBatch descriptors")

    empty = body[0:0]

    def slice_buf(off: int, blen: int) -> memoryview:
        if blen == 0:
            return empty
        if off + blen > len(body):
            raise DatabaseError("TIPC buffer out of bounds")
        return body[off : off + blen]

    views: list[ColumnView] = []
    for c in range(num_cols):
        base = 8 + c * _COL_DESC_SIZE
        (
            enc_raw,
            flags,
            extra,
            null_count,
            val_off,
            val_len,
            b0_off,
            b0_len,
            b1_off,
            b1_len,
            b2_off,
            b2_len,
        ) = _DESC_STRUCT.unpack_from(body, base)
        try:
            encoding = ColumnEncoding(enc_raw)
        except ValueError as e:
            raise DatabaseError(f"Unknown TIPC column encoding {enc_raw}") from e

        validity = slice_buf(val_off, val_len) if (flags & _COL_FLAG_HAS_VALIDITY) else None
        if validity is not None and len(validity) < (num_rows + 7) // 8:
            raise DatabaseError("Truncated TIPC validity bitmap")
        dim = (
            extra + 1
            if encoding in (ColumnEncoding.FIXED_TENSOR_F32, ColumnEncoding.FIXED_TENSOR_F64)
            else None
        )
        b0 = slice_buf(b0_off, b0_len)
        b1 = slice_buf(b1_off, b1_len)
        b2 = slice_buf(b2_off, b2_len)
        _validate_column_buffers(encoding, num_rows, dim, b0, b1)
        graph_dict: tuple[str, ...] | None = None
        if encoding == ColumnEncoding.EDGE and (flags & _COL_FLAG_HAS_GRAPH):
            graph_dict = _decode_edge_graph_dict(b1)
            if len(graph_dict) > 1 and len(b2) < num_rows * 2:
                raise DatabaseError("Truncated TIPC Edge graph indices buffer")
        col_name = columns[c] if c < len(columns) else f"col{c}"
        views.append(
            ColumnView(
                name=col_name,
                encoding=encoding,
                length=num_rows,
                null_count=null_count,
                dim=dim,
                validity=validity,
                buf0=b0,
                buf1=b1,
                buf2=b2,
                graph_dict=graph_dict,
                qualify_edges=qualify_edges,
            )
        )
    return ColumnarBatch(columns, num_rows, tuple(views))


def _validate_column_buffers(
    encoding: ColumnEncoding,
    num_rows: int,
    dim: int | None,
    b0: memoryview,
    b1: memoryview,
) -> None:
    def req(buf: memoryview, min_bytes: int, label: str) -> None:
        if len(buf) < min_bytes:
            raise DatabaseError(f"Truncated TIPC {label} buffer")

    if encoding == ColumnEncoding.BOOL:
        req(b0, (num_rows + 7) // 8, "Bool")
    elif encoding in (
        ColumnEncoding.INT64,
        ColumnEncoding.FLOAT64,
        ColumnEncoding.DECIMAL,
        ColumnEncoding.EDGE,
    ):
        req(b0, num_rows * 8, "fixed64")
    elif encoding == ColumnEncoding.DATETIME:
        req(b0, num_rows, "DateTime kinds")
        req(b1, (num_rows + 1) * 4, "DateTime offsets")
    elif encoding in (
        ColumnEncoding.UTF8,
        ColumnEncoding.LABEL,
        ColumnEncoding.KEY,
        ColumnEncoding.MIXED,
    ):
        req(b0, (num_rows + 1) * 4, "offsets")
    elif encoding == ColumnEncoding.NODE:
        req(b0, num_rows * 8, "Node IDs")
        req(b1, (num_rows + 1) * 4, "Node offsets")
    elif encoding == ColumnEncoding.FIXED_TENSOR_F32:
        req(b0, num_rows * (dim or 0) * 4, "FixedTensorF32")
    elif encoding == ColumnEncoding.FIXED_TENSOR_F64:
        req(b0, num_rows * (dim or 0) * 8, "FixedTensorF64")


class IpcStreamDecoder:
    """Incremental streaming decoder for TIPC (``application/vnd.tucodb.ipc``) byte streams."""

    def __init__(self) -> None:
        self._buf = bytearray()
        self._header_parsed = False
        self._stream_flags = 0
        self._columns: tuple[str, ...] = ()

    @property
    def columns(self) -> tuple[str, ...]:
        return self._columns

    @property
    def is_multi_graph(self) -> bool:
        return (self._stream_flags & _STREAM_FLAG_MULTI_GRAPH) != 0

    def push(self, chunk: bytes | bytearray | memoryview) -> list[IpcFrame]:
        """Appends incoming bytes and returns all complete frames decoded so far."""
        if not chunk:
            return []
        self._buf.extend(chunk)
        mv = memoryview(self._buf)
        pos = 0
        frames: list[IpcFrame] = []

        if not self._header_parsed:
            if len(mv) < _STREAM_HEADER_SIZE:
                return frames
            self._stream_flags = _validate_header(mv)
            self._header_parsed = True
            pos = _STREAM_HEADER_SIZE

        while pos + _MESSAGE_HEADER_SIZE <= len(mv):
            msg_type, body_len = _MSG_HDR_STRUCT.unpack_from(mv, pos)
            padded_len = _align8(body_len)
            frame_end = pos + _MESSAGE_HEADER_SIZE + padded_len
            if frame_end > len(mv):
                break
            body_start = pos + _MESSAGE_HEADER_SIZE
            body_view = mv[body_start : body_start + body_len]
            pos = frame_end
            try:
                if msg_type == _MSG_SCHEMA:
                    self._columns = _decode_schema_body(body_view)
                    frames.append(IpcFrame(kind="schema", columns=self._columns))
                elif msg_type == _MSG_RECORD_BATCH:
                    # Copy each streamed batch into immutable bytes so `self._buf` can be trimmed
                    # without holding a memoryview lock on the mutable bytearray.
                    owned = memoryview(bytes(body_view))
                    batch = _decode_record_batch_body(
                        self._columns, owned, self.is_multi_graph
                    )
                    frames.append(IpcFrame(kind="batch", batch=batch))
                elif msg_type == _MSG_END_OF_STREAM:
                    if len(body_view) < 16:
                        raise DatabaseError("Truncated TIPC EndOfStream message")
                    total_rows, elapsed_ms = _EOS_STRUCT.unpack_from(body_view, 0)
                    frames.append(
                        IpcFrame(kind="eos", total_rows=total_rows, elapsed_ms=elapsed_ms)
                    )
                elif msg_type == _MSG_ERROR:
                    if len(body_view) < 8:
                        raise DatabaseError("Truncated TIPC Error message")
                    code_len, msg_len = _ERR_HDR_STRUCT.unpack_from(body_view, 0)
                    code = bytes(body_view[8 : 8 + code_len]).decode("utf-8")
                    message = bytes(body_view[8 + code_len : 8 + code_len + msg_len]).decode(
                        "utf-8"
                    )
                    frames.append(IpcFrame(kind="error", code=code, message=message))
                else:
                    raise DatabaseError(f"Unknown TIPC message type {msg_type}")
            finally:
                body_view.release()

        mv.release()
        if pos > 0:
            del self._buf[:pos]
        return frames

    def finish(self) -> None:
        if self._buf:
            raise DatabaseError(f"Unexpected {len(self._buf)} trailing bytes in TIPC stream")


def decode_ipc_stream(data: bytes | bytearray | memoryview) -> IpcResult:
    """Decodes a complete TIPC byte buffer into an :class:`IpcResult` with zero-copy views.

    Raises the matching TucoDB exception subclass if the stream contains a TIPC ``Error`` frame.
    """
    mv = memoryview(data)
    if len(mv) < _STREAM_HEADER_SIZE:
        raise DatabaseError("Truncated TIPC stream header")
    stream_flags = _validate_header(mv)
    qualify_edges = (stream_flags & _STREAM_FLAG_MULTI_GRAPH) != 0

    pos = _STREAM_HEADER_SIZE
    columns: tuple[str, ...] = ()
    batches: list[ColumnarBatch] = []
    total_rows = 0
    elapsed_ms = 0.0
    saw_eos = False

    while pos < len(mv):
        if pos + _MESSAGE_HEADER_SIZE > len(mv):
            raise DatabaseError("Truncated TIPC message header")
        msg_type, body_len = _MSG_HDR_STRUCT.unpack_from(mv, pos)
        padded_len = _align8(body_len)
        body_start = pos + _MESSAGE_HEADER_SIZE
        frame_end = body_start + padded_len
        if frame_end > len(mv):
            raise DatabaseError("Truncated TIPC message body")
        body = mv[body_start : body_start + body_len]
        pos = frame_end

        if msg_type == _MSG_SCHEMA:
            columns = _decode_schema_body(body)
        elif msg_type == _MSG_RECORD_BATCH:
            batches.append(_decode_record_batch_body(columns, body, qualify_edges))
        elif msg_type == _MSG_END_OF_STREAM:
            if len(body) < 16:
                raise DatabaseError("Truncated TIPC EndOfStream message")
            total_rows, elapsed_ms = _EOS_STRUCT.unpack_from(body, 0)
            saw_eos = True
        elif msg_type == _MSG_ERROR:
            if len(body) < 8:
                raise DatabaseError("Truncated TIPC Error message")
            code_len, msg_len = _ERR_HDR_STRUCT.unpack_from(body, 0)
            code = bytes(body[8 : 8 + code_len]).decode("utf-8")
            message = bytes(body[8 + code_len : 8 + code_len + msg_len]).decode("utf-8")
            _raise_ipc_error(code, message)
        else:
            raise DatabaseError(f"Unknown TIPC message type {msg_type}")

    if not saw_eos:
        total_rows = sum(b.num_rows for b in batches)
    return IpcResult(columns, batches, total_rows, elapsed_ms)


def _iter_row_stream_ipc(stream: Any, batch_size: int) -> Iterator[ColumnarBatch]:
    """Internal generator backing ``Database.query_ipc_stream(...)``."""
    try:
        while True:
            raw = stream.next_batch_ipc(batch_size)
            if raw is None:
                break
            decoded = decode_ipc_stream(raw)
            for batch in decoded.batches:
                yield batch
    finally:
        stream.close()
