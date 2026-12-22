"""Statement classification without execution (ADR-0773).

``Connection.classify(statement, parameters)`` (and the native
``Database.classify``) plans the statement **as sent** — parameters
bound, nothing executed — and answers the ``EXPLAIN`` run's result
shape: the plan-derived query type, the structured plan and the
plan-time notifications. The three invariants every surface pins:

1. ``classify("PROFILE CREATE (n)")`` answers query type ``w`` and
   leaves the graph untouched.
2. A syntax error echoes the caller's own statement, caret at the
   caller's own column, byte-identical to the plain run's report — no
   injected ``EXPLAIN`` prefix.
3. Parameters bind, so the plan is exactly the run's.
"""

import pytest

import relate
from relate.exceptions import ProgrammingError


def test_classify_profile_write_answers_write_and_creates_nothing(db):
    """The first invariant, under a caller-typed PROFILE and bare."""
    for statement in ("CREATE (n:Person)", "PROFILE CREATE (n:Person)"):
        summary = db.classify(statement)
        assert summary.query_type == "w", statement
        assert summary.write_routed is True, statement
        assert summary.plan is not None, "the plan rides the summary"
        assert summary.counters["nodes_created"] == 0
    cursor = db.execute("MATCH (n:Person) RETURN count(n) AS c")
    assert cursor.fetchone()["c"] == 0, "classification executed nothing"


def test_classify_read_carries_type_plan_and_notifications(db):
    summary = db.classify("MATCH (a:Person), (b:City) RETURN a, b")
    assert summary.query_type == "r"
    assert summary.write_routed is False
    assert summary.plan["schema"] == "relate.plan/v1"
    assert summary.plan["profiled"] is False
    codes = [n["code"] for n in summary.notifications]
    assert "Neo.ClientNotification.Statement.CartesianProduct" in codes


def test_classify_write_routed_dead_write_and_load_csv(db):
    """ADR-0937: dead writes and read-only LOAD CSV report 'r' with write_routed=True."""
    for statement in (
        "MATCH (n) WHERE false CREATE (:Zed)",
        "LOAD CSV FROM 'file:///x.csv' AS r RETURN r",
    ):
        summary = db.classify(statement)
        assert summary.query_type == "r", statement
        assert summary.write_routed is True, statement


def test_classify_syntax_error_echoes_the_statement_as_sent(db):
    """The second invariant: the caller's own echo, the caller's caret."""
    with pytest.raises(ProgrammingError) as classified:
        db.classify("MATCH (n RETURN n")
    with pytest.raises(ProgrammingError) as ran:
        db.execute("MATCH (n RETURN n")
    assert str(classified.value) == str(ran.value), "the plain run's own text"
    assert "MATCH (n RETURN n" in str(classified.value)
    assert "EXPLAIN" not in str(classified.value)


def test_classify_binds_parameters(db):
    """The third invariant: the classification's plan is the run's plan."""
    classified = db.classify("MATCH (n:Person {name: $name}) RETURN n", {"name": "Ada"})
    ran = db.execute("EXPLAIN MATCH (n:Person {name: $name}) RETURN n", {"name": "Ada"})
    assert classified.query_type == "r"
    assert classified.plan == ran.consume().plan


def test_classify_never_opens_a_transaction(db):
    """Classification plans only: autocommit off, no transaction opens."""
    db.autocommit = False
    try:
        db.classify("MATCH (n) RETURN n")
        assert db._transaction_open() is False
    finally:
        db.autocommit = True


def test_native_classify_mirrors_execute(native_db):
    """The native entry point, same shape as ``Database.execute``."""
    result = native_db.classify("PROFILE CREATE (n:Person)")
    assert result.query_type == "w"
    assert result.write_routed is True
    assert result.plan is not None
    assert list(result.columns) == [] and list(result.data) == []
    count = native_db.execute("MATCH (n:Person) RETURN count(n) AS c")
    assert count.data[0]["c"] == 0
    with pytest.raises(relate.RelateNativeError) as exc:
        native_db.classify("MATCH (n RETURN n")
    assert "EXPLAIN" not in str(exc.value)
