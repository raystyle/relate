### Fixed

- A null-valued key of a `date`/`time`/`localtime`/`datetime`/`localdatetime`
  constructor map counts as specified and takes the unit's default, as in
  Neo4j: `date({year: null})` is `0000-01-01`, while `date({year: 2024, day:
  null})` and `localtime({hour: 1, second: null})` are rejected. A null
  `date`, `time`, `datetime` or epoch source key is rejected on every kind.
