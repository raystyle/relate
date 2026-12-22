### Fixed

- `EXPLAIN` no longer prices a lookup on several indexed properties at its smallest single-property count: a two-property key such as `{region: …, age: …}` now estimates from the joint selectivity of its terms (47,215 rows before, 8,267 now, 1,507 actual on a 1.6M-node store).
