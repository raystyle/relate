"""Using the synchronous driver from asyncio: one owner thread, awaited calls.

Run from the repo root after `pip install ./surfaces/relate-python`:

    python docs/api/python/examples/asyncio_host.py

The driver has no async API. A connection is thread-affine, so it cannot be
handed to `asyncio.to_thread` (the default executor runs each call on any
worker). The recipe is a single-thread executor that owns the connection:
open it on that thread, send every statement there with `run_in_executor`,
and close it there. The engine releases the GIL around the query call, so
the event loop keeps running while a statement executes. Several
connections (for example read-only handles on a file store beside one
writer) mean one such executor each.
"""

import asyncio
from concurrent.futures import ThreadPoolExecutor

import relate


def _submit(executor, fn, *args):
    """The one dispatch: `fn(*args)` on the owner thread, as an awaitable."""
    return asyncio.get_running_loop().run_in_executor(executor, fn, *args)


class AsyncConnection:
    """A sync `relate.Connection` pinned to its own thread."""

    def __init__(self, executor, conn):
        self._executor = executor
        self._conn = conn
        self._closed = False

    @classmethod
    async def open(cls, database=":memory:"):
        executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix="relate")
        # Opened on the owner thread: that thread is the one the driver records.
        opening = _submit(executor, relate.connect, database)

        def abandon(done):
            # An open nobody will use: close what it produced on the owner
            # thread (a failed close is recorded, not dropped), then stop it.
            try:
                conn = done.result()
            except BaseException:
                pass  # the open itself failed: nothing to close
            else:
                closing = executor.submit(conn.close)
                closing.add_done_callback(
                    lambda c: c.exception() and print(f"close failed: {c.exception()!r}")
                )
            executor.shutdown(wait=False)

        try:
            # Shielded: cancelling this await does not cancel the open already
            # running on the owner thread, so it cannot be abandoned half-way.
            conn = await asyncio.shield(opening)
        except BaseException:
            opening.add_done_callback(abandon)
            raise
        return cls(executor, conn)

    async def fetchall(self, query, params=None):
        if self._closed:
            raise relate.ProgrammingError("the connection is closed")
        return await _submit(
            self._executor, lambda: self._conn.execute(query, params).fetchall()
        )

    async def close(self):
        if self._closed:
            return
        self._closed = True
        # Closed on the owner thread too (a foreign-thread close() is refused).
        try:
            await _submit(self._executor, self._conn.close)
        finally:
            self._executor.shutdown()


async def show_queries(db):
    await db.fetchall("CREATE (:Person {name: 'Alice'})")
    # Statements from concurrent tasks queue on the owner thread, one at a time.
    count, echo = await asyncio.gather(
        db.fetchall("MATCH (p:Person) RETURN count(p) AS c"),
        db.fetchall("RETURN $x AS x", {"x": 41}),
    )
    assert count[0]["c"] == 1 and echo[0]["x"] == 41
    print(f"persons: {count[0]['c']}, x: {echo[0]['x']}")


async def show_event_loop_stays_live(db):
    ticks = 0

    async def ticker():
        nonlocal ticks
        while True:
            await asyncio.sleep(0.001)
            ticks += 1

    task = asyncio.create_task(ticker())
    try:
        await db.fetchall("UNWIND range(1, 200000) AS i RETURN sum(i) AS s")
    finally:
        task.cancel()
        await asyncio.gather(task, return_exceptions=True)
    print(f"event loop ticked {ticks} times during the query")


async def show_cancelled_open_cleans_up():
    opening = asyncio.ensure_future(AsyncConnection.open(":memory:"))
    await asyncio.sleep(0)
    opening.cancel()
    # Whether the cancel won the race or the open finished first, the task
    # settles; a connection that did open is closed by the caller as usual.
    (outcome,) = await asyncio.gather(opening, return_exceptions=True)
    if isinstance(outcome, AsyncConnection):
        await outcome.close()
    print("cancelled open settled without leaking a connection")


async def main():
    db = await AsyncConnection.open(":memory:")
    try:
        await show_queries(db)
        await show_event_loop_stays_live(db)
    finally:
        await db.close()
    await show_cancelled_open_cleans_up()


if __name__ == "__main__":
    asyncio.run(main())
