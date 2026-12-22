### Changed

- A fulltext search for exact terms no longer rebuilds the whole index corpus
  after a few property edits; the first hit after an edit is ranked from the
  cached corpus plus the edited documents (about 88 ms to under 0.1 ms on
  300 000 documents for a new or rare term). Results and rankings are
  unchanged. PROFILE reports it as the new `corpus_delta` fact
  (`FulltextScanCorpusDelta`).
