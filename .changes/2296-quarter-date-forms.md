### Fixed

- Quarter dates with a dash or a day of the quarter now parse, as in Neo4j:
  `date('2024-Q1')`, `date('2024-Q2-45')` (2024-05-15) and the compact
  `date('2024Q145')`, also in `localdatetime` and `datetime`. Only the bare
  `2024Q1` form was accepted before.
