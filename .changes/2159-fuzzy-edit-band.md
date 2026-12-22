### Changed

- Full-text fuzzy terms (`term~1`, `term~2`) compute edit distance over the
  diagonal band only, about 2.5x faster per candidate term on long terms;
  distances and ranking are unchanged. Reported by JayYun98 (#2110).
