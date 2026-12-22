### Notes

- Proposed ADR-1010: every engine specialisation (a path, storage form,
  rung, constant or threshold for one data shape, schema, name, benchmark
  query or dataset size) is declared by an ADR, can be switched off to the
  general path, and is differentially tested on vs off. Benchmark
  vocabulary stays out of engine code, and benchmarks check their answers
  outside the timed loop. AGENTS.md and the stellar review checklist carry
  the rule.
