### Added

- `EXPLAIN` and `PROFILE` now show an estimated row count on `EagerAggregation`, `DISTINCT` and `LIMIT` operators that sit directly over a node-only `MATCH` (or over another estimated projection), priced from the grouping keys' distinct counts. A grouping over an expanding `MATCH` still shows none.
