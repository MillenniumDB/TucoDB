"""End-to-end tests for the stdlib-only remote client (``hupaludb.connect``).

Runs the same scenarios against a live ``hupaludb-server`` and the embedded engine and asserts
identical results, plus admin/token/snapshot helpers, error mapping, streaming cancellation, and
conformance to the shared golden wire fixture.
"""

from __future__ import annotations

import datetime
import decimal
import math
import subprocess
import time
import uuid
from pathlib import Path

import pytest

import hupaludb
from hupaludb import client as client_mod

REPO_ROOT = Path(__file__).resolve().parents[3]

QM = """\
N1 :Person name:"Ada" age:36 price:decimal("123.45") born:date("1815-12-10") big:9007199254740999 emb:tensor([1.0, 0.5, -0.25]) emb64:tensor([2.0, 4.0], FLOAT64)
N2 :Person name:"Alan" age:41 price:decimal("19.99") born:date("1912-06-23") big:42 emb:tensor([0.0, 1.0, 0.0])
0xCAFE :HexNode tag:"hex"
123e4567-e89b-12d3-a456-426614174000 :UuidNode tag:"uuid"
_n7 :UintNode tag:"uint"
N1 -> N2 :KNOWS since:2020
N1 -> 0xCAFE :LINK
N2 -> 123e4567-e89b-12d3-a456-426614174000 :LINK
"""

ADMIN_TOKEN = "test-admin-token"


def _server_bin() -> Path:
    name = "hupaludb-server.exe" if Path("target/debug/hupaludb-server.exe").exists() else "hupaludb-server"
    binary = REPO_ROOT / "target" / "debug" / name
    if not binary.exists():
        subprocess.run(["cargo", "build", "--bin", "hupaludb-server"], cwd=REPO_ROOT, check=True)
    return binary


def _import_qm(qm_text: str, out_dir: Path) -> Path:
    qm_file = out_dir.parent / f"{out_dir.name}.qm"
    qm_file.write_text(qm_text, encoding="utf-8")
    hupaludb.import_file(qm_file, out_dir)
    return out_dir


@pytest.fixture(scope="module")
def server(tmp_path_factory: pytest.TempPathFactory):
    data_dir = tmp_path_factory.mktemp("server_data")
    proc = subprocess.Popen(
        [str(_server_bin()), "--data-dir", str(data_dir), "--port", "0", "--admin-token", ADMIN_TOKEN],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    line = proc.stdout.readline()
    url = next((tok for tok in line.split() if tok.startswith("http://")), None)
    if url is None:
        proc.kill()
        raise RuntimeError(f"Could not parse server URL from banner: {line!r}")
    yield url
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()


@pytest.fixture(scope="module")
def admin(server: str) -> hupaludb.RemoteDatabase:
    with hupaludb.connect(server, auth_token=ADMIN_TOKEN) as db:
        yield db


@pytest.fixture(scope="module")
def graph(admin: hupaludb.RemoteDatabase, tmp_path_factory: pytest.TempPathFactory) -> str:
    name = "g"
    admin.import_qm(name, QM.encode("utf-8"))
    return name


@pytest.fixture(scope="module")
def remote(server: str, graph: str) -> hupaludb.RemoteDatabase:
    with hupaludb.connect(server, database=graph, auth_token=ADMIN_TOKEN) as db:
        yield db


@pytest.fixture(scope="module")
def embedded_path(tmp_path_factory: pytest.TempPathFactory) -> Path:
    return _import_qm(QM, tmp_path_factory.mktemp("embedded") / "db")


def _sorted_dicts(result, key: str) -> list[dict]:
    return sorted(result.to_dicts(), key=lambda d: str(d[key]))


# --- Conformance to the shared golden wire fixture ---


def test_golden_fixture_decode() -> None:
    import json

    fixture = REPO_ROOT / "server" / "tests" / "fixtures" / "wire_values.json"
    cases = json.loads(fixture.read_text())
    expected = {
        "null": None,
        "bool_true": True,
        "string": "hello",
        "int_small": 42,
        "int_big": 9007199254740999,
        "int_big_neg": -9007199254740999,
        "double": 3.14,
        "decimal": decimal.Decimal("123.45"),
        "date": datetime.date(1815, 12, 10),
        "datetime": datetime.datetime(2026, 1, 1, 0, 0),
        "time": datetime.time(8, 5, 9),
        "node_string": "N1",
        "node_uint64": "_n42",
        "node_hex": bytes.fromhex("CAFE"),
        "node_uuid": uuid.UUID("00112233-4455-6677-8899-aabbccddeeff"),
        "edge": "_e5",
        "label": "Person",
        "key": "age",
        "dict": {"a": 1, "b": "x"},
        "dict_with_t": {"$t": "literal", "ok": True},
        "path": "(N1)-[:KNOWS]->(N2)",
    }
    for case in cases:
        name = case["name"]
        got = client_mod._decode_value(case["typed"])
        if name == "double_nan":
            assert math.isnan(got)
        elif name == "double_inf":
            assert got == math.inf
        elif name == "double_neg_inf":
            assert got == -math.inf
        elif name == "datetime_tz":
            assert got == datetime.datetime(
                2026, 1, 1, 12, 30, 0, 500000, tzinfo=datetime.timezone(datetime.timedelta(hours=2))
            )
        elif name == "list":
            assert got[0] == 1 and got[1] == "two" and math.isnan(got[2])
        elif name == "tensor_f32":
            assert isinstance(got, hupaludb.Tensor)
            assert got.dtype == "FLOAT32" and got.to_list() == [1.0, 0.5, -0.25]
        elif name == "tensor_f64":
            assert isinstance(got, hupaludb.Tensor)
            assert got.dtype == "FLOAT64" and got.to_list() == [2.0, 4.0]
        else:
            assert got == expected[name], f"{name}: {got!r} != {expected[name]!r}"


def test_protocol_mismatch_fails_fast(server: str, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(client_mod, "_PROTOCOL_VERSION", 999)
    with pytest.raises(hupaludb.DatabaseError, match="protocol"):
        hupaludb.connect(server, auth_token=ADMIN_TOKEN)


# --- Query parity with the embedded engine ---


@pytest.mark.parametrize(
    "mql",
    [
        "MATCH (?p :Person) RETURN ?p, ?p.name, ?p.age, ?p.price, ?p.born, ?p.big, ?p.emb, ?p.emb64",
        "MATCH (?n :HexNode) RETURN ?n, ?n.tag",
        "MATCH (?n :UuidNode) RETURN ?n, ?n.tag",
        "MATCH (?n :UintNode) RETURN ?n, ?n.tag",
        "MATCH (?a)-[:KNOWS]->(?b) RETURN ?a, ?b, ?a.name",
        "MATCH (?a :Person)=[ANY SHORTEST ?p :LINK+]=>(?b) RETURN ?p",
    ],
)
def test_query_parity(mql: str, remote, embedded_path: Path) -> None:
    with hupaludb.open(embedded_path, read_only=True) as emb:
        emb_res = emb.query(mql)
        rem_res = remote.query(mql)
        assert rem_res.columns == emb_res.columns
        assert len(rem_res) == len(emb_res)
        # Compare as sorted lists of value-tuples (order may differ across engines).
        emb_rows = sorted([tuple(r) for r in emb_res], key=repr)
        rem_rows = sorted([tuple(r) for r in rem_res], key=repr)
        assert rem_rows == emb_rows


def test_param_query_parity(remote, embedded_path: Path) -> None:
    mql = "MATCH (?p :Person) WHERE ?p.age >= $min RETURN ?p.name AS ?name, ?p.age AS ?age"
    with hupaludb.open(embedded_path, read_only=True) as emb:
        emb_res = emb.query(mql, {"min": 40})
        rem_res = remote.query(mql, {"min": 40})
        assert _sorted_dicts(rem_res, "name") == _sorted_dicts(emb_res, "name")


def test_rich_param_roundtrip_parity(remote, embedded_path: Path) -> None:
    params = {
        "e32": hupaludb.Tensor([1.0, 0.5, -0.25]),
        "e64": hupaludb.Tensor([2.0, 4.0], dtype="FLOAT64"),
        "dec": decimal.Decimal("123.45"),
        "dt": datetime.date(1815, 12, 10),
        "big": 9007199254740999,
        "meta": {"$t": "not_a_tag", "ok": True},
    }
    insert = (
        "INSERT (Z1 :Rich {emb32: $e32, emb64: $e64, price: $dec, born: $dt, "
        "big: $big, meta: $meta})"
    )
    read = "MATCH (?z :Rich) RETURN ?z.emb32, ?z.emb64, ?z.price, ?z.born, ?z.big, ?z.meta"
    with hupaludb.open(embedded_path) as emb:
        emb.execute(insert, params)
        emb_row = emb.query(read)[0]
        remote.execute(insert, params)
        rem_row = remote.query(read)[0]
        for col in emb_row.columns:
            assert rem_row[col] == emb_row[col], f"column {col}"
        # dict with a literal "$t" key survives the round-trip
        assert rem_row.to_dict()["z.meta"] == {"$t": "not_a_tag", "ok": True}


# --- Streaming ---


def test_stream_parity(remote, embedded_path: Path) -> None:
    mql = "MATCH (?p :Person) RETURN ?p.name, ?p.age"
    with hupaludb.open(embedded_path, read_only=True) as emb:
        emb_rows = sorted([tuple(r) for r in emb.query_stream(mql)], key=repr)
        with remote.query_stream(mql, batch_size=1) as stream:
            assert stream.columns == ["?p.name", "?p.age"]
            rem_rows = sorted([tuple(r) for r in stream], key=repr)
        assert stream.is_closed
        assert rem_rows == emb_rows


def test_stream_fetch_many_and_to_result(remote) -> None:
    with remote.query_stream("MATCH (?p :Person) RETURN ?p.name", batch_size=1) as stream:
        first = stream.fetch_many(1)
        assert len(first) == 1
        rest = stream.to_result()
        assert len(rest) == 1
        assert stream.is_closed


def test_stream_cancel_releases_lock(server: str, admin, tmp_path: Path) -> None:
    name = "streamg"
    qm = "".join(f'N{i} :Item idx:{i}\n' for i in range(2000))
    admin.import_qm(name, qm.encode())
    with hupaludb.connect(server, database=name, auth_token=ADMIN_TOKEN) as db:
        stream = db.query_stream("MATCH (?i :Item) RETURN ?i.idx", batch_size=8)
        next(stream)
        stream.cancel()
        assert stream.is_closed
        # Give the server a moment to drop the read permit, then a write must succeed.
        deadline = time.monotonic() + 5.0
        while True:
            try:
                db.execute("INSERT (Z :Item {idx: -1})")
                break
            except hupaludb.DatabaseError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.05)


def test_cancel_token_cancels_query(server: str, admin) -> None:
    name = "cancelg"
    qm = "".join(f'N{i} :Item idx:{i}\n' for i in range(3000))
    admin.import_qm(name, qm.encode())
    with hupaludb.connect(server, database=name, auth_token=ADMIN_TOKEN) as db:
        token = hupaludb.RemoteCancelToken()
        stream = db.query_stream("MATCH (?i :Item) RETURN ?i.idx", cancel_token=token, batch_size=1)
        next(stream)
        token.cancel()
        assert token.is_cancelled
        with pytest.raises(hupaludb.QueryCancelledError):
            next(stream)
        assert stream.is_closed


# --- Mutations & transactions ---


def test_execute_summary_and_stats(remote) -> None:
    summary = remote.execute('INSERT (X1 :Tmp {name: "x"}), (X2 :Tmp {name: "y"}), (X1)-[:E]->(X2)')
    assert summary.nodes_created == 2
    assert summary.edges_created == 1
    assert not summary.is_empty
    stats = remote.stats()
    assert stats.node_count >= 2
    remote.execute("MATCH (?t :Tmp) DETACH DELETE ?t")


def test_batch_tx_commit(remote) -> None:
    with remote.batch_tx() as tx:
        tx.execute('INSERT (B1 :Batch {name: "a"})')
        tx.execute('INSERT (B2 :Batch {name: "b"})')
        tx.query("MATCH (?b :Batch) RETURN ?b.name")
    assert not tx.is_active
    assert len(tx.results) == 3
    assert isinstance(tx.results[2], hupaludb.RemoteQueryResult)
    assert len(tx.results[2]) == 2
    res = remote.query("MATCH (?b :Batch) RETURN ?b.name")
    assert len(res) == 2
    remote.execute("MATCH (?b :Batch) DELETE ?b")


def test_batch_tx_rollback_on_exception(remote) -> None:
    with pytest.raises(RuntimeError):
        with remote.batch_tx() as tx:
            tx.execute('INSERT (R1 :Rollback {name: "a"})')
            raise RuntimeError("boom")
    assert not tx.is_active
    res = remote.query("MATCH (?r :Rollback) RETURN ?r")
    assert len(res) == 0


def test_batch_tx_manual_rollback(remote) -> None:
    tx = remote.write_tx()
    tx.execute('INSERT (M1 :Manual {name: "a"})')
    tx.rollback()
    assert not tx.is_active
    assert len(remote.query("MATCH (?m :Manual) RETURN ?m")) == 0


# --- Explain / integrity / flush ---


def test_explain(remote) -> None:
    report = remote.explain("MATCH (?p :Person) RETURN ?p.name")
    assert isinstance(report, hupaludb.RemoteExplainReport)
    assert report.text
    assert not report.analyze
    analyzed = remote.explain("MATCH (?p :Person) RETURN ?p.name", analyze=True)
    assert analyzed.analyze


def test_flush_and_integrity(remote) -> None:
    remote.flush()
    assert remote.check_integrity() == []


def test_schema(remote) -> None:
    schema = remote.schema()
    label_names = {l["name"] for l in schema["labels"]}
    assert "Person" in label_names


# --- Error mapping ---


def test_parse_error(remote) -> None:
    with pytest.raises(hupaludb.ParseError):
        remote.query("MATCH (?p :Person) RETURN")


def test_missing_parameter(remote) -> None:
    with pytest.raises(hupaludb.ParameterError):
        remote.query("MATCH (?p :Person) WHERE ?p.age >= $min RETURN ?p", {})


def test_unknown_graph(server: str) -> None:
    with hupaludb.connect(server, database="does_not_exist", auth_token=ADMIN_TOKEN) as db:
        with pytest.raises(hupaludb.DatabaseError):
            db.query("MATCH (?p) RETURN ?p")


def test_connection_refused() -> None:
    with pytest.raises(ConnectionError):
        hupaludb.connect("http://127.0.0.1:1", timeout_ms=500)


# --- Admin helpers, tokens, snapshots ---


def test_list_and_create_delete_database(admin) -> None:
    names = {d["name"] for d in admin.list_databases()}
    assert "g" in names
    admin.create_database("tempdb")
    assert "tempdb" in {d["name"] for d in admin.list_databases()}
    admin.delete_database("tempdb")
    assert "tempdb" not in {d["name"] for d in admin.list_databases()}


def test_scoped_tokens(server: str, admin, graph: str) -> None:
    minted = admin.mint_token("ro", "read-only", [graph])
    token = minted["token"]
    token_id = minted["id"]
    assert token_id in {t["id"] for t in admin.list_tokens()}
    with hupaludb.connect(server, database=graph, auth_token=token) as ro:
        assert len(ro.query("MATCH (?p :Person) RETURN ?p")) >= 1
        with pytest.raises(PermissionError):
            ro.execute('INSERT (Q :Denied {name: "q"})')
    admin.revoke_token(token_id)
    with hupaludb.connect(server, database=graph, auth_token=token) as revoked:
        with pytest.raises(PermissionError):
            revoked.query("MATCH (?p :Person) RETURN ?p")


def test_snapshot_roundtrip(admin, graph: str) -> None:
    data = admin.download_snapshot(graph)
    assert data[:1] != b""  # non-empty tar
    admin.upload_snapshot("restored", data)
    with hupaludb.connect(admin.url, database="restored", auth_token=ADMIN_TOKEN) as db:
        res = db.query("MATCH (?p :Person) RETURN ?p.name")
        assert len(res) == 2
    admin.delete_database("restored")