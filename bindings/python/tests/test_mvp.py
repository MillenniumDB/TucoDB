from __future__ import annotations

import array
import subprocess
import uuid
from pathlib import Path

import pytest

import hupaludb

REPO_ROOT = Path(__file__).resolve().parents[3]


def _import_dataset(dataset_name: str, out_dir: Path) -> Path:
    qm_path = REPO_ROOT / "integration_tests" / dataset_name / "db.qm"
    assert qm_path.exists(), f"Missing dataset fixture: {qm_path}"

    hupaludb_bin = REPO_ROOT / "target" / "debug" / "hupaludb.exe"
    if not hupaludb_bin.exists():
        hupaludb_bin = REPO_ROOT / "target" / "debug" / "hupaludb"
    if not hupaludb_bin.exists():
        subprocess.run(
            ["cargo", "build", "--bin", "hupaludb"],
            cwd=REPO_ROOT,
            check=True,
        )
        hupaludb_bin = REPO_ROOT / "target" / "debug" / (
            "hupaludb.exe"
            if (REPO_ROOT / "target" / "debug" / "hupaludb.exe").exists()
            else "hupaludb"
        )

    db_dir = out_dir / dataset_name
    subprocess.run(
        [str(hupaludb_bin), "import", str(qm_path), str(db_dir)],
        cwd=REPO_ROOT,
        check=True,
    )
    return db_dir


@pytest.fixture(scope="module")
def tensors_db_path(tmp_path_factory: pytest.TempPathFactory) -> Path:
    return _import_dataset("tensors", tmp_path_factory.mktemp("graphs"))


@pytest.fixture(scope="module")
def node_names_db_path(tmp_path_factory: pytest.TempPathFactory) -> Path:
    return _import_dataset("node_names", tmp_path_factory.mktemp("graphs"))


def test_open_query_and_print(tensors_db_path: Path) -> None:
    with hupaludb.open(tensors_db_path, read_only=True) as db:
        assert not db.is_closed
        assert db.read_only is True

        res = db.query(
            "MATCH (?a :AcademicArticle) "
            "WHERE ?a.title == $title "
            "RETURN ?a, ?a.title"
            ,
            {"title": "Vector Graphs"},
        )

        assert res.columns == ["?a", "?a.title"]
        assert len(res) == 1

        row = res[0]
        assert row[0] == "art101811"
        assert row["a"] == "art101811"
        assert row["?a"] == "art101811"
        assert row["a.title"] == "Vector Graphs"

        node_name, title = row
        assert (node_name, title) == ("art101811", "Vector Graphs")
        assert row.to_dict() == {"a": "art101811", "a.title": "Vector Graphs"}
        assert res.to_dicts(strip_prefix=False) == [
            {"?a": "art101811", "?a.title": "Vector Graphs"}
        ]

        table = str(res)
        assert "art101811" in table
        assert "Vector Graphs" in table
        assert "(1 row)" in table

    assert db.is_closed
    with pytest.raises(hupaludb.DatabaseError):
        db.query("MATCH (?a :AcademicArticle) RETURN ?a")


def test_resolved_node_name_types(node_names_db_path: Path) -> None:
    with hupaludb.open(node_names_db_path, read_only=True) as db:
        res = db.query("MATCH (?n) RETURN ?n")
        values = [row[0] for row in res]

        assert any(isinstance(v, str) and not v.startswith("_n") for v in values)
        assert any(isinstance(v, str) and v.startswith("_n") for v in values)
        assert any(isinstance(v, uuid.UUID) for v in values)
        assert any(isinstance(v, bytes) for v in values)

        table = str(res)
        assert "0x" in table


def test_tensor_param_queries_and_roundtrip(tensors_db_path: Path) -> None:
    query = (
        "MATCH (?a :AcademicArticle) "
        "LET ?d = COSINE_DISTANCE($q, ?a.embedding) "
        "ORDER BY ?d "
        "RETURN ?a, ?a.title, ?d, ?a.embedding "
        "LIMIT $k"
    )

    # 1. Using hupaludb.tensor_f32
    q_tensor = hupaludb.tensor_f32([4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
    assert q_tensor.dtype == "f32"
    assert q_tensor.dim == 8
    assert len(q_tensor) == 8

    with hupaludb.open(tensors_db_path, read_only=True) as db:
        res = db.query(query, {"q": q_tensor, "k": 3})
        assert len(res) == 3
        # art15 has a zero-norm embedding -> NULL cosine distance, which sorts first in ASC.
        assert res[0]["a"] == "art15"
        assert res[0]["d"] is None
        assert res[1]["a"] == "art101811"
        assert res[1]["d"] == pytest.approx(0.0)
        assert res[2]["a"] == "art01"

        # Returned embedding is a Tensor implementing Python's buffer protocol
        emb = res[1]["a.embedding"]
        assert isinstance(emb, hupaludb.Tensor)
        assert emb.dtype == "f32"
        assert emb.to_list() == [4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]

        mv = memoryview(emb)
        assert mv.format == "f"
        assert mv.shape == (8,)
        assert list(mv) == [4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        mv.release()

        # Pass returned Tensor directly back into a follow-up query
        res_roundtrip = db.query(query, {"q": emb, "k": 3})
        assert [r["a"] for r in res_roundtrip] == ["art15", "art101811", "art01"]

        # 2. Using stdlib array.array('f') via buffer protocol
        arr_f32 = array.array("f", [4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
        res_arr = db.query(query, {"q": arr_f32, "k": 3})
        assert [r["a"] for r in res_arr] == ["art15", "art101811", "art01"]

        # 3. Using array.array('d') for f64 tensor properties (filter out articles without `metrics`)
        arr_f64 = array.array("d", [1.0, 2.0, 3.0, 4.0])
        res_f64 = db.query(
            "MATCH (?a :AcademicArticle) "
            "WHERE ?a.metrics IS NOT NULL "
            "LET ?d = EUCLIDEAN_DISTANCE($q, ?a.metrics) "
            "ORDER BY ?d "
            "RETURN ?a, ?d "
            "LIMIT 2",
            {"q": arr_f64},
        )
        assert res_f64[0]["d"] == pytest.approx(0.0)


def test_errors_and_validation(tensors_db_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        hupaludb.open(tensors_db_path / "does_not_exist.db")

    with pytest.raises(ValueError):
        hupaludb.tensor_f32([1.0])  # dim < 2

    with pytest.raises(ValueError):
        hupaludb.tensor_f32([1.0, float("nan")])

    with hupaludb.open(tensors_db_path, read_only=True) as db:
        with pytest.raises(hupaludb.ParseError):
            db.query("MATCH ??? INVALID")

        with pytest.raises(hupaludb.ParameterError):
            db.query("MATCH (?a :AcademicArticle) WHERE ?a.title == $missing RETURN ?a")


def test_import_file_and_stdin(tmp_path: Path) -> None:
    import sys

    qm_data = (
        'N1 :Person name:"Alice" age:30\n'
        'N2 :Person name:"Bob" age:45\n'
        "N_bad :Place name:UnquotedBad\n"
        "N1 -> N2 :Knows since:2024\n"
    )
    qm_path = tmp_path / "sample.qm"
    qm_path.write_text(qm_data, encoding="utf-8")

    # 1. Direct file import
    file_db = tmp_path / "from_file"
    summary = hupaludb.import_file(qm_path, file_db)
    assert summary.node_count == 3
    assert summary.edge_count == 1
    assert summary.parsing_errors == 1
    assert summary.error_messages[0].startswith("Line 3: ")
    assert summary.total_secs >= 0.0

    with hupaludb.open(file_db, read_only=True) as db:
        res = db.query(
            "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name AS ?a, ?b.name AS ?b"
        )
        assert res.to_dicts() == [{"a": "Alice", "b": "Bob"}]

    # 2. Streaming stdin import (both import_stdin and import_file("-", ...))
    for mode, script in [
        (
            "stdin",
            "import sys, hupaludb; s = hupaludb.import_stdin(sys.argv[1]); "
            "assert (s.node_count, s.edge_count, s.parsing_errors) == (3, 1, 1)",
        ),
        (
            "dash",
            "import sys, hupaludb; s = hupaludb.import_file('-', sys.argv[1]); "
            "assert (s.node_count, s.edge_count, s.parsing_errors) == (3, 1, 1)",
        ),
    ]:
        out_dir = tmp_path / f"from_{mode}"
        proc = subprocess.run(
            [sys.executable, "-c", script, str(out_dir)],
            input=qm_data.encode("utf-8"),
            capture_output=True,
            check=True,
        )
        assert b"Warning: line 3:" in proc.stderr
        with hupaludb.open(out_dir, read_only=True) as db:
            res = db.query(
                "MATCH (?a :Person)-[:Knows]->(?b :Person) RETURN ?a.name AS ?a, ?b.name AS ?b"
            )
            assert res.to_dicts() == [{"a": "Alice", "b": "Bob"}]
