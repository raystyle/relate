### Fixed

- Cypher regular expressions now match Java `Pattern` semantics for inline
  Unicode flags and Java-specific syntax: `(?i)`, `\w`, `\d`, `\s`, `\b`, and
  POSIX classes default to ASCII unless `(?u)` or `(?U)` is active, and
  constructs such as `(?x)`, `(?>…)`, `\h`/`\v`/`\X`/`\Z`/`\G`, octal and
  control escapes, `\p{In…}`, `\p{Is…}`, and `\p{java…}` now compile and match
  accordingly.
