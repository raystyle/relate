### Fixed

- `CALL { ... }` subqueries with a variable-scope-less importing `WITH` now
  accept identity aliases (`WITH a AS a`), while continuing to reject renaming
  aliases (`WITH a AS b`) and non-variable expressions (`WITH a + 1 AS a`).
