"""Console-script entrypoint (``tucodb``) installed by the Python wheel.

Exposes ``tucodb serve`` and ``tucodb ui``, launching the embedded Rust HTTP server (GIL-free).
"""

from __future__ import annotations

import argparse
import os
import sys


def _add_common_server_args(p: argparse.ArgumentParser, *, default_port: int) -> None:
    p.add_argument("path", nargs="?", help="Database file to serve (single-graph mode)")
    p.add_argument("--data-dir", help="Run in multi-graph mode backed by this directory")
    p.add_argument("--host", default="127.0.0.1", help="Bind address (default: 127.0.0.1)")
    p.add_argument(
        "--port",
        type=int,
        default=default_port,
        help=f"Bind port (default: {default_port}, 0 = ephemeral)",
    )
    p.add_argument("--read-only", action="store_true", help="Open database(s) read-only")
    p.add_argument(
        "--create-if-missing",
        action="store_true",
        help="Create the database file if missing (single mode)",
    )
    p.add_argument("--buffer-pool-mb", type=int, default=64, help="Page buffer pool size in MB")
    p.add_argument(
        "--admin-token", help="Bootstrap admin bearer token (or env TUCODB_ADMIN_TOKEN)"
    )
    p.add_argument(
        "--allow-unauthenticated",
        action="store_true",
        help="Allow non-loopback bind without auth",
    )
    p.add_argument("--timeout-ms", type=int, help="Default query timeout in ms")
    p.add_argument("--max-timeout-ms", type=int, help="Maximum query timeout in ms")
    p.add_argument("--max-concurrent", type=int, help="Maximum concurrent query/mutation workers")
    p.add_argument(
        "--max-upload-mb",
        type=int,
        help="Maximum upload size in MB for .qm/snapshot imports (default: 1024, 0 = unlimited)",
    )
    p.add_argument(
        "--cors-origin",
        action="append",
        dest="cors_origins",
        help="Allowed CORS origin (repeatable)",
    )


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="tucodb",
        description="TucoDB — embedded property graph database with MQL",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    serve = sub.add_parser("serve", help="Run the TucoDB HTTP/JSON server")
    _add_common_server_args(serve, default_port=7687)
    serve.add_argument("--ui", action="store_true", help="Serve the embedded Admin UI at /ui/")
    serve.add_argument(
        "--open-browser",
        action="store_true",
        help="Open the Admin UI in the default browser (implies --ui)",
    )

    ui_cmd = sub.add_parser("ui", help="Launch the TucoDB server with Admin UI and open browser")
    _add_common_server_args(ui_cmd, default_port=7687)
    ui_cmd.add_argument(
        "--no-browser", action="store_true", help="Do not automatically open the browser"
    )

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command in ("serve", "ui"):
        import tucodb

        if tucodb.serve is None or tucodb.Server is None:
            print(
                "error: this tucodb build lacks the embedded server (rebuild with the 'server' feature)",
                file=sys.stderr,
            )
            return 1
        if args.path and args.data_dir:
            parser.error("pass either a path or --data-dir, not both")
        if not args.path and not args.data_dir:
            parser.error("specify a database file path or --data-dir")

        admin_token = args.admin_token or os.environ.get("TUCODB_ADMIN_TOKEN") or None
        is_ui_cmd = args.command == "ui"
        enable_ui = is_ui_cmd or bool(args.ui or args.open_browser)
        open_browser = (not args.no_browser) if is_ui_cmd else bool(args.open_browser)

        try:
            if open_browser:
                tucodb.ui(
                    args.path,
                    data_dir=args.data_dir,
                    host=args.host,
                    port=args.port,
                    read_only=args.read_only,
                    create_if_missing=args.create_if_missing,
                    buffer_pool_mb=args.buffer_pool_mb,
                    admin_token=admin_token,
                    allow_unauthenticated=args.allow_unauthenticated,
                    timeout_ms=args.timeout_ms,
                    max_timeout_ms=args.max_timeout_ms,
                    max_concurrent=args.max_concurrent,
                    max_upload_mb=args.max_upload_mb,
                    cors_origins=args.cors_origins,
                    open_browser=True,
                )
            else:
                tucodb.serve(
                    args.path,
                    host=args.host,
                    port=args.port,
                    read_only=args.read_only,
                    create_if_missing=args.create_if_missing,
                    buffer_pool_mb=args.buffer_pool_mb,
                    admin_token=admin_token,
                    allow_unauthenticated=args.allow_unauthenticated,
                    timeout_ms=args.timeout_ms,
                    max_timeout_ms=args.max_timeout_ms,
                    max_concurrent=args.max_concurrent,
                    max_upload_mb=args.max_upload_mb,
                    cors_origins=args.cors_origins,
                    data_dir=args.data_dir,
                    ui=enable_ui,
                )
        except KeyboardInterrupt:
            return 130
        return 0

    parser.error(f"unknown command {args.command!r}")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
