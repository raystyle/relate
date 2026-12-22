# Bug corpus (ADR-0995)

Reviewed plain files, never compiled into a product: one directory per fixed
bug under `bugs/<ID>/` with a `bug.toml` manifest and an `inject.patch` (or
`revert.patch` for the static lane). Pull request numbers only, no tracker ids.
Tooling: `cargo xtask corpus` (see `testing/xtask/README.md`). The corpus data
arrives with the pilot slice; this directory is empty until then.

## Writing a patch

- A switch patch consults `corpus_on!("<ID>")` and marks reach or trigger with
  `corpus_reach!` / `corpus_trigger!`. Inside `relate-core` the macros are in
  textual scope; in every other crate spell the path:
  `relate_core::corpus_on!("<ID>")` (`#[macro_export]` places the macros at the
  crate root). The lint accepts both spellings.
- A trigger condition has no side effect (no assignment, `&mut`, or mutating call).
