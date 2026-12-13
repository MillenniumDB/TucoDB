#!/usr/bin/env python3
"""Example: creating a graph DB, CRUD mutations, ACID transactions, BM25 search, stats & explain.

Usage:
    python3 bindings/python/examples/crud_and_tx_example.py [optional_db_dir]
"""

from __future__ import annotations

import shutil
import sys
import tempfile
from pathlib import Path

import hupaludb


def run_demo(db_dir: Path) -> None:
    print(f"Creating embedded graph database at: {db_dir}")

    # 1. Create a brand-new empty graph database and insert nodes with $params + tensors
    with hupaludb.create(db_dir) as db:
        s1 = db.execute(
            "INSERT "
            '(N1 :Article {title: $t1, body: "Graph databases and vector search", emb: $e1}), '
            '(N2 :Article {title: $t2, body: "ACID transactions with rollback journals", emb: $e2})',
            {
                "t1": "Vector Graphs",
                "e1": hupaludb.tensor_f32([1.0, 0.0, 0.0, 0.0]),
                "t2": "Transactional Storage",
                "e2": hupaludb.tensor_f32([0.0, 1.0, 0.0, 0.0]),
            },
        )
        print("Initial insert:", s1)

        # 2. Multi-statement ACID transaction (auto-commits on clean exit)
        with db.write_tx() as tx:
            tx.execute(
                'INSERT (N3 :Author {name: "Ada Lovelace"}), '
                "(N3)-[:WROTE {year: 2025}]->(N1)"
            )
            tx.execute("MATCH (?a :Article {title: $t}) SET ?a.featured = true", {"t": "Vector Graphs"})

            # Read-your-own-writes inside the open transaction
            preview = tx.query("MATCH (?au :Author)-[:WROTE]->(?art) RETURN ?au.name, ?art.title")
            print("Inside uncommitted tx:", preview.to_dicts())

        # 3. Automatic rollback when an exception is raised inside `with db.write_tx()`
        try:
            with db.write_tx() as tx:
                tx.execute('INSERT (N_TEMP :Article {title: "Will Be Rolled Back"})')
                raise RuntimeError("Simulated application failure")
        except RuntimeError:
            pass

        # 4. Create a persistent BM25 search index via `execute()` and query it
        idx_summary = db.execute(
            'CREATE BM25 INDEX "articles_bm25" WITH { property: "body" }'
        )
        print("Index created:", idx_summary)

        bm25_hits = db.query(
            'CALL BM25_SEARCH("articles_bm25", "vector graph", 3) '
            "YIELD ?object, ?score "
            "RETURN ?object, ?object.title, ?score"
        )
        print("\nBM25 search hits:")
        print(bm25_hits)

        # 5. Inspect database statistics and run EXPLAIN ANALYZE
        print("\nDatabase stats:", db.stats())
        report = db.explain(
            "MATCH (?au :Author)-[:WROTE]->(?art :Article) "
            "WHERE ?art.featured == true "
            "RETURN ?au.name, ?art.title",
            analyze=True,
        )
        print(
            f"\nEXPLAIN ANALYZE: {report.result_rows} row(s) in {report.total_time_ms:.3f} ms"
        )
        print(report)

    # 6. Re-open with `open_or_create` to verify durability and rollback isolation
    with hupaludb.open_or_create(db_dir) as db:
        titles = [
            row["title"]
            for row in db.query("MATCH (?a :Article) ORDER BY ?a.title RETURN ?a.title AS ?title")
        ]
        print("Persisted articles after reopen:", titles)
        assert titles == ["Transactional Storage", "Vector Graphs"]


def main() -> None:
    if len(sys.argv) > 1:
        target = Path(sys.argv[1])
        run_demo(target)
    else:
        tmp_dir = Path(tempfile.mkdtemp(prefix="hupaludb_py_crud_"))
        try:
            run_demo(tmp_dir / "demo_graph")
        finally:
            shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
