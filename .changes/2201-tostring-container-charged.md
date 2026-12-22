### Changed

- `toString()`, `toStringOrNull()` and `toStringList()` of a list, map or graph value now count the rendered text against the per-expression memory cap, so a container whose display string exceeds the cap is refused instead of producing an unbilled result string. Scalars and results under the cap are unchanged.
