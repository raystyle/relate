"""Cancel a running statement from another thread (ADR-0906).

Run from the repo root after `pip install ./surfaces/relate-python`:

    python docs/api/python/examples/cancel.py

`Connection.cancel()` is the one connection method callable from a thread
other than the opener. A cancel before the statement starts is dropped, so
the canceller repeats until the statement returns.
"""

import threading
import time

import relate


def main():
    conn = relate.connect(":memory:")
    done = threading.Event()

    def canceller():
        while not done.is_set():
            conn.cancel()
            time.sleep(0.01)

    thread = threading.Thread(target=canceller)
    thread.start()
    try:
        conn.execute("UNWIND range(1, 10000000000) AS x RETURN count(x) AS n")
        raise AssertionError("expected the statement to be cancelled")
    except relate.OperationalError as e:
        assert "query cancelled" in str(e), str(e)
    finally:
        done.set()
        thread.join()

    # The connection stays usable.
    assert conn.execute("RETURN 1 AS n").fetchone()["n"] == 1
    conn.close()
    conn.cancel()  # a no-op after close()


if __name__ == "__main__":
    main()
