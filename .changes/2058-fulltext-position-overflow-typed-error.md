### Fixed

- A fulltext field whose token positions would pass `u32::MAX` no longer
  panics the index build: it is refused with the typed capacity error
  (`CapacityKind::FulltextPositions`), which names the structural bound and
  advises splitting the text across properties (ADR-0938).
