#!/usr/bin/env python3
"""Example: lazy RowStream iteration, batched fetch_many, CancelToken, and timeout_ms in Python.

Usage:
    python3 bindings/python/examples/streaming_and_cancel_example.py
"""

from __future__ import annotations

import shutil
import tempfile
from pathlib import Path

import hupaludb


def main() -> None:
    tmp_dir = Path(tempfile.mkdtemp(prefix="hupaludb_py_stream_"))
    try:
        # Build a 1,000-node graph via streaming import
        qm_file = tmp_dir / "items.qm"
        qm_file.write_text(
            "".join(f'N{i} :Item idx:{i} label:"item_{i:04d}"\n' for i in range(1000)),
            encoding="utf-8",
        )
        db_dir = tmp_dir / "items_db"
        hupaludb.import_file(qm_file, db_dir)

        with hupaludb.open(db_dir, read_only=True) as db:
            # 1. Lazy streaming with early stop (never materializes all 1,000 rows)
            first_five = []
            with db.query_stream(
                "MATCH (?i :Item) RETURN ?i.idx AS ?idx, ?i.label AS ?label"
            ) as stream:
                for row in stream:
                    first_five.append(row.to_dict())
                    if len(first_five) == 5:
                        break
            print("First 5 streamed rows:", first_five)

            # 2. High-throughput batched streaming with fetch_many()
            total = 0
            batches = 0
            with db.query_stream("MATCH (?i :Item) RETURN ?i.idx") as stream:
                while batch := stream.fetch_many(250):
                    batches += 1
                    total += len(batch)
            print(f"Streamed {total} rows across {batches} batches")

            # 3. Cooperative cancellation with CancelToken
            tok = hupaludb.CancelToken()
            try:
                with db.query_stream("MATCH (?i :Item) RETURN ?i", cancel_token=tok) as stream:
                    seen = 0
                    for _ in stream:
                        seen += 1
                        if seen == 10:
                            tok.cancel()
            except hupaludb.QueryCancelledError:
                print(f"Cancelled cleanly via CancelToken after {seen} rows")

            # 4. Deadline enforcement with timeout_ms
            try:
                db.query("MATCH (?i :Item) RETURN ?i", timeout_ms=0)
            except TimeoutError:
                print("Timed out cleanly via timeout_ms=0 (raised TimeoutError)")
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
