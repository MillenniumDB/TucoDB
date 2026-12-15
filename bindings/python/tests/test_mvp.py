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

    # 1. Using hupaludb.Tensor
    q_tensor = hupaludb.Tensor([4.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
    assert q_tensor.dtype == "FLOAT32"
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
        assert emb.dtype == "FLOAT32"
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


def test_tensor_constructor() -> None:
    Tensor = hupaludb.Tensor
    t = Tensor([1, 0.1])
    assert (t.dtype, t.dim) == ("FLOAT32", 2)
    assert t.to_list() == [1.0, pytest.approx(0.1)]
    for name in ["FLOAT64", "f64", "Double"]:
        d = Tensor((x for x in [1, 0.1]), name)
        assert d.dtype == "FLOAT64"
        assert d.to_list() == [1.0, 0.1]
    assert Tensor([1, 0.1], dtype="F32") == t
    assert t != d

    # Arrays keep their datatype.
    for code, dtype in [("f", "FLOAT32"), ("d", "FLOAT64")]:
        arr = array.array(code, [1.0, 2.0])
        assert Tensor(arr).dtype == dtype
        assert Tensor(memoryview(arr), dtype) == Tensor(Tensor(arr))
    with pytest.raises(ValueError, match="already FLOAT64"):
        Tensor(array.array("d", [1.0, 2.0]), "FLOAT32")

    for values, error, message in [
        ([1.0], ValueError, "dimension"),
        ([1.0, float("nan")], ValueError, "not finite"),
        ([1.0, 1e39], ValueError, "not finite"),
        ([1.0, "x"], TypeError, None),
        ([[1.0, 2.0]], TypeError, None),
        (5, TypeError, None),
        (b"abcd", TypeError, "bytes"),
        (array.array("i", [1, 2]), TypeError, "float32/float64"),
    ]:
        with pytest.raises(error, match=message):
            Tensor(values)
    with pytest.raises(ValueError, match="expected one of: FLOAT32, F32, FLOAT64, F64, DOUBLE"):
        Tensor([1.0, 2.0], "FLOAT")


def test_tensor_text() -> None:
    assert str(hupaludb.Tensor([1, 0.5])) == "tensor([1.0, 0.5], FLOAT32)"
    assert repr(hupaludb.Tensor([1, 0.5], "F64")) == "Tensor([1.0, 0.5], FLOAT64)"
    long = hupaludb.Tensor([0.5] * 768)
    assert repr(long) == "Tensor([0.5, 0.5, 0.5, ...], FLOAT32) (768 values)"
    assert str(long).count("0.5") == 768


def test_tensor_numpy(tensors_db_path: Path) -> None:
    np = pytest.importorskip("numpy")

    class TorchLike:
        """Like a PyTorch tensor: no buffer protocol, but `__array__`."""

        def __init__(self, values: object) -> None:
            self.values = values

        def __array__(self) -> object:
            return self.values

    for dtype, name in [("float32", "FLOAT32"), ("float64", "FLOAT64")]:
        arr = np.linspace(-1, 1, 768, dtype=dtype)
        for source in [arr, np.stack([arr, arr], axis=1)[:, 0], TorchLike(arr)]:
            t = hupaludb.Tensor(source)
            assert t.dtype == name
            back = t.to_numpy()
            assert back.dtype == dtype
            assert np.array_equal(back, arr)
            assert not back.flags.writeable

    with hupaludb.open(tensors_db_path, read_only=True) as db:
        query = "MATCH (?a :AcademicArticle {name: $q}) RETURN ?a"
        for bad in [np.arange(3), np.ones(3, "float16"), TorchLike(np.arange(3))]:
            with pytest.raises(TypeError, match="convert it to float32 or float64"):
                hupaludb.Tensor(bad)
            with pytest.raises(TypeError, match="convert it to float32 or float64"):
                db.query(query, {"q": bad})
        with pytest.raises(ValueError, match="1D array, got 2D"):
            hupaludb.Tensor(np.ones((2, 2)))

        res = db.query("RETURN $q AS ?q", {"q": TorchLike(np.ones(3))})
        assert res[0]["q"] == hupaludb.Tensor([1, 1, 1], "FLOAT64")
        assert "tensor([1.0, 1.0, 1.0], FLOAT64)" in str(res)


def test_errors_and_validation(tensors_db_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        hupaludb.open(tensors_db_path / "does_not_exist.db")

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
