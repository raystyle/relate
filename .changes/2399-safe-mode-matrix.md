### Changed

- Safe mode's whole-store-write guardrail now tracks data-flow provenance in the
  planner's clause-level semantic validation instead of matching one clause
  shape (ADR-1009). Writes (`DELETE`, `DETACH DELETE`, `SET`, `REMOVE`, and
  `MERGE … ON CREATE/ON MATCH SET`) targeting entities derived from an
  un-narrowed `MATCH`/`OPTIONAL MATCH` (nodes or relationships), a dynamic
  label/type `$(…)`, a procedure `YIELD`, or an unmodeled function are refused
  with `SafeModeViolation` through any chain of `WITH`, `UNWIND`, `FOREACH`,
  `CALL`, `UNION`, `Conditional`, `NEXT`, or expressions. Stores opened without
  `--safe` are unaffected.

### Notes

- Safe mode is now pinned statement by statement (ADR-0477, ADR-0849, ADR-1009):
  a checked-in matrix of refusals and admissions (with 0 remaining bypasses)
  and an on/off invariance check proving every statement safe mode admits
  answers as it does with safe mode off. `make safe-invariance` runs the check
  over whole Gherkin corpora on demand.
