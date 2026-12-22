### Changed

- A fulltext search for one absent exact term no longer rebuilds the whole
  index corpus after a few property edits; the first such search after an
  edit drops from rebuild cost to a posting lookup. Results and rankings
  are unchanged.
