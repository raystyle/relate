### Fixed

- `EXPLAIN` and `PROFILE` now name the indexes a multi-key lookup reads: one `(a, b)` target for a composite index the keys cover, and each index joined by `INTERSECT` when separate single-property indexes serve the keys. Before, both cases showed a composite-looking `(a, b)` target. `MERGE` now shows its seek as well.
