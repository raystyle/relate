"""Run a stored, user-supplied statement read-only on a writable connection.

Run from the repo root after `pip install ./surfaces/relate-python`:

    python docs/api/python/examples/read_only_statements.py
"""

import relate


def main():
    conn = relate.connect(":memory:")
    conn.execute("CREATE (:Note {text: 'hello'})")

    # A write armed read-only is refused at admission and writes nothing.
    try:
        conn.execute("CREATE (:Note {text: 'oops'})", read_only=True)
    except relate.OperationalError as error:
        assert error.kind == "AccessMode"
    else:
        raise AssertionError("the write was not refused")

    # A read runs, per statement or in a read-only transaction.
    row = conn.execute("MATCH (n:Note) RETURN count(n) AS n", read_only=True).fetchone()
    assert row["n"] == 1
    conn.begin(read_only=True)
    try:
        conn.execute("MATCH (n:Note) SET n.seen = true")
    except relate.OperationalError as error:
        assert error.kind == "AccessMode"
    else:
        raise AssertionError("the read-only transaction did not refuse the write")
    conn.rollback()

    # The mode ended with the transaction: the connection writes again.
    conn.execute("CREATE (:Note {text: 'later'})")
    conn.close()
    print("read-only statements example ok")


if __name__ == "__main__":
    main()
