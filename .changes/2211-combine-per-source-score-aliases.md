### Added

- A hybrid `SEARCH ... COMBINE` source can name its own score with
  `SCORE AS <alias>` (after the source, before `WEIGHT`), under the
  `hybrid-search` preview. The alias is the score that source ranked the
  entity with, `null` when it did not rank it inside its own window; the
  fused list, order and fused scores do not change (ADR-0953).
