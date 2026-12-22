### Changed

- WASM: added a two-layer physical memory backstop polled at the existing
  1,024-tick cancellation boundary (ADR-0975). Configured
  `concurrentLogicalWorkspaceLimit` is now enforced against real live heap
  allocation growth per statement, unconfigured `wasm32` handles default to a
  512 MiB per-statement live-bytes delta ceiling (`wasm-default-memory-limit`;
  raise via `options.concurrentLogicalWorkspaceLimit` for larger single-statement
  writes), and a 1.5 GiB linear-memory growth backstop
  (`wasm-linear-memory-limit`) refuses runaway growth cleanly before
  `memory.grow` traps with `RuntimeError: unreachable`.
