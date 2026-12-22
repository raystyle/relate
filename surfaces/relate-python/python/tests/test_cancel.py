"""Connection.cancel (ADR-0906): ends the running statement from another
thread; between statements it does nothing; a no-op after close."""

import threading
import time

import pytest

import relate

RUNAWAY = "UNWIND range(1, 10000000000) AS x RETURN count(x) AS n"


def _cancel_until_done(conn, done):
    while not done.is_set():
        conn.cancel()
        time.sleep(0.01)


def _run_cancelled(conn, statement=RUNAWAY):
    done = threading.Event()
    thread = threading.Thread(target=_cancel_until_done, args=(conn, done))
    thread.start()
    try:
        with pytest.raises(relate.OperationalError) as exc_info:
            conn.execute(statement)
    finally:
        done.set()
        thread.join()
    return exc_info.value


def test_cancel_ends_a_running_statement_and_the_connection_stays_usable():
    conn = relate.connect(":memory:")
    error = _run_cancelled(conn)
    assert "query cancelled" in str(error)
    assert conn.execute("RETURN 1 AS n").fetchone()["n"] == 1
    conn.close()


def test_a_cancel_between_statements_is_dropped():
    conn = relate.connect(":memory:")
    conn.cancel()
    assert conn.execute("RETURN 2 AS n").fetchone()["n"] == 2
    conn.close()


def test_cancel_in_an_open_transaction_fails_the_transaction():
    conn = relate.connect(":memory:")
    conn.autocommit = False
    _run_cancelled(conn)
    conn.rollback()
    assert conn.execute("RETURN 3 AS n").fetchone()["n"] == 3
    conn.close()


def test_cancel_is_a_no_op_after_close():
    conn = relate.connect(":memory:")
    conn.close()
    conn.cancel()
    conn.cancel()
