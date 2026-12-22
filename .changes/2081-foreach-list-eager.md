### Fixed

- `FOREACH` whose list reads the graph (a pattern comprehension or subquery)
  no longer sees writes its own body made for earlier rows: every row's list
  is evaluated before any body write, matching Neo4j.
