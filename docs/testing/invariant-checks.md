# Invariant checks

Internal and unsupported. This page is the only documentation of the
switchable invariant macros ([ADR-0983](../adr/0983-switchable-internal-invariant-checks.md));
they are `#[doc(hidden)]` in `relate-core` and not part of any public
surface.

## What they are

`invariant!`, `invariant_eq!`, `debug_invariant!` and `debug_invariant_eq!`
(in `relate_core::invariant`) replace `assert!`, `assert_eq!`,
`debug_assert!` and `debug_assert_eq!` at internal-invariant sites, where a
failure means an engine bug. A message is mandatory. In every shipped and
default build each expands to exactly the assertion it replaces: same
message, same panic location (the caller's line), same debug or release
presence. A debug-only site never enters a release build.

A research test build can switch them off with two rustc cfgs, never Cargo
features:

| cfg | Meaning |
| --- | --- |
| `relate_unchecked_invariants` | Switch the checks off. A site becomes a plain no-op; its condition is type-checked but never evaluated. Never `unreachable_unchecked`. |
| `relate_unchecked_invariants_acknowledged` | Required beside the switch; without it the build fails with a `compile_error!`. Test-only. |

The cfgs are read once, into `relate_core::invariant::CHECKS`. They are
declared in the workspace `unexpected_cfgs` check-cfg list. They never
appear in `.cargo/config.toml`, a build script, a release or publish
workflow or a Dockerfile; `check-invariants` fails any file outside the
invariant module, the root manifest and the xtask that names them (prose
is exempt). The weekly test lane that uses them comes in a later slice.

## The weekly unchecked lane

`.github/workflows/unchecked-invariants.yml` runs weekly (Sundays 02:20 UTC)
and on dispatch (`gh workflow run unchecked-invariants.yml --ref BRANCH`),
never per PR and never a merge gate. It is research evidence for the
switchable checks: which tests rely on one. Locally:
`bash scripts/unchecked-invariants-lane.sh`.

What it does, in one script:

1. Builds the xtask and the `relate-core` test binary by default, and
   asserts `cargo xtask check-invariants --artifact` exits 0 on it.
2. Builds the tests of `relate-core`, `relate-executor` and `relate` with
   both cfgs in a cold target directory of its own (the workflow's cache
   step is off, so no per-PR key is read or written). The cfgs are added to
   the host's `CARGO_TARGET_<triple>_RUSTFLAGS`, keeping what it holds (the
   mold flag, the x86-64 pin); a bare `RUSTFLAGS` would replace the config's
   pin. It then asserts the same scan exits 1 on the unchecked build's
   `relate-core` test binary, so a lane that silently built default code
   cannot pass.
3. Runs the tests under the nextest `unchecked` profile (`.config/nextest.toml`):
   two retries (a pass on a retry is reported as flaky), a per-test kill after 5 x 120 s, reported as a timeout, so a
   check acting as a loop bound fails the lane instead of hanging it, and
   `--no-fail-fast`, so every failure is collected.
4. Diffs the failing set with `scripts/unchecked-invariants-expected-failures.txt`
   through `scripts/unchecked_invariants_compare.py` (the nextest JUnit file
   in, three sorted sets out, deterministic): red on a failure not on the
   list, on a listed test that passes, is skipped or is absent, on any
   timeout (listed or not), and on a run with fewer than
   `UNCHECKED_MIN_TESTS` tests.

The list holds the tests that fail by design: each asserts that a switched
check fires (`#[should_panic]` on the check, or on its message). It only
shrinks. To remove an entry, change the site (the check goes plain, or the
test goes) in the same change; to add one, a switched site was converted
whose test pins it: the conversion PR adds the entry with its reason, the
lane's own run showing the failure. Never add an entry for a failure that
is not a check firing.

Scope: the three crates that carry every converted site and its tests;
widen `UNCHECKED_PACKAGES` once a conversion lands elsewhere. Budget and
env: the script header and the workflow (`timeout-minutes`).

Not diffed against a checks-on run of the same commit (ADR-0983 section 8
describes that wider comparison): the committed list stands for the
message-pinning tests, and the CI test lanes already carry the checks-on
result.

## The release witness

A build with both cfgs embeds a fixed 32-byte marker
(`RELATE-UNCHECKED-INVARIANTS-v1` and two NUL bytes, the `WITNESS` static in
`invariant.rs`), and a default build never does: the static is compiled only
under the switch. `#[used]` alone does not keep a static in a linked
binary, so under the switch `invariant::witness()` reads it through
`black_box` and the off branch of every switched site calls `witness()`;
any artifact that contains a switched site therefore contains the marker.
The default `witness()` is empty, so default codegen is unchanged.

Releases are proven free of the cfg by looking for those bytes (known blind spot: the release workflow's static check that each required group matches an upload name cannot see the `cli` job's `${{ matrix.artifact }}` upload, which matches any text, so the `relate-darwin-*` and `relate-windows-*` groups pass it by that wildcard):

- `cargo xtask check-invariants --artifact FILE...` fails when a named file
  carries the marker (or the bug-corpus build marker `RELATE_BUG_CORPUS_BUILD`, which
  only a tree materialized by `cargo xtask corpus` embeds, ADR-0995) and errors on a missing or unreadable one. It searches
  bytes, so a wheel or `.tgz` is unpacked first: `scripts/witness_scan.sh DIR [GROUP...]`
  does that, fails when a required artifact group is absent or the
  directory is empty, and is the body of the `witness-scan` composite action. The release workflow's
  `artifact-witness` job runs it over the CLI binaries, the FFI libraries,
  the wheels, the wasm package and the npm packages, and gates the tag; the
  heavy dry-run tier runs the same composite over the extension the sdist
  install builds.
- `scripts/check-package.sh` refuses (exit 1, naming the variable) when
  `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_RUSTFLAGS` or a
  `CARGO_TARGET_<triple>_RUSTFLAGS` names the cfg, and in `--verify` mode
  (the heavy dry-run tier's crates-closure leg) byte-scans the
  `relate-core` rlib cargo built from its archive; an absent rlib is an
  error. `scripts/tests/test_check_package_env.sh` covers the refusal.
- `cargo xtask check-package` applies the same refusal and scans the
  extracted `relate-core` rlib through the same scanner. No CI lane runs
  that command today, so it is covered by unit tests only.

The tests compile `invariant.rs` directly with `rustc` (no workspace
build): the default build carries no marker and passes the scan, a build
with both cfgs carries it and fails the scan, the switch alone fails to
compile.

## What may switch

A site is switchable only when both independent classifications call it an
internal, pure, boolean invariant that reads no untrusted input and guards
no `unsafe`; anything unproven stays a plain `assert!`. Never switchable:
caps and budgets, checks that keep a cap correct, re-validation of
untrusted input, `unsafe` guards, conditions with side effects, and the
experimental Vortex store. Only boolean assertions have an off form;
`expect`, `unwrap` and `unreachable!` sites stay.

## `cargo xtask check-invariants`

Per-PR, in the lint stage. Violations print as `<file>:<line>: <reason>`:

1. Calls only in the allowed crates (`relate-core`, `relate-executor`,
   `relate-storage`, `relate-write-local`, the `relate` facade), and not in
   the denied modules: decoders and codecs, the VFS, the WAL, snapshot
   loading, the value-depth module, the token ledger, the Vortex store. A
   policy entry no file matches is stale and fails.
2. Never in a `const` context, nor in or around `unsafe` (an `unsafe` fn,
   an `unsafe` block in the fn, an impl or trait holding `unsafe`).
3. A side-effect-free condition: no assignment, `&mut`, macro other than
   `matches!`, or call of a mutating method (`remove`, `insert`, `push`,
   `pop`, `take`, `fetch_*`, `compare_exchange*`, ...). The closure type
   check also rejects `&mut` capture and moves. A false positive takes a
   `let` before the call, never an exception.
4. No cap word in the message: cap, budget, quota, limit, meter, charge,
   exceeds (whole words, any case). That check stays a plain assertion.
5. A call inside another macro's body cannot be scanned and fails.

`cargo xtask check-invariants --inventory` prints every production
assertion site (`<crate> <file>:<line> <macro> <release|debug> <fn>
<unsafe-nearby|->`), reading the module tree and skipping `cfg(test)`
items. It is classification input for a conversion slice, never a list and
never a failure.

`--artifact FILE...` replaces the tree check with the release witness
search above (exit 1 on a carrying file, 2 on an unreadable one).

## Adding a site

1. Confirm both classifications call it switchable (the rules above).
2. Replace the assertion with the matching macro, keeping the message
   verbatim; add the file to the allowed set only through the policy in
   `testing/xtask/src/invariants/mod.rs`.
3. Run `cargo xtask check-invariants` and the crate's tests.

Tests: the default behaviour is pinned in `invariant_tests.rs`; the xtask
compiles `invariant.rs` with `rustc` under no cfg, both cfgs and the switch
alone (`cargo test -p xtask`).

## Executor sites kept always-on

The executor's release-shipped assertions that stay plain `assert!` or
`assert_eq!`, each with the reason it was not switchable:

| Site | Reason |
| --- | --- |
| `overlay/redo_log.rs` `restore_cursor` | A rollback cursor past the log would silently keep applied ops: a wrong result when off; no covering proof. |
| `exec/clause_arms.rs` `exec_create`, `exec/bulk/run.rs` `collect_delete_targets` | A disagreeing pairing would silently truncate in a `zip`: a wrong result when off; no covering proof. |
| `graph/pair_postings.rs` `post` | A negative id would silently enter a persisted posting table: a wrong result when off; no covering proof. It is the table's one entry guard; `Slot::one`'s copy of the same check is redundant behind it and switchable. |
| `exec/chunk.rs` `NullBitmap::get`, `NullBitmap::set` | Index-bounds guards on a per-row read and write: off, an out-of-range row inside the last word reads or sets a silent wrong bit; no covering proof. |
| `span_table.rs` span grow | Growing a dead span would silently overlap other nodes' adjacency: a wrong result when off; a proptest is not a proof, so no covering proof. |
| `exec/ctx.rs` strategy check | The message carries a cap word, and off silently drops the planned strategy. |
| `graph/constraint_keys/seams.rs` before-image checks (two) | Off lets a wrong before-image silently corrupt the constraint key map; a type-level fix is ticketed elsewhere. |
| `exec/chunk.rs` `Chunk::from_rows` | No production caller; off silently mis-assigns columns. |
| `exec/call/mod.rs` `project_row` | A `QueryResult` is built at many sites and the `zip` silently truncates when off. |
| `exec/fulltext/corpus_build.rs` `build_parallel` | A concurrency protocol across helpers: silently wrong index statistics when off. |
| `exec/shortcut_common.rs` `grouped_row` | Silent wrong result when off; no covering proof. |
| `eval/bytecode.rs` batch-row bounds (four) | The messages say a value exceeds `BATCH_ROWS`: a cap, and caps never switch. |
| `ctx.rs` `at_clause_offset` | The message says the offset exceeds the part length: a cap word, so it stays a plain assertion. |
| `vector_popcount.rs`, `vector_similarity/widen.rs` | Beside `unsafe`; never switchable. |
| `graph/property_counts.rs` | Mutating conditions, split and protected (see the ADR follow-up). |
| `graph/vortex_store.rs` | The experimental Vortex store is excluded. |
| `const` assertions | A const context has no off form. |

## Executor sites converted (slice 3b)

Each is pure, takes no untrusted input and sits clear of `unsafe`; the proof
that the check holds in every default build is named.

| Site | Proof |
| --- | --- |
| `graph/prop_store.rs` `PropStore::point_batch` default, `point_batch_through` (length pairing) | Every caller sizes `out` from `ids` in the same call. |
| `graph/prop_store.rs` `point_batches_through` (`kids`/`outs` count, per-buffer length) | The one caller builds one buffer of `ids.len()` slots per key. |
| `fulltext_corpus.rs` `TermPostings::push_doc` | The one production caller (`exec/fulltext/corpus_build.rs`) passes one run from `tokens.chunk_by(..)`, and `chunk_by` never yields an empty slice whatever the text. |
| `exec/chunk.rs` `encode_column` null arm | `classify()` proves every untyped value is null; pinned by the `typed_kind`/`typed_slot` tie test and the proptest in `chunk_tests.rs`. |
| `exec/chunk.rs` `Chunk::from_columns` | Both production callers build the names and the columns from one list and push one value per column per row. |
| `exec/fulltext/corpus_build.rs` `assemble` | Field alignment is established by the one `field_chunks(detail)` helper. |
| `exec/fulltext/delta.rs` `CorpusDelta::build` | `fresh` comes from `field_chunks`, and the corpus is keyed by `FulltextCorpusKey::from_detail`, which includes `properties`. |
| `exec/frontier/frontier.rs` `run_with_halt` | `shaped_for` is a wiring tag; with the check off no behaviour changes. |
