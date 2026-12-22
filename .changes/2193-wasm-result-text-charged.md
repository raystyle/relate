### Fixed

- The WASM `execute` and `executeScript` no longer hold a result three more times while building the JSON string: rows are written one at a time into one string, the same bytes as before, and the string is charged against `concurrentLogicalWorkspaceLimit`. A 3-million-row result that took 2 GB of linear memory now takes 0.6 GB, and one that crosses the limit returns the typed `resource limit exceeded` error with a usable handle (ADR-0950).
