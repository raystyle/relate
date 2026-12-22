### Added

- `SHOW INDEXES` now reports the reads each RANGE, TEXT and POINT index has
  served: `readCount` counts lookups (one per seek, never per row),
  `lastRead` is the time of the latest and `trackedSince` when counting
  began, so `SHOW INDEXES YIELD name, readCount WHERE readCount = 0` finds
  indexes nothing uses (ADR-0957). The counters are in memory and start
  again after a restart.
