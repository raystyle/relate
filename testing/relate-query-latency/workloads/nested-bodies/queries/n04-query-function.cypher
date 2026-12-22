// n04: a query-bodied local function (ADR-0382 rewrite) — a COLLECT over a
// CALL, two nested passes and two ticks per row. The body keeps a WITH
// clause on purpose: a body that is one RETURN ... LIMIT 1 is the
// expression-bodied function and is expanded into the call site (ADR-0924),
// which is what n02 measures
// source: IN-HOUSE (2026-12-08), written for the nested-bodies workload over
// the pinned graph-benchmark-ldbc SF0.1 store (Comment.length; see the
// workload README). The five entries compute the same sum over the same
// stream and differ only in the call shape.
// oracle: oracle-sf0.1.json — the single sum row, identical for the five
// status: ok at SF0.1 (1 row, the 151,043-row sum — 2026-12-08 landing run,
// release, reused store; the workload README records the timings)
DEFINE FUNCTION f(x) {
  WITH x AS y
  RETURN y * 2 + 1 AS v LIMIT 1
}
MATCH (m:Comment)
RETURN sum(f(m.length)) AS s
