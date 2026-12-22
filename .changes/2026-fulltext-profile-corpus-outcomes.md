### Added

- A profiled fulltext `SEARCH` now says how its corpus was served and where
  a build went (ADR-0930): `corpus_cold`, `corpus_rebuilt` and
  `corpus_statement_built` (`FulltextScanCorpusCold`,
  `FulltextScanCorpusRebuilt`, `FulltextScanCorpusStatementBuilt`) split the
  builds into the first build of an index, a rebuild after an edit and a
  build the statement ran for itself, `corpus_documents` counts the documents
  the build processed, and `build_enumerate_ms`, `build_read_tokenize_ms` and
  `build_assemble_ms` (`FulltextScanBuild*Ns` in the plan arguments) give the
  build's time by phase. The keys ride the existing `fulltext_scan` group, on
  a `COMBINE` fulltext source's record too, and read `0` on a warm serve.

### Changed

- The `fulltext_scan` group's `corpus_built` is now the derived sum of the
  three build counters above (`corpus_cold` + `corpus_rebuilt` +
  `corpus_statement_built`), still emitted in the `relate.plan/v1` document
  so readers of the earlier key set are unaffected
  (`FulltextScanCounters::corpus_builds()` in Rust). The plan argument
  `FulltextScanCorpusBuilt` stays the same way; no wire key is removed.
