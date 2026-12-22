### Fixed

- `localdatetime({date: d, time: null})` now raises `Cannot construct local time
  from: NO_VALUE` (an `ArgumentError`) instead of silently returning midnight,
  matching Neo4j and the existing `datetime` behavior. The same applies to
  `time: localtime(null)` and a missing property used as the time source.
