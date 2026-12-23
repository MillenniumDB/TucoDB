#!/usr/bin/env python3
"""Example: bulk-importing a Quad Model (.qm, .qm.bz2, or .qm.gz) graph from a file or stdin in Python.

Usage:
    # From a .qm, .qm.bz2, or .qm.gz file (decompressed automatically):
    python3 bindings/python/examples/import_example.py integration_tests/family/db.qm /tmp/family_py
    python3 bindings/python/examples/import_example.py data/graph.qm.bz2 /tmp/graph_py

    # Streaming from stdin (plain, .bz2, or .gz):
    cat data/graph.qm.gz | python3 bindings/python/examples/import_example.py - /tmp/graph_py
    cat data/graph.qm.gz | python3 bindings/python/examples/import_example.py /tmp/graph_py
"""

from __future__ import annotations

import sys

import tucodb


def main() -> None:
    args = sys.argv[1:]
    if len(args) == 2:
        input_path, output_dir = args
        if input_path == "-":
            summary = tucodb.import_stdin(output_dir)
        else:
            summary = tucodb.import_file(input_path, output_dir)
    elif len(args) == 1 and not sys.stdin.isatty():
        output_dir = args[0]
        summary = tucodb.import_stdin(output_dir)
    else:
        print(
            "Usage:\n"
            "  python3 import_example.py <input.qm[.bz2|.gz]|-> <output_dir>\n"
            "  cat graph.qm.gz | python3 import_example.py <output_dir>",
            file=sys.stderr,
        )
        sys.exit(1)

    print(
        f"Imported {summary.node_count} nodes and {summary.edge_count} edges "
        f"({summary.total_pages} pages, {summary.parsing_errors} warnings) "
        f"in {summary.total_secs:.3f}s"
    )

    with tucodb.open(output_dir, read_only=True) as db:
        res = db.query("MATCH (?n) RETURN ?n LIMIT 5")
        print(res)


if __name__ == "__main__":
    main()
