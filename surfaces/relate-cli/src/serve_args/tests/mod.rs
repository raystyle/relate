//! `serve` argument tests, split by policy (the LABS-392 parse/orchestration
//! split applied one level down): `unbound` owns the unbound-surface flag
//! policy and its table, `grammar` owns the surface and network grammar,
//! and `store` the store and engine knobs' value parsers and once-only
//! folds. Each file stays well under the repo's 1k-line budget as new
//! serve knobs land.
//!
//! Every submodule reaches the parse grammar through `crate::serve_args` and
//! the CLI's test argument builder through `crate::args`.

mod grammar;
mod store;
#[cfg(any(feature = "http", feature = "mcp"))]
mod unbound;
