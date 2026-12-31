from ._tucodb import (
    CancelToken,
    CorruptedDatabaseError,
    Database,
    DatabaseError,
    DatabaseLockedError,
    DatabaseStats,
    ExplainReport,
    ImportSummary,
    IncompatibleFormatError,
    MutationSummary,
    NeedsRecoveryError,
    ParameterError,
    ParseError,
    QueryCancelledError,
    QueryError,
    QueryResult,
    Row,
    RowStream,
    Tensor,
    Workspace,
    WriteTransaction,
    create,
    import_file,
    import_stdin,
    open,
    open_or_create,
)

# The embedded server is present when the extension is built with the (default-on) `server` feature.
try:
    from ._tucodb import Server, serve
except ImportError:  # pragma: no cover - built without the server feature
    Server = None
    serve = None


def ui(
    path_or_db=None,
    *,
    data_dir=None,
    host: str = "127.0.0.1",
    port: int = 7687,
    read_only: bool = False,
    create_if_missing: bool = False,
    buffer_pool_mb: int = 64,
    admin_token: str | None = None,
    allow_unauthenticated: bool = False,
    timeout_ms: int | None = None,
    max_timeout_ms: int | None = None,
    max_concurrent: int | None = None,
    max_upload_mb: int | None = None,
    cors_origins: list[str] | None = None,
    open_browser: bool = True,
    blocking: bool = True,
):
    """Launch TucoDB's embedded HTTP server with the Admin UI enabled at ``/ui/``.

    Pass either a single graph path / open :class:`Database` handle or ``data_dir`` for
    multi-graph + namespace management (including creating graphs from ``.qm``, ``.qm.bz2``,
    and ``.qm.gz`` files directly from the Admin UI).

    With ``blocking=True`` (default), prints the Admin UI URL, optionally opens it in the
    default browser, and blocks until ``Ctrl+C``. With ``blocking=False``, returns the running
    :class:`Server` instance (usable as a context manager).
    """
    import sys
    import time
    import webbrowser

    if Server is None:
        raise RuntimeError("This tucodb build lacks the embedded server ('server' feature)")

    srv = Server(
        path_or_db,
        host=host,
        port=port,
        read_only=read_only,
        create_if_missing=create_if_missing,
        buffer_pool_mb=buffer_pool_mb,
        admin_token=admin_token,
        allow_unauthenticated=allow_unauthenticated,
        timeout_ms=timeout_ms,
        max_timeout_ms=max_timeout_ms,
        max_concurrent=max_concurrent,
        max_upload_mb=max_upload_mb,
        cors_origins=cors_origins,
        data_dir=data_dir,
        ui=True,
    )
    ui_url = srv.ui_url or f"{srv.url}/ui/"
    print(f"TucoDB Admin UI listening on {ui_url}", file=sys.stderr)
    if open_browser:
        webbrowser.open(ui_url)
    if not blocking:
        return srv
    try:
        while True:
            time.sleep(0.2)
    except KeyboardInterrupt:
        pass
    finally:
        srv.stop()
    return None
from .client import (
    RemoteBatchTx,
    RemoteCancelToken,
    RemoteDatabase,
    RemoteDatabaseStats,
    RemoteExplainReport,
    RemoteMutationSummary,
    RemoteQueryResult,
    RemoteRow,
    RemoteRowStream,
    connect,
)
from .ipc import (
    IPC_MIME_TYPE,
    IPC_VERSION,
    ColumnarBatch,
    ColumnEncoding,
    ColumnView,
    IpcFrame,
    IpcResult,
    IpcStreamDecoder,
    decode_ipc_stream,
)

__version__ = "0.1.0"

__all__ = [
    "__version__",
    "CancelToken",
    "CorruptedDatabaseError",
    "Database",
    "DatabaseError",
    "DatabaseLockedError",
    "DatabaseStats",
    "ExplainReport",
    "ImportSummary",
    "IncompatibleFormatError",
    "MutationSummary",
    "NeedsRecoveryError",
    "ParameterError",
    "ParseError",
    "QueryCancelledError",
    "QueryError",
    "QueryResult",
    "Row",
    "RowStream",
    "Tensor",
    "Workspace",
    "WriteTransaction",
    "create",
    "import_file",
    "import_stdin",
    "open",
    "open_or_create",
    "Server",
    "serve",
    "ui",
    "connect",
    "RemoteBatchTx",
    "RemoteCancelToken",
    "RemoteDatabase",
    "RemoteDatabaseStats",
    "RemoteExplainReport",
    "RemoteMutationSummary",
    "RemoteQueryResult",
    "RemoteRow",
    "RemoteRowStream",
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
