"""End-to-end tests for TucoDB Columnar IPC (TIPC) in embedded and remote Python clients."""

from __future__ import annotations

import datetime as dt
import decimal
import math
import uuid
from pathlib import Path

import pytest

import tucodb


def _seed_rich_graph(db: tucodb.Database) -> None:
    db.execute(
        """
        INSERT
          (N1 :Item {
            name: "Alpha",
            rank: 10,
            score: 1.5,
            flag: true,
            price: $p1,
            day: DATE("2025-01-15"),
            vec: TENSOR([1.0, 2.0, 3.0], FLOAT32),
            vec64: TENSOR([10.5, 20.5], FLOAT64),
            tags: $tags1,
            meta: $meta1
          }),
          (N2 :Item {
            name: "Beta",
            rank: 20,
            score: 2.5,
            flag: false,
            price: $p2,
            vec: TENSOR([4.0, 5.0, 6.0], FLOAT32),
            vec64: TENSOR([30.5, 40.5], FLOAT64),
            tags: $tags2,
            meta: $meta2
          }),
          (N3 :Item {
            name: "Gamma",
            rank: 30,
            score: 3.5,
            flag: true,
            vec: TENSOR([7.0, 8.0, 9.0], FLOAT32),
            vec64: TENSOR([50.5, 60.5], FLOAT64)
          }),
          (N1)-[:NEXT { weight: 1.25 }]->(N2),
          (N2)-[:NEXT { weight: 2.75 }]->(N3)
        """,
        {
            "p1": decimal.Decimal("12.3450"),
            "p2": decimal.Decimal("-0.0001"),
            "tags1": ["a", "b"],
            "meta1": {"k": 1, "ok": True},
            "tags2": [1, "two"],
            "meta2": {"nested": [3, 4]},
        },
    )


def test_embedded_query_ipc_and_zero_copy_views(tmp_path: Path) -> None:
    db_path = tmp_path / "ipc_test.db"
    with tucodb.create(db_path) as db:
        _seed_rich_graph(db)
        mql = (
            "MATCH (?n :Item) "
            "RETURN ?n, ?n.name, ?n.rank, ?n.score, ?n.flag, ?n.price, ?n.day, ?n.vec, ?n.vec64, "
            "?n.tags, ?n.meta, ?n.missing ORDER BY ?n.rank"
        )
        raw = db.query_ipc(mql, batch_size=2)
        assert isinstance(raw, bytes)
        assert raw[:4] == b"TIPC"

        res = tucodb.decode_ipc_stream(raw)
        assert res.total_rows == 3
        assert len(res.batches) == 2  # 2 + 1

        b0 = res.batches[0]
        assert b0.num_rows == 2
        assert b0.column("?n").encoding == tucodb.ColumnEncoding.NODE
        assert b0.column("?n.name").encoding == tucodb.ColumnEncoding.UTF8
        assert b0.column("?n.rank").encoding == tucodb.ColumnEncoding.INT64
        assert b0.column("?n.score").encoding == tucodb.ColumnEncoding.FLOAT64
        assert b0.column("?n.flag").encoding == tucodb.ColumnEncoding.BOOL
        assert b0.column("?n.price").encoding == tucodb.ColumnEncoding.DECIMAL
        assert b0.column("?n.day").encoding == tucodb.ColumnEncoding.DATETIME
        assert b0.column("?n.vec").encoding == tucodb.ColumnEncoding.FIXED_TENSOR_F32
        assert b0.column("?n.vec").dim == 3
        assert b0.column("?n.vec64").encoding == tucodb.ColumnEncoding.FIXED_TENSOR_F64
        assert b0.column("?n.vec64").dim == 2
        assert b0.column("?n.tags").encoding == tucodb.ColumnEncoding.MIXED
        assert b0.column("?n.missing").encoding == tucodb.ColumnEncoding.NULL

        # Zero-copy memoryview checks
        ranks_mv = b0.column("?n.rank").as_int64()
        assert ranks_mv is not None and list(ranks_mv) == [10, 20]
        price_mv = b0.column("?n.price").as_int64()
        assert price_mv is not None and list(price_mv) == [123450, -1]
        assert b0.column("?n.price")[0] == decimal.Decimal("12.3450")
        assert b0.column("?n.price")[1] == decimal.Decimal("-0.0001")
        scores_mv = b0.column("?n.score").as_float64()
        assert scores_mv is not None and list(scores_mv) == [1.5, 2.5]
        vec_mv = b0.column("?n.vec").as_float32()
        assert vec_mv is not None and list(vec_mv) == [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
        vec64_mv = b0.column("?n.vec64").as_float64()
        assert vec64_mv is not None and list(vec64_mv) == [10.5, 20.5, 30.5, 40.5]
        node_ids_mv = b0.column("?n").as_uint64()
        assert node_ids_mv is not None and len(node_ids_mv) == 2

        # Value & nullability checks
        assert b0.column("?n.name")[0] == "Alpha"
        assert b0.column("?n.flag").to_list() == [True, False]
        assert b0.column("?n.day")[0] == dt.date(2025, 1, 15)
        assert b0.column("?n.day").is_null(1)
        assert b0.column("?n.day")[1] is None
        assert isinstance(b0.column("?n.vec")[0], tucodb.Tensor)
        assert b0.column("?n.vec")[0].to_list() == [1.0, 2.0, 3.0]
        assert b0.column("?n.tags")[0] == ["a", "b"]
        assert b0.column("?n.meta")[0] == {"k": 1, "ok": True}
        assert b0.column("?n.missing").to_list() == [None, None]

        # Parity with db.query().to_dicts()
        assert res.to_dicts() == db.query(mql).to_dicts()

        # Chunked streaming decoder (7-byte chunks)
        dec = tucodb.IpcStreamDecoder()
        streamed_batches = []
        saw_eos = False
        for off in range(0, len(raw), 7):
            for frame in dec.push(raw[off : off + 7]):
                if frame.kind == "batch" and frame.batch is not None:
                    streamed_batches.append(frame.batch)
                elif frame.kind == "eos":
                    saw_eos = True
        dec.finish()
        assert saw_eos
        assert len(streamed_batches) == 2
        assert streamed_batches[1].column("?n.name")[0] == "Gamma"

        # Embedded query_columnar(), query_ipc_stream(), batch indexing, and to_columns()
        col_res = db.query_columnar(mql, batch_size=2)
        assert len(list(col_res)) == 2
        assert col_res.batches[0]["?n.rank"].to_list() == [10, 20]
        assert col_res.to_columns()["n.rank"] == [10, 20, 30]
        streamed_names = [
            b["?n.name"][0] for b in db.query_ipc_stream(mql, batch_size=1)
        ]
        assert streamed_names == ["Alpha", "Beta", "Gamma"]


def test_remote_query_ipc_and_stream(tmp_path: Path) -> None:
    if tucodb.Server is None:
        pytest.skip("Built without embedded server feature")

    db_path = tmp_path / "remote_ipc.db"
    with tucodb.create(db_path) as db:
        _seed_rich_graph(db)
        db.flush()

    with tucodb.Server(db_path, port=0) as srv:
        with tucodb.connect(srv.url) as client:
            mql = (
                "MATCH (?a :Item)-[?e :NEXT]->(?b :Item) "
                "WHERE ?a.rank >= $min "
                "RETURN ?a.name, ?e, ?b.name, ?a.vec ORDER BY ?a.rank"
            )
            ipc_res = client.query_ipc(mql, {"min": 10}, batch_size=1)
            assert ipc_res.total_rows == 2
            assert len(ipc_res.batches) == 2
            assert ipc_res.batches[0].column("?e").encoding == tucodb.ColumnEncoding.EDGE
            assert ipc_res.batches[0].column("?a.vec").encoding == tucodb.ColumnEncoding.FIXED_TENSOR_F32
            assert list(ipc_res.batches[0].column("?a.vec").as_float32() or []) == [1.0, 2.0, 3.0]

            # Exact parity with JSON query()
            expected_dicts = client.query(mql, {"min": 10}).to_dicts()
            assert ipc_res.to_dicts() == expected_dicts

            # Streaming query_ipc_stream()
            streamed = []
            for batch in client.query_ipc_stream(mql, {"min": 10}, batch_size=1):
                assert batch.num_rows == 1
                streamed.append((batch.column("?a.name")[0], batch.column("?b.name")[0]))
            assert streamed == [("Alpha", "Beta"), ("Beta", "Gamma")]

            # In-stream error frame raises ParseError
            with pytest.raises(tucodb.ParseError):
                list(client.query_ipc_stream("MATCH (broken syntax"))

            # query_columnar(), query_ipc_raw(), and to_columns()
            assert client.query_columnar(mql, {"min": 10}).to_columns()["a.name"] == [
                "Alpha",
                "Beta",
            ]
            assert client.query_ipc_raw(mql, {"min": 10})[:4] == b"TIPC"

        # Transparent protocol="ipc" mode on connect()
        with tucodb.connect(srv.url, protocol="ipc") as ipc_client:
            assert ipc_client.protocol == "ipc"
            assert ipc_client.query(mql, {"min": 10}).to_dicts() == expected_dicts
            with ipc_client.query_stream(mql, {"min": 10}, batch_size=1) as stream:
                assert [r["?a.name"] for r in stream] == ["Alpha", "Beta"]


def test_golden_fixture_edge_cases_and_malformed_inputs(tmp_path: Path) -> None:
    golden_path = (
        Path(__file__).resolve().parents[3]
        / "server"
        / "tests"
        / "fixtures"
        / "ipc_golden.tipc"
    )
    raw = golden_path.read_bytes()
    res = tucodb.decode_ipc_stream(raw)
    assert res.total_rows == 20
    assert len(res.batches) == 2
    assert res.elapsed_ms == 1.25

    b0 = res.batches[0]
    assert b0.num_rows == 19
    assert [c.encoding for c in b0.column_views] == [
        tucodb.ColumnEncoding.NULL,
        tucodb.ColumnEncoding.BOOL,
        tucodb.ColumnEncoding.INT64,
        tucodb.ColumnEncoding.FLOAT64,
        tucodb.ColumnEncoding.DECIMAL,
        tucodb.ColumnEncoding.DATETIME,
        tucodb.ColumnEncoding.UTF8,
        tucodb.ColumnEncoding.LABEL,
        tucodb.ColumnEncoding.KEY,
        tucodb.ColumnEncoding.EDGE,
        tucodb.ColumnEncoding.NODE,
        tucodb.ColumnEncoding.FIXED_TENSOR_F32,
        tucodb.ColumnEncoding.FIXED_TENSOR_F64,
        tucodb.ColumnEncoding.VAR_TENSOR,
        tucodb.ColumnEncoding.MIXED,
    ]

    # Multi-byte Bool & validity bitmap across 19 rows
    for i in range(19):
        expected = None if i in (0, 7, 8, 15, 16) else (i % 2 == 1)
        assert b0["?bool_col"][i] == expected

    # Full 64-bit ints & IEEE special floats
    assert b0["?i64_col"][2] == 9_007_199_254_740_993
    assert b0["?i64_col"][4] == 9_223_372_036_854_775_807
    assert b0["?i64_col"][5] == -9_223_372_036_854_775_808
    assert math.isnan(b0["?f64_col"][2])
    assert b0["?f64_col"][3] == float("inf")
    assert b0["?f64_col"][4] == float("-inf")

    # Decimal, Date/DateTime/Time, UTF-8 multibyte
    assert b0["?dec_col"][1] == decimal.Decimal("12.3450")
    assert b0["?dec_col"][2] == decimal.Decimal("-0.0001")
    assert b0["?dt_col"][0] == dt.date(2025, 1, 15)
    assert isinstance(b0["?dt_col"][1], dt.datetime)
    assert b0["?dt_col"][2] == dt.time(8, 15, 30)
    assert b0["?str_col"][0] == ""
    assert b0["?str_col"][2] == "h\u00e9llo \U0001f680"

    # All 4 NodeName kinds + Edge + Path (forward & inverse) + VarTensor
    assert b0["?edge_col"][0] == "_e100"
    assert b0["?node_col"][0] == "Alice"
    assert b0["?node_col"][1] == "_n12345"
    assert b0["?node_col"][2] == bytes.fromhex("deadbeef")
    assert b0["?node_col"][3] == uuid.UUID("01234567-89ab-cdef-fedc-ba9876543210")
    assert b0["?node_col"][4] is None
    assert b0["?vt_col"][0].to_list() == [1.0, 2.0]
    assert b0["?vt_col"][1].to_list() == [1.0, 2.0, 3.0, 4.0]
    assert b0["?vt_col"][2].to_list() == [9.5, -2.5, 0.0]
    assert b0["?mixed_col"][3] == [1, "a", None]
    assert b0["?mixed_col"][4] == {"a": 1, "nested": [False]}
    assert b0["?mixed_col"][5] == "(Alice)-[:KNOWS]->(_n12345)<-[:FOLLOWS]-(Alice)"

    # Optional NumPy / PyArrow helpers (tested whenever installed)
    try:
        import numpy as np  # noqa: F401
    except ImportError:
        pass
    else:
        t32_arr = b0["?t32_col"].to_numpy()
        assert t32_arr.shape == (19, 3)

    try:
        import pyarrow as pa  # noqa: F401
    except ImportError:
        pass
    else:
        tbl = res.to_pyarrow()
        assert tbl.num_rows == 20

    # Malformed & truncated payloads raise DatabaseError cleanly
    with pytest.raises(tucodb.DatabaseError):
        tucodb.decode_ipc_stream(b"")
    with pytest.raises(tucodb.DatabaseError):
        tucodb.decode_ipc_stream(b"NOPE\x01\x00\x00\x00")
    with pytest.raises(tucodb.DatabaseError):
        tucodb.decode_ipc_stream(raw[:64])
    dec = tucodb.IpcStreamDecoder()
    dec.push(raw[:-3])
    with pytest.raises(tucodb.DatabaseError):
        dec.finish()

    # Zero-row query + early break on query_ipc_stream releases read permit for immediate write
    with tucodb.create(tmp_path / "edge_py.db") as db:
        _seed_rich_graph(db)
        empty = db.query_columnar("MATCH (?n :Item) WHERE ?n.rank > 999 RETURN ?n.name")
        assert empty.total_rows == 0
        assert empty.batches == []
        assert empty.to_rows() == []

        gen = db.query_ipc_stream("MATCH (?n :Item) RETURN ?n.name", batch_size=1)
        first = next(gen)
        assert first.num_rows == 1
        gen.close()
        mut = db.execute('INSERT (N99 :Item { name: "AfterBreak", rank: 99 })')
        assert mut.nodes_created == 1
