### Fixed

- `MATCH` followed by `UNWIND` or `FOR` now streams batches directly through the
  generator into downstream aggregations, `ORDER BY ... LIMIT` windows,
  `DISTINCT` sinks, `FINISH`, and un-ordered `SKIP`/`LIMIT` pages instead of
  materializing all matched rows upfront, avoiding expression memory limit
  failures on large path enumerations.
