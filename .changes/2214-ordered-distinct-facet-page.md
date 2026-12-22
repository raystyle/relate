### Changed

- `RETURN DISTINCT n.p ORDER BY n.p [SKIP s] LIMIT k` over a RANGE-indexed
  property guarded by `n.p IS NOT NULL` now reads about `s + k` nodes
  instead of the whole label, so a facet picker over 100,000 nodes
  returns its first five values without a scan. Answers are unchanged.
