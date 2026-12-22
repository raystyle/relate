### Changed

- A consumer that answers `BatchFlow::Stop` while the rows of an already
  committed auto-commit write replay no longer gets `query cancelled`: the
  rows not yet sent are discarded and the call returns `Ok` with the
  summary, its `bookmark` set and the write durable, as Neo4j answers a
  `DISCARD` after the commit. A read-only statement is still cancelled by
  `Stop` (ADR-0923).
