### Changed

- A fulltext query whose required boolean group cannot match
  (`common AND (missing OR absent)`) now ends before reading any
  posting; `PROFILE` reports `postings_read: 0` and results are
  unchanged.
