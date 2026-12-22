### Fixed

- `queryType` (and `relate query --classify`) now matches Neo4j for two
  statement families: a write after a constant-false filter (`MATCH (n) WHERE
  false CREATE (:Z)`) reports `r` instead of `w`, and a `LOAD CSV … RETURN`
  reports `r` instead of `rw`. Writes a row can still reach, `MERGE`,
  `FOREACH`, and `LOAD CSV … CREATE` keep their `w` / `rw` type, and READ-mode
  connections still refuse the dead write.

### Added

- Result metadata now exposes the conservative write-routing flag alongside
  `queryType` across every surface that exposes `queryType`: Rust
  `QueryResult::is_write_routed()`, C ABI `relate_result_is_write_routed`,
  Python `write_routed`, WASM/JS/Swift `writeRouted`, Go/.NET `WriteRouted`,
  and Java `isWriteRouted()`. Callers enforcing read-only gates can check it
  alongside `queryType` to catch constant-false dead writes and read-only
  `LOAD CSV` statements whose `queryType` is `r`.
