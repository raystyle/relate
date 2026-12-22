"""The logical memory charge (ADR-0042).

``Connection.memory_usage()`` returns ``(used, limit)``: the live graph and
index logical bytes the ``RELATE_LOGICAL_GRAPH_SIZE_LIMIT`` cap is enforced
on -- not process RSS. A vector costs a 16-byte header plus its packed
payload, so a FLOAT32 vector of ``d`` coordinates is ``16 + 4*d`` bytes.
"""

import relate

DIM = 64
N = 100

conn = relate.connect(":memory:")
before = conn.memory_usage()
print(before)                      # MemoryUsage(used=..., limit=None)
assert before.limit is None        # no cap configured: unlimited

conn.execute(
    "UNWIND range(1, $n) AS i "
    "CREATE (:Doc {id: i, e: vector([x IN range(1, $d) | toFloat(x)], $d, FLOAT32)})",
    {"n": N, "d": DIM},
)
used, _ = conn.memory_usage()
charge = used - before.used
print(charge, "bytes for", N, "vectors")
# The charge covers at least every vector payload (16 + 4*DIM each).
assert charge >= N * (16 + 4 * DIM)

conn.close()
