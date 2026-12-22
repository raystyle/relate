### Fixed

- WASM: opening with `concurrentLogicalWorkspaceLimit` trapped the instance on
  the first statement (admission read a clock `wasm32` does not have). Statements
  now run under the limit, and one that exceeds it fails with the typed
  `resource limit exceeded` error instead of killing the instance.
