// n01: the control — the expression written inline, no call at all: the
// stream and the sum, so the other four entries read as call overhead
// source: IN-HOUSE (2026-12-08), written for the nested-bodies workload over
// the pinned graph-benchmark-ldbc SF0.1 store (Comment.length; see the
// workload README). The five entries compute the same sum over the same
// stream and differ only in the call shape.
// oracle: oracle-sf0.1.json — the single sum row, identical for the five
// status: ok at SF0.1 (1 row, the 151,043-row sum — 2026-12-08 landing run,
// release, reused store; the workload README records the timings)
MATCH (m:Comment)
RETURN sum(m.length * 2 + 1) AS s
