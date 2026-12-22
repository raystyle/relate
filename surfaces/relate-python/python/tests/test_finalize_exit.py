"""A connection opened on a worker thread and still referenced at interpreter
exit finalizes quietly (GH #1803): the owning thread is gone when `__del__`
runs, and the refusal must not build a typed error against a finalizing
interpreter (pyo3 panics there)."""

import subprocess
import sys
import textwrap

import pytest

_REPRO = textwrap.dedent(
    """
    import sys, threading
    import relate

    KEEP = []

    def worker():
        connection = relate.connect({target!r})
        connection.execute("CREATE (:T {{n: 1}})")
        connection.execute("RETURN 1 AS n").fetchall()
        KEEP.append(connection)

    thread = threading.Thread(target=worker)
    thread.start()
    thread.join()
    """
)


def _run(target: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [sys.executable, "-I", "-c", _REPRO.format(target=target)],
        capture_output=True,
        text=True,
        timeout=120,
    )


def test_memory_connection_from_a_finished_worker_exits_quietly():
    done = _run(":memory:")
    assert done.returncode == 0
    assert done.stderr == ""


def test_file_connection_from_a_finished_worker_exits_quietly(tmp_path):
    done = _run(str(tmp_path / "f.rl"))
    assert done.returncode == 0
    assert done.stderr == ""
