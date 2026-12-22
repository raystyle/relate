### Fixed

- `CREATE (c:L $p)` (and the relationship form) with `$p` bound to null is
  now a type error, as in Neo4j, instead of silently creating an element with
  no properties.
