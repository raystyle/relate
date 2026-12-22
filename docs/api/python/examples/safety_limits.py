"""Safety limits are environment variables, read when a connection opens.

Run:
    python docs/api/python/examples/safety_limits.py
"""

import contextlib
import os

import relate

# The most one range() builds under the 256 MiB default: 2**28 bytes at 32 B
# per element is 8_388_608, and the cap refuses a value of exactly that size.
ELEMENTS = 8_388_607
QUERY = f"RETURN size(range(1, {ELEMENTS + 1})) AS n"


@contextlib.contextmanager
def scoped_env(name, value):
    """Set one variable (or clear it, for ``None``) around a ``connect()``."""
    saved = os.environ.pop(name, None)
    try:
        if value is not None:
            os.environ[name] = value
        yield
    finally:
        os.environ.pop(name, None)
        if saved is not None:
            os.environ[name] = saved


# Default 256 MiB cap: the statement is refused with a DataError.
with scoped_env("RELATE_EXPRESSION_MEMORY_LIMIT", None):
    conn = relate.connect(":memory:")
try:
    conn.cursor().execute(QUERY)
    raise SystemExit("expected the default expression cap to refuse the range")
except relate.DataError as e:
    assert e.kind == "MemoryLimitExceeded", e

# Set the variable before connect(); the new connection opens with it, and
# keeps it after the variable is restored.
with scoped_env("RELATE_EXPRESSION_MEMORY_LIMIT", "1gb"):
    raised = relate.connect(":memory:")
cur = raised.cursor()
cur.execute(QUERY)
assert cur.single()["n"] == ELEMENTS + 1

# The traversal cap is an explicit-bound admission limit, also read at open.
with scoped_env("RELATE_MAX_TRAVERSAL_DEPTH", "10"):
    capped = relate.connect(":memory:")
try:
    capped.cursor().execute("MATCH (a)-[:NEXT*1..11]->(b) RETURN count(*) AS c")
    raise SystemExit("expected the traversal cap to refuse an 11-hop bound")
except relate.ProgrammingError as e:
    assert "TraversalDepthExceeded" in str(e), e
print("ok")
