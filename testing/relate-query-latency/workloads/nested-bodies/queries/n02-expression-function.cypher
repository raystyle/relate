// n02: an expression-bodied local function (ADR-0813) — expanded into
// the call site, so it should cost what n01 costs; a regression to the
// subquery rewrite shows here as a many-fold jump
// source: IN-HOUSE (2026-12-08), written for the nested-bodies workload over
// the pinned graph-benchmark-ldbc SF0.1 store (Comment.length; see the
// workload README). The five entries compute the same sum over the same
// stream and differ only in the call shape.
// oracle: oracle-sf0.1.json — the single sum row, identical for the five
// status: ok at SF0.1 (1 row, the 151,043-row sum — 2026-12-08 landing run,
// release, reused store; the workload README records the timings)
DEFINE FUNCTION f(x) = x * 2 + 1
MATCH (m:Comment)
RETURN sum(f(m.length)) AS s
