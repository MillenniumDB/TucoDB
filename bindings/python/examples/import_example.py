#!/usr/bin/env python3
"""Example: bulk-importing a Quad Model (.qm) graph from a file or stdin in Python.

Usage:
    # From a .qm file:
    python3 bindings/python/examples/import_example.py integration_tests/family/db.qm /tmp/family_py

    # Streaming from stdin (e.g. compressed file):
    bzcat data/graph.qm.bz2 | python3 bindings/python/examples/import_example.py - /tmp/graph_py
    bzcat data/graph.qm.bz2 | python3 bindings/python/examples/import_example.py /tmp/graph_py
"""

from __future__ import annotations

import sys

import hupaludb


def main() -> None:
    args = sys.argv[1:]
    if len(args) == 2:
        input_path, output_dir = args
        if input_path == "-":
            summary = hupaludb.import_stdin(output_dir)
        else:
            summary = hupaludb.import_file(input_path, output_dir)
    elif len(args) == 1 and not sys.stdin.isatty():
        output_dir = args[0]
        summary = hupaludb.import_stdin(output_dir)
    else:
        print(
            "Usage:\n"
            "  python3 import_example.py <input.qm|-> <output_dir>\n"
            "  bzcat graph.qm.bz2 | python3 import_example.py <output_dir>",
            file=sys.stderr,
        )
        sys.exit(1)

    print(
        f"Imported {summary.node_count} nodes and {summary.edge_count} edges "
        f"({summary.total_pages} pages, {summary.parsing_errors} warnings) "
        f"in {summary.total_secs:.3f}s"
    )

    with hupaludb.open(output_dir, read_only=True) as db:
        res = db.query("MATCH (?n) RETURN ?n LIMIT 5")
        print(res)


if __name__ == "__main__":
    main()
