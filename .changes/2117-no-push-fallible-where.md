### Fixed

- Chained `MATCH` / passthrough `WITH` queries no longer raise runtime errors on non-matching candidates when a later `WHERE` clause contains a fallible expression referencing an earlier binding (such as `a.v + 1 > 0` or `1 / a.v > 0`).
