### Fixed

- `MATCH ... WHERE` predicates that raise a runtime error (such as arithmetic overflow or invalid `point()` arguments) no longer fail on candidates that never complete the full `MATCH` pattern.
