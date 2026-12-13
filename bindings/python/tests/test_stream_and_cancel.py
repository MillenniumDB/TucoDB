from __future__ import annotations

from pathlib import Path

import pytest

import hupaludb


@pytest.fixture(scope="module")
def items_db_path(tmp_path_factory: pytest.TempPathFactory) -> Path:
    root = tmp_path_factory.mktemp("stream_graph")
    qm = root / "items.qm"
    qm.write_text(
        "".join(f'N{i} :Item idx:{i} name:"item_{i:04d}"\n' for i in range(600)),
        encoding="utf-8",
    )
    db_dir = root / "db"
    hupaludb.import_file(qm, db_dir)
    return db_dir


def test_row_stream_lazy_iteration_fetch_many_and_to_result(items_db_path: Path) -> None:
    with hupaludb.open(items_db_path, read_only=True, buffer_pool_mb=8) as db:
        # 1. Lazy single-row iteration with early stop & context manager cleanup
        with db.query_stream(
            "MATCH (?i :Item) WHERE ?i.idx >= $min RETURN ?i.idx AS ?idx, ?i.name AS ?name",
            {"min": 100},
        ) as stream:
            assert stream.columns == ["?idx", "?name"]
            assert not stream.is_closed

            first_three = []
            for row in stream:
                first_three.append(row["idx"])
                if len(first_three) == 3:
                    break
            assert len(first_three) == 3
            assert all(x >= 100 for x in first_three)

        assert stream.is_closed
        assert stream.fetch_many(10) == []

        # 2. Batched fetch_many() followed by to_result() for remaining rows
        with db.query_stream("MATCH (?i :Item) RETURN ?i.idx AS ?idx") as stream:
            b1 = stream.fetch_many(120)
            b2 = stream.fetch_many(130)
            assert len(b1) == 120
            assert len(b2) == 130

            rest = stream.to_result()
            assert len(rest) == 600 - 250
            assert stream.is_closed

        with pytest.raises(ValueError):
            with db.query_stream("MATCH (?i :Item) RETURN ?i") as stream:
                stream.fetch_many(0)


def test_cancel_token_and_stream_cancel(items_db_path: Path) -> None:
    with hupaludb.open(items_db_path, read_only=True, buffer_pool_mb=8) as db:
        # 1. Pre-cancelled token immediately cancels query() and query_stream()
        tok = hupaludb.CancelToken()
        assert not tok.is_cancelled
        tok.cancel()
        assert tok.is_cancelled

        with pytest.raises(hupaludb.QueryCancelledError):
            db.query("MATCH (?i :Item) RETURN ?i", cancel_token=tok)

        with pytest.raises(hupaludb.QueryCancelledError):
            with db.query_stream("MATCH (?i :Item) RETURN ?i", cancel_token=tok) as stream:
                next(stream)

        # 2. Mid-stream cancellation via stream.cancel_token / stream.cancel()
        with db.query_stream("MATCH (?i :Item) RETURN ?i.idx") as stream:
            seen = 0
            with pytest.raises(hupaludb.QueryCancelledError):
                for _ in stream:
                    seen += 1
                    if seen == 15:
                        stream.cancel()
            assert seen == 15
            assert stream.cancel_token.is_cancelled


def test_timeout_ms_on_query_stream_and_execute(tmp_path: Path) -> None:
    db_dir = tmp_path / "timeout_db"
    with hupaludb.create(db_dir, buffer_pool_mb=8) as db:
        db.execute('INSERT (N1 :Item {name: "One"}), (N2 :Item {name: "Two"})')

        # Invalid timeout_ms rejected cleanly
        with pytest.raises(ValueError):
            db.query("MATCH (?n) RETURN ?n", timeout_ms=-5.0)
        with pytest.raises(ValueError):
            db.query("MATCH (?n) RETURN ?n", timeout_ms=float("nan"))

        # timeout_ms=0 triggers TimeoutError immediately across query, query_stream, and execute
        with pytest.raises(TimeoutError):
            db.query("MATCH (?n) RETURN ?n", timeout_ms=0.0)

        with pytest.raises(TimeoutError):
            with db.query_stream("MATCH (?n) RETURN ?n", timeout_ms=0.0) as stream:
                list(stream)

        with pytest.raises(TimeoutError):
            db.execute('INSERT (N3 :Item {name: "Three"})', timeout_ms=0.0)

        # Cancelled execute must not have persisted N3
        res = db.query("MATCH (?n :Item) RETURN ?n", timeout_ms=5000.0)
        assert len(res) == 2
