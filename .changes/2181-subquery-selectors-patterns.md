### Fixed

- `EXISTS { ... }` and `COUNT { ... }` bare-pattern shorthands now accept path
  selectors, path modes, and named path variables without a leading `MATCH`
  (e.g. `EXISTS { SHORTEST 1 (a)-->+(b) }`, `COUNT { pt = (a)-[]->(b) }`).
