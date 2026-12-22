### Added

- Stores export as `.rl` bundle bytes: Rust's `Database::export_bundle()` and
  the WASM build's `db.exportBundle()` (a `Uint8Array`) return the exact
  container bytes a file, an upload or `clone` reads back, from any
  handle — in-memory, OPFS or the read-only bundle view. The image keeps
  the source store's own checkpoint codec, the one `clone` keeps, so a
  store already on the JSON codec exports a browser-openable image
  directly, while a Parquet-codec source still republishes with
  `relate clone --to-snapshot-format json` for the browser. The cut
  includes commits past the last checkpoint, excludes an open transaction,
  and writes nothing.
