### Fixed

- `NOT` in expression position and `DISTINCT` after `RETURN` or `WITH` now
  parse and execute as variables when no operand expression or return item can
  follow them (ADR-1005).
