### Fixed

- A built-in call whose argument has a provably wrong type (`log('a')`,
  `sum('a')`, `type(1)`, `round(1.5, 'a')`, …) is now refused at compile time
  with `Type mismatch: expected … but was …`, even when no row reaches it (an
  empty `UNWIND`, a never-taken `CASE` branch). The math family, `atan2`,
  `isNaN`, `sum`/`avg`/`stDev`/percentiles, `round`'s precision and mode,
  `type` and `last` previously failed only per row.
