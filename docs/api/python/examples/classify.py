"""Statement classification without execution (ADR-0773).

Run from the repo root after `pip install ./surfaces/relate-python`:

    python docs/api/python/examples/classify.py
"""

import relate


def main():
    conn = relate.connect(":memory:")

    # A write classifies "w" and never executes — under a caller-typed
    # PROFILE too: classification only ever plans.
    for statement in ("CREATE (n:Person)", "PROFILE CREATE (n:Person)"):
        summary = conn.classify(statement)
        assert summary.query_type == "w", statement
        assert summary.plan is not None, "the plan rides the summary"
    cursor = conn.execute("MATCH (n:Person) RETURN count(n) AS c")
    assert cursor.fetchone()["c"] == 0, "classification executed nothing"

    # A read classifies "r" and carries the plan-time notifications.
    summary = conn.classify("MATCH (a:Person), (b:City) RETURN a, b")
    assert summary.query_type == "r"
    codes = [n["code"] for n in summary.notifications]
    assert "Neo.ClientNotification.Statement.CartesianProduct" in codes

    # A syntax error raises the same text a plain run reports — the
    # caller's own statement, no EXPLAIN prefix injected.
    try:
        conn.classify("MATCH (n RETURN n")
        raise AssertionError("a syntax error must raise")
    except relate.ProgrammingError as classified:
        try:
            conn.execute("MATCH (n RETURN n")
        except relate.ProgrammingError as ran:
            assert str(classified) == str(ran), "the plain run's own text"
        assert "EXPLAIN" not in str(classified)

    # Parameters bind, so the classification's plan is exactly the run's.
    classified = conn.classify("MATCH (n:Person {name: $name}) RETURN n", {"name": "Ada"})
    ran = conn.execute("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", {"name": "Ada"})
    assert classified.query_type == "r"
    assert classified.plan == ran.consume().plan

    # The native Database.classify mirrors Database.execute.
    db = relate.Database(":memory:")
    result = db.classify("PROFILE CREATE (n:Person)")
    assert result.query_type == "w" and result.plan is not None
    db.close()

    conn.close()
    print("classify example ok")


if __name__ == "__main__":
    main()
