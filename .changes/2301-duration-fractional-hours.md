### Fixed

- A fractional hour or minute in an ISO duration folds as in Neo4j:
  `duration('PT7.999999999H')` answers `PT7H59M59.999996399S` (it was off by
  a nanosecond or two), and a nine-digit fraction beside a very large hour
  count rounds the way Neo4j does.
