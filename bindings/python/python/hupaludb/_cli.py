"""Console-script entrypoint (``hupaludb``) installed by the Python wheel.

Currently exposes ``hupaludb serve`` which launches the embedded Rust HTTP server (GIL-free).
"""

from __future__ import annotations

import argparse
import sys


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="hupaludb",
        description="HupaluDB — embedded property graph database with MQL",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    serve = sub.add_parser("serve", help="Run the HupaluDB HTTP/JSON server")
    serve.add_argument("path", nargs="?", help="Graph folder to serve (single-graph mode)")
    serve.add_argument("--data-dir", help="Run in multi-graph mode backed by this directory")
    serve.add_argument("--host", default="127.0.0.1", help="Bind address (default: 127.0.0.1)")
    serve.add_argument("--port", type=int, default=7687, help="Bind port (default: 7687, 0 = ephemeral)")
    serve.add_argument("--read-only", action="store_true", help="Open database(s) read-only")
    serve.add_argument(
        "--create-if-missing", action="store_true", help="Create the graph folder if missing (single mode)"
    )
    serve.add_argument("--buffer-pool-mb", type=int, default=64, help="Page buffer pool size in MB")
    serve.add_argument("--admin-token", help="Bootstrap admin bearer token (or env HUPALUDB_ADMIN_TOKEN)")
    serve.add_argument(
        "--allow-unauthenticated", action="store_true", help="Allow non-loopback bind without auth"
    )
    serve.add_argument("--timeout-ms", type=int, help="Default query timeout in ms")
    serve.add_argument("--max-timeout-ms", type=int, help="Maximum query timeout in ms")
    serve.add_argument("--max-concurrent", type=int, help="Maximum concurrent query/mutation workers")
    serve.add_argument(
        "--cors-origin", action="append", dest="cors_origins", help="Allowed CORS origin (repeatable)"
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command == "serve":
        import os

        import hupaludb

        if hupaludb.serve is None:
            print(
                "error: this hupaludb build lacks the embedded server (rebuild with the 'server' feature)",
                file=sys.stderr,
            )
            return 1
        if args.path and args.data_dir:
            parser.error("pass either a path or --data-dir, not both")
        if not args.path and not args.data_dir:
            parser.error("specify a graph folder path or --data-dir")

        admin_token = args.admin_token or os.environ.get("HUPALUDB_ADMIN_TOKEN") or None
        try:
            hupaludb.serve(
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
                cors_origins=args.cors_origins,
                data_dir=args.data_dir,
            )
        except KeyboardInterrupt:
            return 130
        return 0

    parser.error(f"unknown command {args.command!r}")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())