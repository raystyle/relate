### Changed

- An exact vector `SEARCH` restricted to a small `id(n) IN $ids` or
  `n IN $nodes` list now scores only those ids that belong to the indexed
  label instead of the whole label; answers are unchanged.
