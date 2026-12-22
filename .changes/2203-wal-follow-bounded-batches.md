### Fixed

- A read-only follower far behind the writer no longer loads the whole WAL
  backlog at once: catch-up now reads and applies it in batches of at most
  1,024 records, so its memory stays flat however long the lag.
