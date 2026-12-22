### Fixed

- `INSERT` now rejects a dynamic label or relationship type (`INSERT
  (c:$('City'))`, `INSERT (a)-[:$('KNOWS')]->(b)`, including `$all(...)` and
  `$any(...)`) with a syntax error (`Invalid input '$', expected an
  identifier.`), as Neo4j does; `CREATE` and `MERGE` keep accepting them.
