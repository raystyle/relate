### Added

- `SHOW INDEXES` now reports the reads each FULLTEXT index has served, as it
  does for RANGE, TEXT and POINT indexes: `readCount` counts `SEARCH` and
  `db.index.fulltext.query*` calls (one per query, never per posting or row)
  (ADR-0957).
