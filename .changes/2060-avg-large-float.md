### Fixed

- `avg()` of floats no longer returns `-Infinity` when the running mean's
  intermediate difference overflows although the mean fits in a float:
  `avg([1e308, 1e308, -1e308])` is `3.3333333333333337E307`.
