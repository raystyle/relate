"""A statement or transaction armed read-only on a writable connection
(ADR-0887): ``execute(..., read_only=True)`` and ``begin(read_only=True)``
arm the engine's read access mode (ADR-0742) for one statement or one
transaction. A write is refused at admission with the AccessMode error
(``OperationalError``, ``kind == "AccessMode"``); arming narrows and never
widens.
"""

import pytest

import relate

REFUSAL = "Writing in read access mode not allowed. Attempted write to neo4j"


def count(conn, label="Probe"):
    cur = conn.cursor()
    cur.execute(f"MATCH (n:{label}) RETURN count(n) AS n")
    return cur.fetchone()["n"]


def test_a_read_only_statement_refuses_a_write_and_writes_nothing(db):
    with pytest.raises(relate.OperationalError) as exc_info:
        db.execute("CREATE (:Probe {k: 1})", read_only=True)
    assert REFUSAL in str(exc_info.value)
    assert exc_info.value.kind == "AccessMode"
    assert count(db) == 0


def test_a_read_only_statement_reads(db):
    db.execute("CREATE (:Probe {k: 1})")
    cur = db.execute("MATCH (p:Probe) RETURN p.k AS k", read_only=True)
    assert cur.fetchone()["k"] == 1


def test_the_flag_covers_the_cursor_and_does_not_stick(db):
    cur = db.cursor()
    with pytest.raises(relate.OperationalError):
        cur.execute("CREATE (:Probe)", read_only=True)
    # The next statement, without the flag, writes: the arm cannot leak.
    cur.execute("CREATE (:Probe)")
    assert count(db) == 1


def test_the_flag_is_keyword_only_and_defaults_off(db):
    with pytest.raises(TypeError):
        db.execute("RETURN 1 AS n", None, True)
    db.execute("CREATE (:Probe)", read_only=False)
    assert count(db) == 1


@pytest.mark.parametrize(
    "statement",
    [
        "CALL { CREATE (:Probe) } RETURN 1 AS n",
        "EXPLAIN CREATE (:Probe)",
        "CREATE CONSTRAINT probe_k FOR (n:Probe) REQUIRE n.k IS UNIQUE",
        "CALL db.createLabel('Probe')",
        "CALL db.checkpoint()",
    ],
)
def test_the_plan_gate_refuses_every_writing_class(db, statement):
    with pytest.raises(relate.OperationalError) as exc_info:
        db.execute(statement, read_only=True)
    assert REFUSAL in str(exc_info.value)


@pytest.mark.parametrize(
    "statement",
    [
        "RETURN 1 AS n",
        "CALL { RETURN 1 AS n } RETURN n",
        "EXPLAIN RETURN 1 AS n",
        "SHOW SETTINGS YIELD name RETURN count(name) AS n",
    ],
)
def test_the_plan_gate_admits_reads(db, statement):
    db.execute(statement, read_only=True)


def test_a_read_only_transaction_refuses_writes_until_it_ends(db):
    db.begin(read_only=True)
    assert db.execute("RETURN 1 AS n").fetchone()["n"] == 1
    with pytest.raises(relate.OperationalError) as exc_info:
        db.execute("CREATE (:Probe)")
    assert REFUSAL in str(exc_info.value)
    db.rollback()
    # The mode ended with the transaction: the connection writes again.
    db.execute("CREATE (:Probe)")
    assert count(db) == 1


def test_a_read_only_transaction_commits_and_the_mode_ends(db):
    db.begin(read_only=True)
    db.execute("RETURN 1 AS n")
    assert db.commit() is None
    db.execute("CREATE (:Probe)")
    assert count(db) == 1


def test_begin_without_the_flag_is_a_writable_transaction(db):
    db.begin()
    db.execute("CREATE (:Probe)")
    db.commit()
    assert count(db) == 1


def test_begin_inside_an_open_transaction_is_an_error(db):
    db.begin(read_only=True)
    with pytest.raises(relate.OperationalError):
        db.begin()
    db.rollback()


def test_a_read_only_transaction_under_autocommit_false(db):
    db.autocommit = False
    db.begin(read_only=True)
    with pytest.raises(relate.OperationalError):
        db.execute("CREATE (:Probe)")
    db.rollback()
    db.execute("CREATE (:Probe)")
    db.commit()
    assert count(db) == 1


def test_a_read_only_open_handle_stays_read_only_whatever_the_flag(tmp_path):
    path = str(tmp_path / "store")
    writer = relate.connect(path)
    writer.execute("CREATE (:Probe)")
    writer.close()
    reader = relate.connect(path, read_only=True)
    try:
        # The flag never widens: a write on a read-only handle is refused
        # whether or not the statement is armed.
        with pytest.raises(relate.Error):
            reader.execute("CREATE (:Probe)", read_only=True)
        assert reader.execute("MATCH (n:Probe) RETURN count(n) AS n", read_only=True).fetchone()["n"] == 1
    finally:
        reader.close()
