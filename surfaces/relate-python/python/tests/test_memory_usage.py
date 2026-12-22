"""``Connection.memory_usage()`` -- the logical memory charge (ADR-0042)."""

import pytest

import relate

DIM = 32
N = 50


def test_empty_store_is_unlimited_and_small():
    conn = relate.connect(":memory:")
    usage = conn.memory_usage()
    assert isinstance(usage, relate.MemoryUsage)
    assert usage.limit is None
    assert usage.used >= 0
    used, limit = usage  # the named tuple unpacks like the Rust pair
    assert (used, limit) == (usage.used, usage.limit)


def _vector_store(kind):
    conn = relate.connect(":memory:")
    base = conn.memory_usage().used
    conn.execute(
        f"UNWIND range(1, $n) AS i CREATE (:Doc {{e: vector([x IN range(1, $d) | toFloat(x)], $d, {kind})}})",
        {"n": N, "d": DIM},
    )
    return conn.memory_usage().used - base


def test_charge_grows_by_at_least_each_vector_payload():
    charge = _vector_store("FLOAT32")
    assert charge >= N * (16 + 4 * DIM)


def test_float64_charges_more_than_float32():
    assert _vector_store("FLOAT") > _vector_store("FLOAT32")


def test_deleting_returns_the_charge():
    conn = relate.connect(":memory:")
    base = conn.memory_usage().used
    conn.execute("CREATE (:Doc {s: $s})", {"s": "x" * 4096})
    grown = conn.memory_usage().used
    assert grown >= base + 4096
    conn.execute("MATCH (d:Doc) DELETE d")
    assert conn.memory_usage().used < grown


def test_closed_connection_raises():
    conn = relate.connect(":memory:")
    conn.close()
    with pytest.raises(relate.ProgrammingError):
        conn.memory_usage()
