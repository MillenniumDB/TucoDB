"""Tests for the Python-embedded server (``tucodb.Server`` / ``tucodb.serve`` / ``tucodb`` CLI)."""

from __future__ import annotations

import os
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

import tucodb

pytestmark = pytest.mark.skipif(
    tucodb.Server is None, reason="extension built without the 'server' feature"
)


def _stop_with_timeout(srv: tucodb.Server, timeout: float = 5.0) -> None:
    t = threading.Thread(target=srv.stop)
    t.start()
    t.join(timeout=timeout)
    assert not t.is_alive(), "server shutdown blocked (likely flushing on an owner-held write tx)"


def test_server_path_roundtrip_and_lock_release(tmp_path: Path) -> None:
    path = tmp_path / "g"
    with tucodb.Server(path, port=0, create_if_missing=True) as srv:
        assert srv.is_running
        assert srv.url.startswith("http://127.0.0.1:")
        assert srv.port > 0
        with tucodb.connect(srv.url) as db:
            db.execute('INSERT (N1 :Person {name: "Ada"})')
            assert db.query("MATCH (?p :Person) RETURN ?p.name").to_dicts() == [
                {"p.name": "Ada"}
            ]
    assert not srv.is_running
    # OS file lock released: another embedded open succeeds immediately.
    with tucodb.open(path) as db:
        assert len(db.query("MATCH (?p :Person) RETURN ?p")) == 1


def test_server_shared_handle_concurrent_reads_writes(tmp_path: Path) -> None:
    path = tmp_path / "g"
    with tucodb.create(path) as db:
        db.execute('INSERT (N1 :Person {name: "Ada"})')
        with tucodb.Server(db, port=0) as srv:
            with tucodb.connect(srv.url) as rem:
                assert rem.query("MATCH (?p :Person) RETURN ?p.name").to_dicts() == [
                    {"p.name": "Ada"}
                ]
            # In-process write is visible to remote readers (shared Arc<Database>).
            db.execute('INSERT (N2 :Person {name: "Alan"})')
            with tucodb.connect(srv.url) as rem:
                names = {r["p.name"] for r in rem.query("MATCH (?p :Person) RETURN ?p.name")}
                assert names == {"Ada", "Alan"}
        # Server stopped, embedded handle still fully usable.
        assert not db.is_closed
        assert len(db.query("MATCH (?p :Person) RETURN ?p")) == 2


def test_server_shutdown_with_open_write_tx_does_not_block(tmp_path: Path) -> None:
    path = tmp_path / "g"
    with tucodb.create(path) as db:
        db.execute('INSERT (N1 :Person {name: "Ada"})')
        srv = tucodb.Server(db, port=0)
        tx = db.write_tx()
        tx.execute('INSERT (T :Pending {name: "x"})')
        # Shutdown must not flush (which would block on the open write tx).
        _stop_with_timeout(srv)
        assert not db.is_closed
        tx.commit()
        assert len(db.query("MATCH (?t :Pending) RETURN ?t")) == 1


def test_server_read_only_rejects_writes(tmp_path: Path) -> None:
    path = tmp_path / "g"
    with tucodb.create(path) as db:
        db.execute('INSERT (N1 :Person {name: "Ada"})')
    with tucodb.Server(path, port=0, read_only=True) as srv:
        assert srv.read_only
        with tucodb.connect(srv.url) as db:
            assert db.read_only
            assert len(db.query("MATCH (?p :Person) RETURN ?p")) == 1
            with pytest.raises(PermissionError):
                db.execute('INSERT (N2 :Person {name: "Alan"})')


def test_server_multi_data_dir(tmp_path: Path) -> None:
    data_dir = tmp_path / "data"
    data_dir.mkdir()
    with tucodb.Server(data_dir=data_dir, port=0, admin_token="adm") as srv:
        with tucodb.connect(srv.url, auth_token="adm") as admin:
            admin.create_database("social")
            with tucodb.connect(srv.url, database="social", auth_token="adm") as db:
                db.execute('INSERT (N1 :Person {name: "Ada"})')
                assert len(db.query("MATCH (?p :Person) RETURN ?p")) == 1
            assert "social" in {d["name"] for d in admin.list_databases()}


def _spawn_cli_serve(path: Path) -> tuple[subprocess.Popen, str]:
    proc = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "tucodb._cli",
            "serve",
            str(path),
            "--port",
            "0",
            "--create-if-missing",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    line = proc.stderr.readline()
    url = next((tok for tok in line.split() if tok.startswith("http://")), None)
    if url is None:
        proc.kill()
        raise RuntimeError(f"no URL in CLI banner: {line!r}")
    return proc, url


@pytest.mark.skipif(os.name != "posix", reason="SIGINT test requires POSIX signals")
def test_cli_serve_sigint_graceful_shutdown_and_unlock(tmp_path: Path) -> None:
    path = tmp_path / "g"
    proc, url = _spawn_cli_serve(path)
    try:
        with tucodb.connect(url) as db:
            db.execute('INSERT (N1 :Person {name: "Ada"})')
        proc.send_signal(signal.SIGINT)
        try:
            rc = proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            pytest.fail("tucodb serve did not shut down promptly on SIGINT")
        assert rc == 130, f"expected exit 130 on SIGINT, got {rc}"
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
    # Lock released after graceful shutdown.
    with tucodb.open(path) as db:
        assert len(db.query("MATCH (?p :Person) RETURN ?p")) == 1


def test_server_stop_is_idempotent(tmp_path: Path) -> None:
    path = tmp_path / "g"
    srv = tucodb.Server(path, port=0, create_if_missing=True)
    srv.stop()
    srv.stop()
    assert not srv.is_running