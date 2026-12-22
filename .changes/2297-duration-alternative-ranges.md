### Fixed

- The datetime-style duration spelling (`P0001-12-31T23:59:59`) rejects a
  month past 12, a day past 31, an hour past 24 and a minute or second past
  60, as in Neo4j; it normalised them before (`P0001-13-01` answered two
  years and a month).
