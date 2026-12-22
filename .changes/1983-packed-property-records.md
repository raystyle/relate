### Changed

- Node properties are now stored as one packed, key-sorted record per node
  version instead of a per-node map, and read through borrowed views
  (ADR-0909). A Pokec-sized store opens in about 6% less memory (7.9 GB to
  7.4 GB resident); queries and results are unchanged, and checkpoint and
  WAL formats are untouched.
