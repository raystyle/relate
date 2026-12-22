# Integration-test binaries

Cargo builds every file directly under a crate's `tests/` as its own test
binary, and each one statically links the whole engine. In a local debug
build that is roughly 450 MB and several seconds of linking per file. So
`relate/relate` and `surfaces/relate-cli` keep their shareable test files
in one shared binary each: `tests/integration/`, built from
`tests/integration/main.rs`. Files that must stay separate (the rules
below) remain their own binaries directly under `tests/` — for `relate`
that is 30 files, for `relate-cli` none.

## Running one file's tests

The file name is now a module path inside the `integration` binary:

```bash
cargo test -p relate --test integration clone::
```

```bash
cargo test -p relate-cli --test integration e2e_bundles::test_one_shot_query_runs_in_every_bundle -- --exact
```

## Adding a test file

Put it in `tests/integration/` and add a `mod <name>;` line to
`tests/integration/main.rs`. The shared helpers are reached as
`use crate::common;` (relate) or `use crate::support;` (relate-cli), not
re-declared with `mod`. The `every_file_is_declared` test — a call into
`relate_test_support::assert_every_file_is_declared`, the guard's one
home — fails if a file in the directory has no `mod` line, because an
undeclared file would otherwise never compile or run.

Put it directly in `tests/` instead, as a binary of its own, when sharing
a process with the other tests would change what it tests. Under plain
`cargo test` a binary's tests run as threads of one process:

- it sets the process-wide preview opt-in: `RELATE_PREVIEW` is read once
  per `Database::open`, and `set_preview_once` (directly or through
  `common::ontology::preview_ontology`) sets it for the whole process — a
  permanent `Once`, never restored. Only setters stay out: with none in
  the shared binary its process never carries the variable, so
  closed-gate fixtures (`assert_preview_closed`) and per-connection
  opt-ins (`OpenOptions.preview`, `common::fixtures::gated_connection`,
  `common::ontology::options`) share it safely. Prefer the per-connection
  opt-in for a new enabled-side test, so it can join the shared binary. A
  CLI test that passes the variable to a spawned child only (`with_envs`)
  sets nothing in its own process and shares too.
- it mutates the process environment: `set_var`, the pattern-engine switch
  (`open_with_engine`, `for_each_engine`), `EnvRestore`, the bulk-batch
  window (`BatchEnv`), or a pinned `common::env_seam::EnvSeamWindow`. `Database::open` reads these variables, so a sibling
  test would observe the change — including one that opens a `Database`
  directly instead of through `common::env_seam`.
- it samples process-wide state, such as RSS. Such a file holds exactly one
  test (`open_peak_rss_churn.rs`): two tests in one process would add their
  peaks together. That one is also `#[ignore]`d and runs nightly (see
  [`cadences.md`](cadences.md)), since the RSS peak is not reproducible.
- it re-executes its own test binary as a child.
- it uses the test crate root as its own (`crate::` paths, `#[path]`
  submodules), as `constraint_validation.rs` does.
- it must also compile on its own outside this tree. `golden_stores.rs`
  is copied into old release checkouts (`testdata/stores/README.md`).

`scripts/merge-test-binaries.py <crate-dir>` applies these rules with a
conservative text scan — comments are blanked first, so a rule named in
prose does not keep a file separate — and
moves the files that pass. The files kept for a reason no scan can see are
recorded in the script's `KEEP_ALWAYS` table, so a bare re-run
(`scripts/merge-test-binaries.py relate/relate`) reproduces the committed
layout. The move is idempotent, so
re-running it after new files land directly in `tests/` folds in the
shareable ones.

The committed `main.rs` files are the generator's output, byte for byte —
generated, not editable: `scripts/tests/test_merge_test_binaries.py` (the
`test-merge-test-binaries` Makefile target, a `test-scripts` member) fails
if either drifts from what the script renders, and it also holds the layout
invariant (a bare re-run moves nothing; no merged file would be kept
separate). The `review-scripts-test` workflow runs it when a file directly
under either crate's `tests/` changes, so a new top-level file that could
share fails there instead of landing as a separate binary. Change the generator, not `main.rs`.

Under nextest (one process per test — the CI bundle lanes), the merge
does not change how tests are isolated at runtime.

The `meter_oracle` binary (a counting `#[global_allocator]`) is described in
[`memory-meter-oracle.md`](memory-meter-oracle.md).

The `plan_work_fuzz` binary (a counting `#[global_allocator]`, one measuring
`#[test]`) is the planning-work fuzzer of
[ADR-0978](../adr/0978-deterministic-planning-work-fuzzing.md); its nightly
lane is in [`cadences.md`](cadences.md).
