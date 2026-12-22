### Fixed

- `MATCH ... WITH ... RETURN ... LIMIT` queries with renamed or expression-projected `WITH` variables (including `MATCH p = ALL (...)` on cyclic graphs) now stream directly into the bounded consumer and halt early instead of materializing unbounded intermediate rows.
