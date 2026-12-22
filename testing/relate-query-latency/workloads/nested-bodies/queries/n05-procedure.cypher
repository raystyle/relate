// n05: a local procedure called per row — a CALL over a CALL, two nested
// passes and two ticks per row
// source: IN-HOUSE (2026-12-08), written for the nested-bodies workload over
// the pinned graph-benchmark-ldbc SF0.1 store (Comment.length; see the
// workload README). The five entries compute the same sum over the same
// stream and differ only in the call shape.
// oracle: oracle-sf0.1.json — the single sum row, identical for the five
// status: ok at SF0.1 (1 row, the 151,043-row sum — 2026-12-08 landing run,
// release, reused store; the workload README records the timings)
DEFINE PROCEDURE p(x) {
  RETURN x * 2 + 1 AS v
}
MATCH (m:Comment)
CALL p(m.length) YIELD v
RETURN sum(v) AS s
