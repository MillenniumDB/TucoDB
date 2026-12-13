from __future__ import annotations

from pathlib import Path

import pytest

import hupaludb


def test_create_open_or_create_execute_and_stats(tmp_path: Path) -> None:
    db_dir = tmp_path / "app_graph"

    with hupaludb.create(db_dir, buffer_pool_mb=8) as db:
        assert not db.read_only
        assert not db.is_closed
        initial = db.stats()
        assert initial.node_count == 0
        assert initial.edge_count == 0

        s_ins = db.execute(
            "INSERT (N1 :Person {name: $n1, age: $a1, emb: $e1}), "
            "(N2 :Person {name: $n2, age: $a2}), "
            "(N1)-[:KNOWS {since: 2024}]->(N2)",
            {
                "n1": "Alice",
                "a1": 30,
                "e1": hupaludb.tensor_f32([1.0, 0.0, 0.0, 0.0]),
                "n2": "Bob",
                "a2": 25,
            },
        )
        assert s_ins.nodes_created == 2
        assert s_ins.edges_created == 1
        assert s_ins.labels_added == 2
        assert s_ins.properties_set >= 5
        assert not s_ins.is_empty
        assert "nodes_created=2" in str(s_ins)

        s_set = db.execute(
            "MATCH (?p :Person {name: $name}) SET ?p.age = $age",
            {"name": "Alice", "age": 31},
        )
        assert s_set.properties_set == 1

        s_rem = db.execute("MATCH (?p :Person {name: \"Bob\"}) REMOVE ?p.age")
        assert s_rem.properties_removed == 1

        stats = db.stats()
        assert stats.node_count == 2
        assert stats.edge_count == 1
        assert stats.page_count > 0
        assert "nodes=2" in repr(stats)

        db.flush()

    # Creating again over an existing non-empty database must fail
    with pytest.raises(OSError):
        hupaludb.create(db_dir)

    # open_or_create reopens the existing database cleanly
    with hupaludb.open_or_create(db_dir, buffer_pool_mb=8) as db:
        rows = db.query(
            "MATCH (?a :Person)-[:KNOWS]->(?b :Person) "
            "RETURN ?a.name AS ?from, ?a.age AS ?age, ?b.name AS ?to, ?b.age AS ?b_age"
        ).to_dicts()
        assert rows == [{"from": "Alice", "age": 31, "to": "Bob", "b_age": None}]

        # DETACH DELETE via execute()
        s_del = db.execute('MATCH (?p :Person {name: "Bob"}) DETACH DELETE ?p')
        assert s_del.nodes_deleted == 1
        assert s_del.edges_deleted == 1
        assert db.stats().node_count == 1
        assert db.stats().edge_count == 0


def test_write_tx_commit_rollback_and_reentrancy(tmp_path: Path) -> None:
    db_dir = tmp_path / "tx_graph"

    with hupaludb.open_or_create(db_dir, buffer_pool_mb=8) as db:
        # 1. Context manager auto-commits on clean exit
        with db.write_tx() as tx:
            assert tx.is_active
            tx.execute('INSERT (N1 :Item {name: "Alpha"})')
            tx.execute('INSERT (N2 :Item {name: "Beta"}), (N1)-[:LINK]->(N2)')

            # Read-your-own-writes inside the open transaction
            inside = tx.query("MATCH (?i :Item) ORDER BY ?i.name RETURN ?i.name AS ?name")
            assert [r["name"] for r in inside] == ["Alpha", "Beta"]

            # Same-thread db.query/execute must raise instead of deadlocking
            with pytest.raises(hupaludb.QueryError):
                db.query("MATCH (?i :Item) RETURN ?i")
            with pytest.raises(hupaludb.QueryError):
                db.execute('INSERT (N_BAD :Item {name: "Bad"})')

        assert not tx.is_active
        with pytest.raises(hupaludb.DatabaseError):
            tx.execute('INSERT (N3 :Item {name: "AfterCommit"})')

        # 2. Context manager rolls back automatically when an exception is raised
        with pytest.raises(RuntimeError, match="boom"):
            with db.write_tx() as tx:
                tx.execute('INSERT (N_GHOST :Item {name: "Ghost"})')
                assert len(tx.query("MATCH (?i :Item) RETURN ?i")) == 3
                raise RuntimeError("boom")

        assert len(db.query("MATCH (?i :Item) RETURN ?i")) == 2

        # 3. Manual rollback & commit
        tx_manual = db.write_tx()
        tx_manual.execute('INSERT (N_TEMP :Item {name: "Temp"})')
        tx_manual.rollback()
        assert not tx_manual.is_active
        assert len(db.query("MATCH (?i :Item) RETURN ?i")) == 2

        tx_commit = db.write_tx()
        tx_commit.execute('INSERT (N3 :Item {name: "Gamma"})')
        tx_commit.commit()
        assert len(db.query("MATCH (?i :Item) RETURN ?i")) == 3


def test_readonly_rejects_mutations_and_supports_explain(tmp_path: Path) -> None:
    db_dir = tmp_path / "ro_graph"

    with hupaludb.create(db_dir, buffer_pool_mb=8) as db:
        db.execute(
            'INSERT (D1 :Doc {body: "rust graph database engine"}), '
            '(D2 :Doc {body: "python bindings for vector search"})'
        )
        s_idx = db.execute('CREATE BM25 INDEX "docs_bm25" WITH { property: "body" }')
        assert s_idx.indexes_created == 1
        assert db.stats().secondary_index_count == 1

    with hupaludb.open(db_dir, read_only=True, buffer_pool_mb=8) as ro:
        with pytest.raises(PermissionError):
            ro.execute('INSERT (D3 :Doc {body: "forbidden"})')
        with pytest.raises(PermissionError):
            ro.write_tx()

        hits = ro.query(
            'CALL BM25_SEARCH("docs_bm25", "graph engine", 2) '
            "YIELD ?object, ?score RETURN ?object, ?score"
        )
        assert len(hits) == 1
        assert hits[0]["object"] == "D1"

        plan = ro.explain("MATCH (?d :Doc) WHERE ?d.body == $b RETURN ?d", {"b": "rust graph database engine"})
        assert plan.analyze is False
        assert plan.execution_time_ms is None
        assert plan.result_rows is None
        assert "Logical Plan" in str(plan)
        assert "Physical Plan" in plan.text

        analyzed = ro.explain(
            "MATCH (?d :Doc) RETURN ?d",
            analyze=True,
        )
        assert analyzed.analyze is True
        assert analyzed.execution_time_ms is not None
        assert analyzed.result_rows == 2
        assert analyzed.total_time_ms >= 0.0

    with hupaludb.open(db_dir, buffer_pool_mb=8) as rw:
        s_drop = rw.execute('DROP BM25 INDEX "docs_bm25"')
        assert s_drop.indexes_dropped == 1
        assert rw.stats().secondary_index_count == 0
