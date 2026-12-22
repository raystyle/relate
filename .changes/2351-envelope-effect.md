### Added

- cli: `--mode envelope` now reports whether a statement wrote. Every envelope carries `queryType` (before, only beside a plan), the 11 canonical `counters`, and a new `effect` field: `none` when the statement has no mutation, `attempted` when a write ran and changed nothing (the case the stderr "changed nothing" note covers), `applied` when it changed something, a catalog change included. Other output modes, Bolt and the other surfaces are unchanged (ADR-0987).
