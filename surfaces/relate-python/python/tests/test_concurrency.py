"""Threading semantics: GIL release and connection thread affinity.

Two concerns (GH #352 / LABS-700):

- GIL release: ``execute`` / ``execute_arrow`` release the GIL around the
  Rust engine call, and so do the other long engine calls — opening a
  store, the checkpoint behind ``flush`` / ``close`` / ``reset``, and the
  teardown of the in-memory graph (GH #1017) — so other threads make
  progress while a query or an open/close runs; the first tests assert
  many threads running queries concurrently all complete without deadlock
  -- exercising the ``py.detach`` path end to end.
- Connection affinity: a ``Connection`` is usable only on the thread that
  opened it (``threadsafety == 1``). Cross-thread use is a typed
  ``ProgrammingError`` (never a pyo3 ``PanicException``), and releasing the
  last reference on another thread is safe.
"""

import threading
import time
from typing import NamedTuple, Optional

import pytest

import relate


def test_concurrent_connections_complete():
    results = {}
    errors = []

    def worker(i):
        try:
            conn = relate.connect(":memory:")
            conn.executemany("CREATE (:N {v: $v})", [{"v": j} for j in range(100)])
            cur = conn.execute("MATCH (n:N) RETURN count(*) AS c")
            results[i] = cur.fetchone()["c"]
            conn.close()
        except Exception as e:  # pragma: no cover - surfaced via assert below
            errors.append((i, repr(e)))

    threads = [threading.Thread(target=worker, args=(i,)) for i in range(8)]
    for t in threads:
        t.start()
    for t in threads:
        t.join(timeout=30)

    assert not any(t.is_alive() for t in threads), "a worker thread hung"
    assert not errors, f"workers raised: {errors}"
    assert results == {i: 100 for i in range(8)}


def test_background_query_does_not_block_main_thread():
    """While a background thread runs a batch of queries with the GIL released,
    the main thread continues making progress (a counter advances)."""
    conn = relate.connect(":memory:")
    stop = threading.Event()

    def background():
        c = relate.connect(":memory:")
        for _ in range(200):
            c.executemany("CREATE (:N {v: $v})", [{"v": j} for j in range(20)])
        c.close()
        stop.set()

    t = threading.Thread(target=background)
    t.start()

    ticks = 0
    while not stop.is_set() and ticks < 10_000_000:
        ticks += 1

    t.join(timeout=30)
    conn.close()
    # If the GIL were held for the whole background run, the main loop could not
    # have advanced before `stop` was set. A nonzero tick count is a (coarse)
    # signal the GIL was released during the queries.
    assert ticks > 0


def test_connection_used_on_other_thread_raises_programming_error():
    """GH #352 / LABS-700: using a Connection on a thread other than the one
    that opened it is a typed refusal (``ProgrammingError``), never a pyo3
    ``PanicException`` (which ``except Exception`` cannot catch)."""
    conn = relate.connect(":memory:")
    conn.execute("CREATE (:T {id: 1})")
    outcome = {}

    def worker():
        try:
            conn.execute("MATCH (t:T) RETURN t").fetchall()
        except relate.ProgrammingError as e:
            outcome["error"] = e
        except BaseException as e:  # pragma: no cover - the panic regression
            outcome["panic"] = e

    t = threading.Thread(target=worker)
    t.start()
    t.join(timeout=30)
    assert not t.is_alive(), "worker thread hung"
    assert "panic" not in outcome, (
        f"cross-thread use raised {outcome.get('panic')!r} instead of ProgrammingError"
    )
    assert isinstance(outcome.get("error"), relate.ProgrammingError), outcome
    # The refusal is not fatal: the owning thread keeps the connection usable.
    cur = conn.execute("MATCH (t:T) RETURN count(t) AS c")
    assert cur.fetchall()[0]["c"] == 1
    conn.close()


@pytest.mark.parametrize("with_transaction", [False, True])
def test_non_owner_close_preserves_connection_and_owner_releases_writer_lease(
    tmp_path, with_transaction
):
    path = str(tmp_path / "store")
    conn = relate.connect(path)
    conn.execute("CREATE (:Committed {v: 1})")
    if with_transaction:
        conn.autocommit = False
        conn.execute("CREATE (:Staged {v: 2})")

    outcome = {}

    def worker():
        try:
            conn.close()
        except relate.ProgrammingError as e:
            outcome["error"] = e
        except BaseException as e:  # pragma: no cover
            outcome["other"] = e

    t = threading.Thread(target=worker)
    t.start()
    t.join(timeout=30)
    assert not t.is_alive(), "worker thread hung"
    assert "other" not in outcome, outcome
    err = outcome.get("error")
    assert isinstance(err, relate.ProgrammingError), outcome
    assert err.kind == "WrongThread"
    assert err.neo4j_code is None
    assert err.gql_status is None
    assert err.stage is None
    assert err.retryable is None

    assert not conn.closed
    assert conn.execute("MATCH (c:Committed) RETURN count(c) AS c").single()["c"] == 1
    if with_transaction:
        assert conn._transaction_open()
        assert conn.execute("MATCH (s:Staged) RETURN count(s) AS c").single()["c"] == 1

    with pytest.raises(relate.OperationalError):
        relate.connect(path)

    conn.close()
    assert conn.closed

    conn2 = relate.connect(path)
    try:
        assert conn2.execute("MATCH (c:Committed) RETURN count(c) AS c").single()["c"] == 1
        assert conn2.execute("MATCH (s:Staged) RETURN count(s) AS c").single()["c"] == 0
    finally:
        conn2.close()


class _OwnerObservations(NamedTuple):
    timed_out: bool
    closed_after_refusal: bool
    count_after_refusal: int
    closed_after_owner_close: bool


class _ConcurrentCallOutcome(NamedTuple):
    refusal: Optional[relate.ProgrammingError]
    owner: _OwnerObservations


def _own_connection_until(ready, caller_done, holder, results):
    conn = relate.connect(":memory:")
    conn.execute("CREATE (:T {id: 1})")
    holder.append(conn)
    ready.set()
    deadline = time.monotonic() + 30
    while not caller_done.is_set() and time.monotonic() < deadline:
        conn.execute("UNWIND range(1, 200000) AS i WITH i WHERE i % 2 = 0 RETURN count(i)")
    timed_out = not caller_done.is_set()
    closed_after_refusal = conn.closed
    count_after_refusal = (
        conn.execute("MATCH (t:T) RETURN count(t) AS c").single()["c"]
    )
    conn.close()
    results.append(
        _OwnerObservations(
            timed_out=timed_out,
            closed_after_refusal=closed_after_refusal,
            count_after_refusal=count_after_refusal,
            closed_after_owner_close=conn.closed,
        )
    )


def _run_foreign_call_during_owner_query(foreign_op) -> _ConcurrentCallOutcome:
    holder = []
    results = []
    ready = threading.Event()
    caller_done = threading.Event()
    refusal: Optional[relate.ProgrammingError] = None

    t = threading.Thread(
        target=_own_connection_until, args=(ready, caller_done, holder, results)
    )
    t.start()
    assert ready.wait(timeout=30), "owner thread never became ready"
    try:
        foreign_op(holder[0])
    except relate.ProgrammingError as e:
        refusal = e
    finally:
        caller_done.set()

    t.join(timeout=60)
    assert not t.is_alive(), "owner thread hung"
    assert len(results) == 1, "the owner's own query failed"
    owner = results[0]
    assert not owner.timed_out, "owner loop timed out before foreign call finished"
    return _ConcurrentCallOutcome(refusal=refusal, owner=owner)


def test_non_owner_close_during_owner_query_preserves_connection():
    outcome = _run_foreign_call_during_owner_query(lambda conn: conn.close())
    assert isinstance(outcome.refusal, relate.ProgrammingError), outcome
    assert outcome.refusal.kind == "WrongThread"
    assert outcome.owner.closed_after_refusal is False
    assert outcome.owner.count_after_refusal == 1
    assert outcome.owner.closed_after_owner_close is True


def test_connection_dropped_on_other_thread_is_safe():
    """GH #352 / LABS-700: releasing the last reference on a foreign thread
    neither panics nor emits an unraisable exception — the deferred cleanup
    (the native ``Drop`` checkpoint) runs from that thread."""
    import sys

    unraisable = []
    default_hook = sys.unraisablehook
    sys.unraisablehook = unraisable.append
    try:
        holder = [relate.connect(":memory:")]
        t = threading.Thread(target=holder.clear)
        t.start()
        t.join(timeout=30)
    finally:
        sys.unraisablehook = default_hook
    assert not t.is_alive(), "worker thread hung"
    assert unraisable == [], f"unraisable exceptions during foreign-thread drop: {unraisable}"


def test_concurrent_foreign_call_during_query_raises_programming_error():
    """A foreign-thread call landing *inside* the owner's GIL-released query
    window is refused by the affinity check (``ProgrammingError``), not by
    pyo3's borrow check (which would surface as an ``OperationalError``).

    The query path takes ``&self`` for exactly this reason: a shared borrow
    always lets the typed thread-affinity refusal run first.

    The interleaving is deterministic, not sleep-timed: the owner keeps
    querying until the caller has made its attempt, so the attempt lands
    while a query is in flight and the connection is certainly still open —
    the refusal asserted below is therefore always the thread-affine one.
    """
    outcome = _run_foreign_call_during_owner_query(
        lambda conn: conn.execute("MATCH (t:T) RETURN t")
    )
    assert isinstance(outcome.refusal, relate.ProgrammingError), outcome
    assert "thread-affine" in str(outcome.refusal), outcome.refusal


# A window shorter than this cannot tell a held GIL from a released one: the
# sleeping thread might simply not have been scheduled inside it.
JUDGEABLE_WINDOW_S = 0.02


def _judgeable(window):
    """Whether an open/close window is long enough to judge the GIL by."""
    _, start, end = window
    return end - start >= JUDGEABLE_WINDOW_S


def test_open_and_close_let_other_threads_run(tmp_path):
    """GH #1017: opening a store loads the whole graph and closing a
    writable one checkpoints it; both release the GIL, so another thread
    keeps running while they do. The main thread sleeps 1 ms at a time and
    records when it woke: with the GIL held for the open or the close, none
    of its wake-ups could fall inside that window."""
    path = str(tmp_path / "store")
    conn = relate.connect(path)
    conn.execute("UNWIND range(1, 200000) AS i CREATE (:N {v: i, s: toString(i)})")
    conn.close()

    windows = []
    done = threading.Event()

    def opener():
        try:
            for read_only in (True, False):
                started = time.perf_counter()
                c = relate.connect(path, read_only=read_only)
                windows.append((f"open read_only={read_only}", started, time.perf_counter()))
                if not read_only:
                    # Load-bearing: gives the writable close a pending change,
                    # so the checkpoint actually writes (nothing pending
                    # writes nothing, ADR-0646) and the close window stays
                    # long enough to be judged below.
                    c.execute("CREATE (:N {v: 0})")
                started = time.perf_counter()
                c.close()
                windows.append((f"close read_only={read_only}", started, time.perf_counter()))
        finally:
            done.set()

    wakeups = []
    t = threading.Thread(target=opener)
    t.start()
    # Bounded: a hung open/close must fall through to the join and fail as
    # "opener thread hung", not spin here forever.
    deadline = time.monotonic() + 60
    while not done.is_set() and time.monotonic() < deadline:
        time.sleep(0.001)
        wakeups.append(time.perf_counter())
    t.join(timeout=60)

    assert not t.is_alive(), "opener thread hung"
    assert len(windows) == 4, windows
    judged = [window for window in windows if _judgeable(window)]
    # The test is only diagnostic if at least one window was long enough to
    # judge; otherwise the wake-up assertion below would pass vacuously.
    assert judged, (
        "no open/close window was long enough to tell a held GIL from a "
        f"released one (longest: {max(end - start for _, start, end in windows):.3f} s)"
    )
    for name, start, end in judged:
        inside = sum(start < w < end for w in wakeups)
        assert inside > 0, f"no other thread ran during {name} ({end - start:.3f} s)"
