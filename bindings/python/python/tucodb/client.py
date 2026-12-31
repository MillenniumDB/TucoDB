"""Stdlib-only HTTP client for a remote TucoDB server (``tucodb.connect``).

Mirrors the embedded :class:`tucodb.Database` API so switching from embedded to remote is as
close as possible to changing ``open(path)`` to ``connect(url)``. Uses only the Python standard
library (``http.client``, ``json``, ``base64``, ``array``) plus the native ``Tensor`` and exception
classes from the compiled extension.

Wire contract: ``/v1`` typed JSON + NDJSON streaming, pinned by
``tests/fixtures/wire_values.json``. See ``docs/reference/http-api.md``.
"""

from __future__ import annotations

import array
import base64
import datetime as _dt
import decimal
import json
import math
import os
import socket
import sys
import threading
import uuid
from http import client as _http
from typing import Any, Iterator, Mapping
from urllib.parse import urlencode, urlsplit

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
from .ipc import (
    IPC_MIME_TYPE,
    ColumnarBatch,
    IpcResult,
    IpcStreamDecoder,
    _raise_ipc_error,
    decode_ipc_stream,
)

__all__ = [
    "connect",
    "RemoteDatabase",
    "RemoteRow",
    "RemoteQueryResult",
    "RemoteRowStream",
    "RemoteBatchTx",
    "RemoteCancelToken",
    "RemoteMutationSummary",
    "RemoteDatabaseStats",
    "RemoteExplainReport",
]

_PROTOCOL_VERSION = 1
_JS_SAFE_MAX = 2**53 - 1
_JS_SAFE_MIN = -(2**53 - 1)
# Envelope tags recognized when decoding server output. `label`, `key`, and `path` appear only in
# responses (they are not valid request-param envelopes), but the decoder must handle all of them.
_ENVELOPE_TAGS = frozenset(
    {"i64", "f64", "dec", "dt", "dict", "node", "edge", "label", "key", "tensor", "path"}
)
_DEFAULT_TIMEOUT_MS = 30_000.0

# --- Error mapping (server error code -> native exception hierarchy) ---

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


def _raise_api_error(status: int, body: bytes) -> None:
    code = ""
    message = ""
    try:
        payload = json.loads(body)
        err = payload.get("error", {})
        code = err.get("code", "")
        message = err.get("message", "")
    except (ValueError, AttributeError):
        message = body.decode("utf-8", "replace")
    if not message:
        message = f"HTTP {status}"
    if code == "TIMEOUT":
        raise TimeoutError(message)
    if code in ("UNAUTHORIZED", "FORBIDDEN", "READ_ONLY"):
        raise PermissionError(message)
    exc = _CODE_TO_EXC.get(code, DatabaseError)
    raise exc(message)


# --- Typed value decoding (wire -> Python), matching bindings/python/src/values.rs ---


def _decode_datetime(kind: str, iso: str) -> Any:
    try:
        if kind == "date":
            d = _dt.date.fromisoformat(iso)
            if not (1 <= d.year <= 9999) or "Z" in iso or "+" in iso[10:]:
                return iso
            return d
        if kind == "time":
            return _dt.time.fromisoformat(iso)
        # datetime / datetimestamp
        obj = _dt.datetime.fromisoformat(iso)
        if not (1 <= obj.year <= 9999):
            return iso
        return obj
    except ValueError:
        return iso


def _decode_node(env: dict) -> Any:
    kind = env.get("kind")
    v = env.get("v")
    if kind == "string":
        return v
    if kind == "uint64":
        return f"_n{v}"
    if kind == "hex":
        return bytes.fromhex(v[2:] if v.startswith("0x") else v)
    if kind == "uuid":
        return uuid.UUID(v)
    return v


def _decode_tensor(env: dict) -> Tensor:
    dtype = env.get("dtype", "FLOAT32")
    code = "f" if dtype == "FLOAT32" else "d"
    raw = base64.b64decode(env["b64"])
    arr = array.array(code)
    arr.frombytes(raw)
    if sys.byteorder != "little":
        arr.byteswap()
    return Tensor(arr)


def _node_display_name(env: dict) -> str:
    kind = env.get("kind")
    v = env.get("v")
    if kind == "uint64":
        return f"_n{v}"
    return v


def _decode_path(env: dict) -> str:
    nodes = [_node_display_name(n) for n in env.get("nodes", [])]
    steps = env.get("steps", [])
    out = [f"({nodes[0]})"] if nodes else ["()"]
    for i, step in enumerate(steps):
        label = step.get("label", "")
        arrow = "<-[" if step.get("inverse") else "-["
        tail = "]-" if step.get("inverse") else "]->"
        nxt = nodes[i + 1] if i + 1 < len(nodes) else "?"
        out.append(f"{arrow}:{label}{tail}({nxt})")
    return "".join(out)


def _decode_value(v: Any) -> Any:
    if isinstance(v, dict):
        tag = v.get("$t")
        if isinstance(tag, str) and tag in _ENVELOPE_TAGS:
            if tag == "i64":
                return int(v["v"])
            if tag == "f64":
                return float(v["v"])
            if tag == "dec":
                return decimal.Decimal(v["v"])
            if tag == "dt":
                return _decode_datetime(v.get("kind", "datetime"), v["v"])
            if tag == "node":
                return _decode_node(v)
            if tag == "edge":
                g = v.get("graph")
                if isinstance(g, str):
                    if g and (g[0].isalpha() or g[0] == "_") and all(
                        ch.isalnum() or ch in ("_", "-") for ch in g
                    ):
                        return f"_e{v['id']}@{g}"
                    escaped = g.replace("\\", "\\\\").replace('"', '\\"')
                    return f'_e{v["id"]}@"{escaped}"'
                return f"_e{v['id']}"
            if tag in ("label", "key"):
                return v["v"]
            if tag == "dict":
                return {k: _decode_value(x) for k, x in v["v"].items()}
            if tag == "tensor":
                return _decode_tensor(v)
            if tag == "path":
                return _decode_path(v)
        return {k: _decode_value(x) for k, x in v.items()}
    if isinstance(v, list):
        return [_decode_value(x) for x in v]
    return v


# --- Typed value encoding (Python -> wire params), matching py_to_engine_value ---


def _encode_tensor(t: Tensor) -> dict:
    dtype = t.dtype
    code = "f" if dtype == "FLOAT32" else "d"
    arr = array.array(code, t.to_list())
    if sys.byteorder != "little":
        arr.byteswap()
    return {
        "$t": "tensor",
        "dtype": dtype,
        "dim": t.dim,
        "b64": base64.b64encode(arr.tobytes()).decode("ascii"),
    }


def _tz_suffix(value: Any) -> str:
    offset = value.utcoffset()
    if offset is None:
        return ""
    mins = int(offset.total_seconds()) // 60
    if mins == 0:
        return "Z"
    sign = "+" if mins > 0 else "-"
    mins = abs(mins)
    return f"{sign}{mins // 60:02d}:{mins % 60:02d}"


def _encode_datetime(value: Any) -> dict:
    # Match the embedded bindings exactly: millisecond precision (microseconds truncated), and
    # `date` params carry no timezone (DateTime::new_date ignores it).
    if isinstance(value, _dt.datetime):
        ms = value.microsecond // 1000
        s = (
            f"{value.year:04d}-{value.month:02d}-{value.day:02d}"
            f"T{value.hour:02d}:{value.minute:02d}:{value.second:02d}"
        )
        if ms:
            s += f".{ms:03d}"
        return {"$t": "dt", "kind": "datetime", "v": s + _tz_suffix(value)}
    if isinstance(value, _dt.date):
        s = f"{value.year:04d}-{value.month:02d}-{value.day:02d}"
        return {"$t": "dt", "kind": "date", "v": s}
    if isinstance(value, _dt.time):
        ms = value.microsecond // 1000
        s = f"{value.hour:02d}:{value.minute:02d}:{value.second:02d}"
        if ms:
            s += f".{ms:03d}"
        return {"$t": "dt", "kind": "time", "v": s + _tz_suffix(value)}
    raise TypeError(f"Unsupported temporal type {type(value)!r}")


def _encode_param(value: Any) -> Any:
    if value is None:
        return None
    if isinstance(value, bool):
        return value
    if isinstance(value, int):
        if _JS_SAFE_MIN <= value <= _JS_SAFE_MAX:
            return value
        return {"$t": "i64", "v": str(value)}
    if isinstance(value, float):
        if math.isfinite(value):
            return value
        if math.isnan(value):
            return {"$t": "f64", "v": "NaN"}
        return {"$t": "f64", "v": "Infinity" if value > 0 else "-Infinity"}
    if isinstance(value, str):
        return value
    if isinstance(value, Tensor):
        return _encode_tensor(value)
    if isinstance(value, decimal.Decimal):
        if not value.is_finite():
            raise ValueError(f"Decimal parameter must be finite, got {value}")
        return {"$t": "dec", "v": format(value, "f")}
    if isinstance(value, (_dt.datetime, _dt.date, _dt.time)):
        return _encode_datetime(value)
    if isinstance(value, (list, tuple)):
        return [_encode_param(x) for x in value]
    if isinstance(value, dict):
        return {"$t": "dict", "v": {k: _encode_param(x) for k, x in value.items()}}
    if isinstance(value, array.array) and value.typecode in ("f", "d"):
        return _encode_tensor(Tensor(value))
    raise TypeError(
        f"Unsupported parameter type {type(value).__name__!r}. Supported: None, bool, int, "
        "float, str, list, dict, datetime/date/time, Decimal, Tensor, or 1D float arrays."
    )


def _encode_params(params: Mapping[str, Any] | None) -> dict | None:
    if params is None:
        return None
    return {k: _encode_param(v) for k, v in params.items()}


# --- ASCII table formatting (matches bindings/python/src/table.rs) ---


def _format_cell(value: Any) -> str:
    if value is None:
        return "NULL"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, float):
        return repr(value)
    if isinstance(value, decimal.Decimal):
        return format(value, "f")
    if isinstance(value, (_dt.datetime, _dt.date, _dt.time)):
        return value.isoformat()
    if isinstance(value, bytes):
        return "0x" + value.hex().upper()
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, Tensor):
        return str(value)
    if isinstance(value, list):
        return "[" + ", ".join(_format_nested(x) for x in value) + "]"
    if isinstance(value, dict):
        return "{" + ", ".join(f"{k}: {_format_nested(v)}" for k, v in value.items()) + "}"
    return str(value)


def _format_nested(value: Any) -> str:
    if isinstance(value, str):
        return f'"{value}"'
    return _format_cell(value)


def _format_table(columns: list[str], rows: list[list[Any]]) -> str:
    if not columns:
        return "(Empty result set)"
    formatted = [[_format_cell(v) for v in row] for row in rows]
    widths = [len(c) for c in columns]
    for row in formatted:
        for i, cell in enumerate(row):
            if i < len(widths):
                widths[i] = max(widths[i], len(cell))

    def border(fill: str) -> str:
        return "+" + "+".join(fill * (w + 2) for w in widths) + "+\n"

    out = [border("-")]
    out.append("|" + "|".join(f" {c:<{widths[i]}} " for i, c in enumerate(columns)) + "|\n")
    out.append(border("="))
    for row in formatted:
        out.append("|" + "|".join(f" {cell:<{widths[i]}} " for i, cell in enumerate(row)) + "|\n")
    out.append(border("-"))
    suffix = "" if len(rows) == 1 else "s"
    out.append(f"({len(rows)} row{suffix})")
    return "".join(out)


def _column_key(col: str, strip_prefix: bool) -> str:
    return col[1:] if strip_prefix and col.startswith("?") else col


# --- Result row / result set / stream ---


class RemoteRow:
    """A single materialized result row (API parity with embedded ``Row``)."""

    __slots__ = ("_columns", "_values")

    def __init__(self, columns: list[str], values: list[Any]) -> None:
        self._columns = columns
        self._values = values

    @property
    def columns(self) -> list[str]:
        return list(self._columns)

    def __len__(self) -> int:
        return len(self._values)

    def _find_column(self, name: str) -> int:
        stripped = name[1:] if name.startswith("?") else name
        for i, col in enumerate(self._columns):
            if col == name or (col.startswith("?") and col[1:] == stripped):
                return i
        raise KeyError(f"Unknown column {name!r}")

    def __getitem__(self, key: int | str) -> Any:
        if isinstance(key, int):
            return self._values[key]
        if isinstance(key, str):
            return self._values[self._find_column(key)]
        raise TypeError("Row indices must be integers or column name strings")

    def __iter__(self) -> Iterator[Any]:
        return iter(self._values)

    def to_dict(self, *, strip_prefix: bool = True) -> dict[str, Any]:
        return {
            _column_key(c, strip_prefix): v for c, v in zip(self._columns, self._values)
        }

    def __str__(self) -> str:
        parts = [f"{c}={_format_cell(v)}" for c, v in zip(self._columns, self._values)]
        return "Row(" + ", ".join(parts) + ")"

    def __repr__(self) -> str:
        return self.__str__()


class RemoteQueryResult:
    """Materialized result set (API parity with embedded ``QueryResult``)."""

    __slots__ = ("_columns", "_rows")

    def __init__(self, columns: list[str], rows: list[list[Any]]) -> None:
        self._columns = columns
        self._rows = rows

    @property
    def columns(self) -> list[str]:
        return list(self._columns)

    def __len__(self) -> int:
        return len(self._rows)

    def __getitem__(self, idx: int) -> RemoteRow:
        return RemoteRow(self._columns, self._rows[idx])

    def __iter__(self) -> Iterator[RemoteRow]:
        for row in self._rows:
            yield RemoteRow(self._columns, row)

    def to_dicts(self, *, strip_prefix: bool = True) -> list[dict[str, Any]]:
        return [
            {_column_key(c, strip_prefix): v for c, v in zip(self._columns, row)}
            for row in self._rows
        ]

    def __str__(self) -> str:
        return _format_table(self._columns, self._rows)

    def __repr__(self) -> str:
        return f"QueryResult(columns={self._columns!r}, rows={len(self._rows)})"


class RemoteCancelToken:
    """Cooperative cancellation handle for remote queries.

    Cancelling closes the underlying HTTP connection(s), which the server detects as a client
    disconnect and uses to abort the running query/stream.
    """

    def __init__(self) -> None:
        self._cancelled = False
        self._lock = threading.Lock()
        self._connections: list[_http.HTTPConnection] = []

    def _register(self, conn: _http.HTTPConnection) -> None:
        with self._lock:
            if self._cancelled:
                _shutdown_conn(conn)
            else:
                self._connections.append(conn)

    def cancel(self) -> None:
        with self._lock:
            self._cancelled = True
            conns = self._connections
            self._connections = []
        for conn in conns:
            _shutdown_conn(conn)

    @property
    def is_cancelled(self) -> bool:
        return self._cancelled

    def __repr__(self) -> str:
        return f"CancelToken(cancelled={self._cancelled})"


def _shutdown_conn(conn: _http.HTTPConnection) -> None:
    sock = getattr(conn, "sock", None)
    if sock is not None:
        try:
            sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
    try:
        conn.close()
    except OSError:
        pass


class RemoteRowStream:
    """Lazy NDJSON row iterator (API parity with embedded ``RowStream``)."""

    def __init__(
        self,
        conn: _http.HTTPConnection,
        response: _http.HTTPResponse,
        cancel_token: RemoteCancelToken,
        *,
        ipc: bool = False,
    ) -> None:
        self._conn = conn
        self._response = response
        self._cancel_token = cancel_token
        self._ipc = ipc
        self._columns: list[str] = []
        self._buffer: list[list[Any]] = []
        self._closed = False
        self._done = False
        self._row_count = 0
        self._elapsed_ms: float | None = None
        if ipc:
            self._ipc_decoder = IpcStreamDecoder()
            self._ipc_queue: list[Any] = []
            self._lines = iter(())
        else:
            self._ipc_decoder = None
            self._ipc_queue = []
            self._lines = iter(response)
        self._read_meta()

    def _next_ipc_frame(self) -> Any:
        assert self._ipc_decoder is not None
        while not self._ipc_queue:
            try:
                chunk = self._response.read(65_536)
            except (OSError, _http.HTTPException) as e:
                self._closed = True
                self._close_resources()
                if self._cancel_token.is_cancelled:
                    raise QueryCancelledError("Query cancelled") from e
                raise ConnectionError(f"Stream failed: {e}") from e
            if not chunk:
                self._ipc_decoder.finish()
                return None
            self._ipc_queue.extend(self._ipc_decoder.push(chunk))
        return self._ipc_queue.pop(0)

    def _read_meta(self) -> None:
        if self._ipc:
            frame = self._next_ipc_frame()
            if frame is None:
                self._closed = True
                return
            if frame.kind == "error":
                self._closed = True
                self._close_resources()
                _raise_ipc_error(frame.code, frame.message)
            if frame.kind == "schema" and frame.columns is not None:
                self._columns = list(frame.columns)
            elif frame.kind == "eos":
                self._row_count = frame.total_rows
                self._elapsed_ms = frame.elapsed_ms
                self._done = True
                self._closed = True
                self._close_resources()
            return
        frame = self._next_frame()
        if frame is None:
            self._closed = True
            return
        if frame.get("type") == "error":
            self._closed = True
            self._close_resources()
            _raise_api_error(400, json.dumps({"error": frame}).encode())
        if frame.get("type") == "meta":
            self._columns = list(frame.get("columns", []))

    def _next_frame(self) -> dict | None:
        try:
            for line in self._lines:
                line = line.strip()
                if line:
                    return json.loads(line)
        except (OSError, _http.HTTPException) as e:
            self._closed = True
            self._close_resources()
            if self._cancel_token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"Stream failed: {e}") from e
        return None

    def _close_resources(self) -> None:
        try:
            self._response.close()
        except OSError:
            pass
        try:
            self._conn.close()
        except OSError:
            pass

    @property
    def columns(self) -> list[str]:
        return list(self._columns)

    @property
    def is_closed(self) -> bool:
        return self._closed

    @property
    def cancel_token(self) -> RemoteCancelToken:
        return self._cancel_token

    @property
    def row_count(self) -> int:
        return self._row_count

    @property
    def elapsed_ms(self) -> float | None:
        return self._elapsed_ms

    def cancel(self) -> None:
        self._cancel_token.cancel()
        self.close()

    def close(self) -> None:
        if not self._closed:
            self._closed = True
            self._close_resources()

    def _pull_batch(self) -> bool:
        """Read frames until a rows batch is buffered or the stream ends. Returns False at end."""
        if self._ipc:
            while not self._buffer:
                frame = self._next_ipc_frame()
                if frame is None:
                    self._closed = True
                    self._close_resources()
                    return False
                if frame.kind == "batch" and frame.batch is not None:
                    self._buffer = frame.batch.to_rows()
                    return bool(self._buffer)
                if frame.kind == "eos":
                    self._row_count = frame.total_rows
                    self._elapsed_ms = frame.elapsed_ms
                    self._done = True
                    self._closed = True
                    self._close_resources()
                    return False
                if frame.kind == "error":
                    self._closed = True
                    self._close_resources()
                    _raise_ipc_error(frame.code, frame.message)
            return True
        while not self._buffer:
            frame = self._next_frame()
            if frame is None:
                self._closed = True
                self._close_resources()
                return False
            kind = frame.get("type")
            if kind == "rows":
                self._buffer = [
                    [_decode_value(v) for v in row] for row in frame.get("rows", [])
                ]
                return True
            if kind == "done":
                self._row_count = frame.get("row_count", self._row_count)
                self._elapsed_ms = frame.get("elapsed_ms")
                self._done = True
                self._closed = True
                self._close_resources()
                return False
            if kind == "error":
                self._closed = True
                self._close_resources()
                _raise_api_error(400, json.dumps({"error": frame}).encode())
        return True

    def __iter__(self) -> RemoteRowStream:
        return self

    def __next__(self) -> RemoteRow:
        if self._cancel_token.is_cancelled:
            self.close()
            raise QueryCancelledError("Query cancelled")
        if self._closed and not self._buffer:
            raise StopIteration
        if not self._buffer and not self._pull_batch():
            raise StopIteration
        row = self._buffer.pop(0)
        return RemoteRow(self._columns, row)

    def fetch_many(self, size: int = 1024) -> list[RemoteRow]:
        if size < 1:
            raise ValueError("size must be >= 1")
        out: list[RemoteRow] = []
        for _ in range(size):
            try:
                out.append(next(self))
            except StopIteration:
                break
        return out

    def to_result(self) -> RemoteQueryResult:
        rows = [row._values for row in self]
        return RemoteQueryResult(self._columns, rows)

    def __enter__(self) -> RemoteRowStream:
        return self

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> None:
        self.close()

    def __repr__(self) -> str:
        return f"RowStream(columns={self._columns!r}, closed={self._closed})"


# --- Summary / stats / explain value objects ---


class RemoteMutationSummary:
    """Mutation counters (API parity with embedded ``MutationSummary``)."""

    _FIELDS = (
        "nodes_created",
        "nodes_deleted",
        "edges_created",
        "edges_deleted",
        "labels_added",
        "labels_removed",
        "properties_set",
        "properties_removed",
        "indexes_created",
        "indexes_dropped",
    )

    def __init__(self, data: Mapping[str, Any]) -> None:
        for f in self._FIELDS:
            setattr(self, f, int(data.get(f, 0)))

    @property
    def is_empty(self) -> bool:
        return all(getattr(self, f) == 0 for f in self._FIELDS)

    def __str__(self) -> str:
        parts = [f"{f}={getattr(self, f)}" for f in self._FIELDS if getattr(self, f)]
        return ", ".join(parts) if parts else "no changes"

    def __repr__(self) -> str:
        return f"MutationSummary({self})"


class RemoteDatabaseStats:
    """Catalog statistics snapshot (API parity with embedded ``DatabaseStats``)."""

    _FIELDS = (
        "node_count",
        "edge_count",
        "node_label_count",
        "node_key_count",
        "edge_key_count",
        "label_count",
        "key_count",
        "secondary_index_count",
        "page_count",
    )

    def __init__(self, data: Mapping[str, Any]) -> None:
        for f in self._FIELDS:
            setattr(self, f, int(data.get(f, 0)))

    def __repr__(self) -> str:
        return (
            f"DatabaseStats(nodes={self.node_count}, edges={self.edge_count}, "
            f"labels={self.label_count}, keys={self.key_count}, "
            f"secondary_indexes={self.secondary_index_count}, pages={self.page_count})"
        )

    def __str__(self) -> str:
        return self.__repr__()


class RemoteExplainReport:
    """Query plan / profiling report (API parity with embedded ``ExplainReport``)."""

    def __init__(self, data: Mapping[str, Any]) -> None:
        self.analyze = bool(data.get("analyze", False))
        self.parse_time_ms = float(data.get("parse_time_ms", 0.0))
        self.optimize_time_ms = float(data.get("optimize_time_ms", 0.0))
        self.execution_time_ms = data.get("execution_time_ms")
        self.total_time_ms = float(data.get("total_time_ms", 0.0))
        self.result_rows = data.get("result_rows")
        self.total_vars = int(data.get("total_vars", 0))
        self.named_vars = int(data.get("named_vars", 0))
        self.anonymous_vars = int(data.get("anonymous_vars", 0))
        self.text = data.get("text", "")

    def __str__(self) -> str:
        return self.text

    def __repr__(self) -> str:
        return (
            f"ExplainReport(analyze={self.analyze}, total_time_ms={self.total_time_ms:.3f}, "
            f"result_rows={self.result_rows!r})"
        )


# --- Batch transaction ---


class RemoteBatchTx:
    """Atomic multi-statement write transaction over a single ``POST /v1/tx`` round-trip.

    Statements are buffered and committed together on a clean context-manager exit (or via
    :meth:`commit`); an exception rolls back by discarding them. Unlike the embedded
    ``WriteTransaction``, per-statement results are only available after commit (``results``),
    because the server executes the whole batch atomically in one request.
    """

    def __init__(self, db: RemoteDatabase) -> None:
        self._db = db
        self._statements: list[dict] = []
        self._active = True
        self.results: list[RemoteMutationSummary | RemoteQueryResult] = []

    def _check_active(self) -> None:
        if not self._active:
            raise DatabaseError("Transaction is no longer active")

    def execute(self, mql: str, params: Mapping[str, Any] | None = None) -> None:
        self._check_active()
        self._statements.append(
            {"mql": mql, "params": _encode_params(params), "mode": "execute"}
        )

    def query(self, mql: str, params: Mapping[str, Any] | None = None) -> None:
        self._check_active()
        self._statements.append(
            {"mql": mql, "params": _encode_params(params), "mode": "query"}
        )

    def commit(self) -> None:
        self._check_active()
        self._active = False
        if not self._statements:
            return
        resp = self._db._post(
            self._db._graph_path("tx"),
            {"statements": self._statements, "format": "typed"},
        )
        self.results = [self._parse_result(r) for r in resp.get("results", [])]

    def _parse_result(self, r: dict) -> RemoteMutationSummary | RemoteQueryResult:
        if r.get("type") == "query":
            rows = [[_decode_value(v) for v in row] for row in r.get("rows", [])]
            return RemoteQueryResult(list(r.get("columns", [])), rows)
        return RemoteMutationSummary(r.get("summary", {}))

    def rollback(self) -> None:
        self._check_active()
        self._active = False
        self._statements = []

    @property
    def is_active(self) -> bool:
        return self._active

    def __enter__(self) -> RemoteBatchTx:
        self._check_active()
        return self

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> bool:
        if self._active:
            if exc_type is None:
                self.commit()
            else:
                self.rollback()
        return False

    def __repr__(self) -> str:
        return f"WriteTransaction(active={self._active})"


# --- Remote database handle ---


class RemoteDatabase:
    """Remote graph handle backed by a TucoDB HTTP server (API parity with ``Database``)."""

    def __init__(
        self,
        url: str,
        *,
        database: str = "default",
        namespace: str | None = None,
        auth_token: str | None = None,
        timeout_ms: float = _DEFAULT_TIMEOUT_MS,
        protocol: str = "json",
    ) -> None:
        if protocol not in ("json", "ipc"):
            raise ValueError(f"Unsupported protocol {protocol!r}; expected 'json' or 'ipc'")
        parts = urlsplit(url if "://" in url else f"http://{url}")
        if parts.scheme not in ("http", "https"):
            raise ValueError(f"Unsupported URL scheme {parts.scheme!r}")
        self._scheme = parts.scheme
        self._host = parts.hostname or "127.0.0.1"
        self._port = parts.port or (443 if parts.scheme == "https" else 80)
        raw_db = database.strip("/")
        raw_ns = (namespace or "").strip("/")
        self._database = f"{raw_ns}/{raw_db}" if raw_ns and raw_db != "default" else raw_db
        self._token = auth_token if auth_token is not None else os.environ.get("TUCODB_TOKEN")
        self._timeout_ms = float(timeout_ms)
        self._protocol = protocol
        self._closed = False
        self._read_only = False
        self._server_version = ""
        self._mode = ""
        self._check_health()

    # -- connection plumbing --

    def _new_conn(self, timeout_s: float | None) -> _http.HTTPConnection:
        cls = _http.HTTPSConnection if self._scheme == "https" else _http.HTTPConnection
        return cls(self._host, self._port, timeout=timeout_s)

    def _headers(self, body: bytes | None, content_type: str | None) -> dict[str, str]:
        headers = {"Accept": "application/json", "Connection": "close"}
        if self._token:
            headers["Authorization"] = f"Bearer {self._token}"
        if body is not None:
            headers["Content-Type"] = content_type or "application/json"
            headers["Content-Length"] = str(len(body))
        return headers

    def _check_health(self) -> None:
        conn = self._new_conn(self._timeout_ms / 1000.0 + 5.0)
        try:
            conn.request("GET", "/v1/health", headers=self._headers(None, None))
            resp = conn.getresponse()
            data = resp.read()
            if resp.status >= 400:
                _raise_api_error(resp.status, data)
            info = json.loads(data)
        except (OSError, _http.HTTPException) as e:
            raise ConnectionError(f"Cannot reach TucoDB server at {self._url()}: {e}") from e
        finally:
            conn.close()
        protocol = info.get("protocol")
        if protocol != _PROTOCOL_VERSION:
            raise DatabaseError(
                f"Unsupported server protocol {protocol!r} (client speaks {_PROTOCOL_VERSION})"
            )
        self._read_only = bool(info.get("read_only", False))
        self._server_version = info.get("version", "")
        self._mode = info.get("mode", "")

    def _url(self) -> str:
        return f"{self._scheme}://{self._host}:{self._port}"

    def _graph_path(self, suffix: str) -> str:
        if self._database == "default":
            return f"/v1/{suffix}"
        return f"/v1/dbs/{self._database}/{suffix}"

    def _effective_timeout_s(self, timeout_ms: float | None) -> float:
        ms = self._timeout_ms if timeout_ms is None else float(timeout_ms)
        return ms / 1000.0 + 5.0

    def _request_json(
        self,
        method: str,
        path: str,
        body: Any | None = None,
        *,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
        raw_body: bytes | None = None,
        content_type: str | None = None,
    ) -> Any:
        if self._closed:
            raise DatabaseError("Database is closed")
        if raw_body is not None:
            payload = raw_body
        elif body is not None:
            payload = json.dumps(body).encode("utf-8")
        else:
            payload = None
        conn = self._new_conn(self._effective_timeout_s(timeout_ms))
        if cancel_token is not None:
            cancel_token._register(conn)
        try:
            conn.request(method, path, body=payload, headers=self._headers(payload, content_type))
            resp = conn.getresponse()
            data = resp.read()
        except socket.timeout as e:
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            if cancel_token is not None and cancel_token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"Request to {path} failed: {e}") from e
        finally:
            conn.close()
        if resp.status >= 400:
            _raise_api_error(resp.status, data)
        return json.loads(data) if data else {}

    def _post(self, path: str, body: Any, **kw: Any) -> Any:
        return self._request_json("POST", path, body, **kw)

    def _get(self, path: str, **kw: Any) -> Any:
        return self._request_json("GET", path, None, **kw)

    # -- query / execute --

    def query(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> RemoteQueryResult:
        if self._protocol == "ipc":
            res = self.query_ipc(
                mql,
                params,
                timeout_ms=timeout_ms,
                cancel_token=cancel_token,
            )
            return RemoteQueryResult(list(res.columns), res.to_rows())
        resp = self._post(
            self._graph_path("query"),
            {
                "mql": mql,
                "params": _encode_params(params),
                "timeout_ms": _timeout_arg(timeout_ms, self._timeout_ms),
                "format": "typed",
            },
            timeout_ms=timeout_ms,
            cancel_token=cancel_token,
        )
        rows = [[_decode_value(v) for v in row] for row in resp.get("rows", [])]
        return RemoteQueryResult(list(resp.get("columns", [])), rows)

    def query_ipc_raw(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        batch_size: int = 4096,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> bytes:
        """Executes a read query via TIPC and returns the raw binary stream bytes."""
        if self._closed:
            raise DatabaseError("Database is closed")
        body = json.dumps(
            {
                "mql": mql,
                "params": _encode_params(params),
                "timeout_ms": _timeout_arg(timeout_ms, self._timeout_ms),
                "batch_size": batch_size,
            }
        ).encode("utf-8")
        headers = self._headers(body, "application/json")
        headers["Accept"] = IPC_MIME_TYPE
        conn = self._new_conn(self._effective_timeout_s(timeout_ms))
        if cancel_token is not None:
            cancel_token._register(conn)
        try:
            conn.request("POST", self._graph_path("query"), body=body, headers=headers)
            resp = conn.getresponse()
            data = resp.read()
        except socket.timeout as e:
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            if cancel_token is not None and cancel_token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"IPC query request failed: {e}") from e
        finally:
            conn.close()
        if resp.status >= 400:
            _raise_api_error(resp.status, data)
        return data

    def query_ipc(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        batch_size: int = 4096,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> IpcResult:
        """Executes a read query using TIPC (``Accept: application/vnd.tucodb.ipc``) and returns
        an :class:`IpcResult` with zero-copy columnar ``memoryview`` buffers."""
        data = self.query_ipc_raw(
            mql,
            params,
            batch_size=batch_size,
            timeout_ms=timeout_ms,
            cancel_token=cancel_token,
        )
        return decode_ipc_stream(data)

    def query_columnar(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        batch_size: int = 4096,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> IpcResult:
        """Alias for :meth:`query_ipc` (API parity with embedded ``Database.query_columnar``)."""
        return self.query_ipc(
            mql,
            params,
            batch_size=batch_size,
            timeout_ms=timeout_ms,
            cancel_token=cancel_token,
        )

    def query_ipc_stream(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        batch_size: int = 256,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> Iterator[ColumnarBatch]:
        """Streams columnar :class:`ColumnarBatch` frames over HTTP using TIPC
        (``POST /v1/query/stream`` with ``Accept: application/vnd.tucodb.ipc``)."""
        if self._closed:
            raise DatabaseError("Database is closed")
        token = cancel_token if cancel_token is not None else RemoteCancelToken()
        body = json.dumps(
            {
                "mql": mql,
                "params": _encode_params(params),
                "timeout_ms": _timeout_arg(timeout_ms, self._timeout_ms),
                "batch_size": batch_size,
            }
        ).encode("utf-8")
        headers = self._headers(body, "application/json")
        headers["Accept"] = IPC_MIME_TYPE
        conn = self._new_conn(self._effective_timeout_s(timeout_ms))
        token._register(conn)
        try:
            conn.request("POST", self._graph_path("query/stream"), body=body, headers=headers)
            resp = conn.getresponse()
            if resp.status >= 400:
                data = resp.read()
                conn.close()
                _raise_api_error(resp.status, data)
        except socket.timeout as e:
            conn.close()
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            conn.close()
            if token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"IPC streaming request failed: {e}") from e

        decoder = IpcStreamDecoder()
        try:
            while True:
                chunk = resp.read(65_536)
                if not chunk:
                    break
                for frame in decoder.push(chunk):
                    if frame.kind == "batch" and frame.batch is not None:
                        yield frame.batch
                    elif frame.kind == "error":
                        _raise_ipc_error(frame.code, frame.message)
            decoder.finish()
        except socket.timeout as e:
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            if token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"IPC stream read failed: {e}") from e
        finally:
            conn.close()

    def query_stream(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
        batch_size: int = 256,
    ) -> RemoteRowStream:
        if self._closed:
            raise DatabaseError("Database is closed")
        token = cancel_token if cancel_token is not None else RemoteCancelToken()
        body = json.dumps(
            {
                "mql": mql,
                "params": _encode_params(params),
                "timeout_ms": _timeout_arg(timeout_ms, self._timeout_ms),
                "batch_size": batch_size,
                "format": "typed",
            }
        ).encode("utf-8")
        use_ipc = self._protocol == "ipc"
        headers = self._headers(body, "application/json")
        if use_ipc:
            headers["Accept"] = IPC_MIME_TYPE
        conn = self._new_conn(self._effective_timeout_s(timeout_ms))
        token._register(conn)
        try:
            conn.request(
                "POST",
                self._graph_path("query/stream"),
                body=body,
                headers=headers,
            )
            resp = conn.getresponse()
            if resp.status >= 400:
                data = resp.read()
                conn.close()
                _raise_api_error(resp.status, data)
        except socket.timeout as e:
            conn.close()
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            conn.close()
            if token.is_cancelled:
                raise QueryCancelledError("Query cancelled") from e
            raise ConnectionError(f"Streaming request failed: {e}") from e
        return RemoteRowStream(conn, resp, token, ipc=use_ipc)

    def stream(self, mql: str, params: Mapping[str, Any] | None = None, **kw: Any) -> RemoteRowStream:
        return self.query_stream(mql, params, **kw)

    def execute(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        timeout_ms: float | None = None,
        cancel_token: RemoteCancelToken | None = None,
    ) -> RemoteMutationSummary:
        resp = self._post(
            self._graph_path("execute"),
            {
                "mql": mql,
                "params": _encode_params(params),
                "timeout_ms": _timeout_arg(timeout_ms, self._timeout_ms),
            },
            timeout_ms=timeout_ms,
            cancel_token=cancel_token,
        )
        return RemoteMutationSummary(resp.get("summary", {}))

    def write_tx(self) -> RemoteBatchTx:
        if self._closed:
            raise DatabaseError("Database is closed")
        return RemoteBatchTx(self)

    def batch_tx(self) -> RemoteBatchTx:
        return self.write_tx()

    def explain(
        self,
        mql: str,
        params: Mapping[str, Any] | None = None,
        *,
        analyze: bool = False,
    ) -> RemoteExplainReport:
        resp = self._post(
            self._graph_path("explain"),
            {"mql": mql, "params": _encode_params(params), "analyze": analyze},
        )
        return RemoteExplainReport(resp.get("report", {}))

    def flush(self) -> None:
        self._post(self._graph_path("flush"), {})

    def stats(self) -> RemoteDatabaseStats:
        return RemoteDatabaseStats(self._get(self._graph_path("stats")))

    def schema(self) -> dict:
        return self._get(self._graph_path("schema"))

    def check_integrity(self) -> list[str]:
        resp = self._post(self._graph_path("check-integrity"), {})
        return list(resp.get("problems", []))

    # -- admin & namespace helpers --

    def list_namespaces(self, *, prefix: str | None = None) -> list[dict]:
        path = "/v1/namespaces"
        if prefix:
            path = f"{path}?{urlencode({'prefix': prefix})}"
        return list(self._get(path).get("namespaces", []))

    def create_namespace(self, name: str) -> dict:
        return self._request_json("POST", "/v1/namespaces", {"name": name})

    def delete_namespace(self, name: str, *, force: bool = False) -> dict:
        clean = name.strip("/")
        q = "?force=true" if force else ""
        return self._request_json("DELETE", f"/v1/namespaces/{clean}{q}")

    def list_databases(
        self, *, namespace: str | None = None, recursive: bool = True
    ) -> list[dict]:
        params: dict[str, str] = {}
        if namespace is not None:
            params["namespace"] = namespace
            params["recursive"] = "true" if recursive else "false"
        path = f"/v1/dbs?{urlencode(params)}" if params else "/v1/dbs"
        return list(self._get(path).get("databases", []))

    def create_database(self, name: str, *, namespace: str | None = None) -> dict:
        body: dict[str, Any] = {"name": name}
        if namespace:
            body["namespace"] = namespace
        return self._request_json("POST", "/v1/dbs", body)

    def delete_database(self, name: str) -> dict:
        return self._request_json("DELETE", f"/v1/dbs/{name.strip('/')}")

    def import_qm(
        self,
        name: str,
        data: bytes,
        *,
        namespace: str | None = None,
        timeout_ms: float | None = None,
    ) -> dict:
        raw_ns = (namespace or "").strip("/")
        clean = name.strip("/")
        target = f"{raw_ns}/{clean}" if raw_ns else clean
        return self._request_json(
            "POST",
            f"/v1/dbs/{target}/import",
            raw_body=data,
            content_type="application/octet-stream",
            timeout_ms=timeout_ms if timeout_ms is not None else max(self._timeout_ms, 300_000.0),
        )

    def import_qm_file(
        self,
        name: str,
        path: str | os.PathLike[str],
        *,
        namespace: str | None = None,
        timeout_ms: float | None = None,
    ) -> dict:
        """Streams a local ``.qm``, ``.qm.bz2``, ``.qm.gz``, ``.qm.zst``, or ``.qm.xz`` file into a new remote graph."""
        if self._closed:
            raise DatabaseError("Database is closed")
        raw_ns = (namespace or "").strip("/")
        clean = name.strip("/")
        target = f"{raw_ns}/{clean}" if raw_ns else clean
        endpoint = f"/v1/dbs/{target}/import"
        effective_ms = timeout_ms if timeout_ms is not None else max(self._timeout_ms, 300_000.0)
        with open(path, "rb") as fh:
            size = os.fstat(fh.fileno()).st_size
            headers = {
                "Accept": "application/json",
                "Connection": "close",
                "Content-Type": "application/octet-stream",
                "Content-Length": str(size),
            }
            if self._token:
                headers["Authorization"] = f"Bearer {self._token}"
            conn = self._new_conn(self._effective_timeout_s(effective_ms))
            try:
                conn.request("POST", endpoint, body=fh, headers=headers)
                resp = conn.getresponse()
                data = resp.read()
            except socket.timeout as e:
                raise TimeoutError("Request timed out") from e
            except (OSError, _http.HTTPException) as e:
                raise ConnectionError(f"Upload to {endpoint} failed: {e}") from e
            finally:
                conn.close()
        if resp.status >= 400:
            _raise_api_error(resp.status, data)
        return json.loads(data) if data else {}

    def export_qm(
        self, name: str | None = None, *, timeout_ms: float | None = None
    ) -> str:
        """Exports a remote graph as a Quad Model (``.qm``) UTF-8 string."""
        target = (name if name is not None else self._database).strip("/")
        endpoint = f"/v1/dbs/{target}/export"
        if self._closed:
            raise DatabaseError("Database is closed")
        effective_ms = timeout_ms if timeout_ms is not None else max(self._timeout_ms, 300_000.0)
        conn = self._new_conn(self._effective_timeout_s(effective_ms))
        try:
            conn.request("GET", endpoint, headers=self._headers(None, None))
            resp = conn.getresponse()
            data = resp.read()
            if resp.status >= 400:
                _raise_api_error(resp.status, data)
            return data.decode("utf-8")
        except socket.timeout as e:
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            raise ConnectionError(f"Export from {endpoint} failed: {e}") from e
        finally:
            conn.close()

    def export_qm_file(
        self,
        path: str | os.PathLike[str],
        *,
        name: str | None = None,
        timeout_ms: float | None = None,
    ) -> int:
        """Streams a remote graph's ``.qm`` export directly to a local file, returning bytes written."""
        target = (name if name is not None else self._database).strip("/")
        endpoint = f"/v1/dbs/{target}/export"
        return self._download_to_file(endpoint, path, timeout_ms=timeout_ms)

    def _download_to_file(
        self,
        endpoint: str,
        path: str | os.PathLike[str],
        *,
        timeout_ms: float | None = None,
    ) -> int:
        if self._closed:
            raise DatabaseError("Database is closed")
        effective_ms = timeout_ms if timeout_ms is not None else max(self._timeout_ms, 300_000.0)
        conn = self._new_conn(self._effective_timeout_s(effective_ms))
        try:
            conn.request("GET", endpoint, headers=self._headers(None, None))
            resp = conn.getresponse()
            if resp.status >= 400:
                _raise_api_error(resp.status, resp.read())
            written = 0
            with open(path, "wb") as fh:
                while True:
                    chunk = resp.read(65536)
                    if not chunk:
                        break
                    fh.write(chunk)
                    written += len(chunk)
            return written
        except socket.timeout as e:
            raise TimeoutError("Request timed out") from e
        except (OSError, _http.HTTPException) as e:
            raise ConnectionError(f"Download from {endpoint} failed: {e}") from e
        finally:
            conn.close()

    def download_snapshot(self, name: str | None = None) -> bytes:
        """Downloads a consistent binary database file snapshot of the remote graph."""
        target = (name if name is not None else self._database).strip("/")
        path = f"/v1/dbs/{target}/snapshot"
        if self._closed:
            raise DatabaseError("Database is closed")
        conn = self._new_conn(self._effective_timeout_s(max(self._timeout_ms, 300_000.0)))
        try:
            conn.request("GET", path, headers=self._headers(None, None))
            resp = conn.getresponse()
            data = resp.read()
            if resp.status >= 400:
                _raise_api_error(resp.status, data)
            return data
        finally:
            conn.close()

    def download_snapshot_file(
        self,
        path: str | os.PathLike[str],
        *,
        name: str | None = None,
        timeout_ms: float | None = None,
    ) -> int:
        """Streams a consistent binary database file snapshot directly to a local file."""
        target = (name if name is not None else self._database).strip("/")
        return self._download_to_file(
            f"/v1/dbs/{target}/snapshot", path, timeout_ms=timeout_ms
        )

    def upload_snapshot(self, name: str, data: bytes) -> dict:
        """Restores a raw TucoDB database file (or legacy ``.tar``) snapshot into a new remote graph."""
        return self._request_json(
            "POST",
            f"/v1/dbs/{name.strip('/')}/snapshot",
            raw_body=data,
            content_type="application/octet-stream",
            timeout_ms=max(self._timeout_ms, 300_000.0),
        )

    def upload_snapshot_file(
        self,
        name: str,
        path: str | os.PathLike[str],
        *,
        timeout_ms: float | None = None,
    ) -> dict:
        """Streams a local TucoDB database file (or legacy ``.tar``) snapshot into a new remote graph."""
        if self._closed:
            raise DatabaseError("Database is closed")
        endpoint = f"/v1/dbs/{name.strip('/')}/snapshot"
        effective_ms = timeout_ms if timeout_ms is not None else max(self._timeout_ms, 300_000.0)
        with open(path, "rb") as fh:
            size = os.fstat(fh.fileno()).st_size
            headers = {
                "Accept": "application/json",
                "Connection": "close",
                "Content-Type": "application/octet-stream",
                "Content-Length": str(size),
            }
            if self._token:
                headers["Authorization"] = f"Bearer {self._token}"
            conn = self._new_conn(self._effective_timeout_s(effective_ms))
            try:
                conn.request("POST", endpoint, body=fh, headers=headers)
                resp = conn.getresponse()
                data = resp.read()
            except socket.timeout as e:
                raise TimeoutError("Request timed out") from e
            except (OSError, _http.HTTPException) as e:
                raise ConnectionError(f"Upload to {endpoint} failed: {e}") from e
            finally:
                conn.close()
        if resp.status >= 400:
            _raise_api_error(resp.status, data)
        return json.loads(data) if data else {}

    def list_tokens(self) -> list[dict]:
        return list(self._get("/v1/tokens").get("tokens", []))

    def mint_token(self, label: str, role: str, graphs: list[str] | None = None) -> dict:
        return self._request_json(
            "POST", "/v1/tokens", {"label": label, "role": role, "graphs": graphs or []}
        )

    def revoke_token(self, token_id: str) -> dict:
        return self._request_json("DELETE", f"/v1/tokens/{token_id}")

    # -- lifecycle --

    def close(self) -> None:
        self._closed = True

    @property
    def url(self) -> str:
        return self._url()

    @property
    def database(self) -> str:
        return self._database

    @property
    def read_only(self) -> bool:
        return self._read_only

    @property
    def is_closed(self) -> bool:
        return self._closed

    @property
    def protocol(self) -> str:
        return self._protocol

    @property
    def server_version(self) -> str:
        return self._server_version

    def __enter__(self) -> RemoteDatabase:
        if self._closed:
            raise DatabaseError("Database is closed")
        return self

    def __exit__(self, exc_type: Any, exc_value: Any, traceback: Any) -> None:
        self.close()

    def __repr__(self) -> str:
        return (
            f"RemoteDatabase(url={self._url()!r}, database={self._database!r}, "
            f"read_only={self._read_only}, closed={self._closed})"
        )


def _timeout_arg(timeout_ms: float | None, default_ms: float) -> int:
    ms = default_ms if timeout_ms is None else float(timeout_ms)
    return max(1, int(ms))


def connect(
    url: str,
    *,
    database: str = "default",
    namespace: str | None = None,
    auth_token: str | None = None,
    timeout_ms: float = _DEFAULT_TIMEOUT_MS,
    protocol: str = "json",
) -> RemoteDatabase:
    """Connect to a remote TucoDB server (remote counterpart of ``tucodb.open``).

    Pass ``protocol="ipc"`` to transport regular ``query()`` and ``query_stream()`` calls over
    TucoDB's columnar binary TIPC protocol instead of JSON/NDJSON.
    """
    return RemoteDatabase(
        url,
        database=database,
        namespace=namespace,
        auth_token=auth_token,
        timeout_ms=timeout_ms,
        protocol=protocol,
    )