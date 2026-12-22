---
type: adr
area: engine
claim: 072d3581492542f0fd4a01a70d0df29e055ce7a9
date: 2026-12-21
deciders: the maintainers
name: 0983-switchable-internal-invariant-checks
status: accepted
tags:
  - ci
  - perf
  - testing
  - xtask
title: Internal invariant checks can be switched off in test builds behind a non-default cfg; shipped builds keep every check
REFERENCES:
  - "[[adr/0104-cargo-feature-bundles]]"
  - "[[adr/0253-test-profile-opt-level]]"
  - "[[adr/0257-query-input-limits]]"
  - "[[adr/0462-value-nesting-depth]]"
  - "[[adr/0825-formal-verification-query-engine-invariants]]"
  - "[[adr/0959-unsafe-code-policy-gate]]"
  - "[[adr/0963-clippy-lint-policy-and-expect-baselines]]"
  - "[[adr/0964-named-verification-invariants]]"
---

# 0983: Internal invariant checks can be switched off in test builds behind a non-default cfg; shipped builds keep every check

## Context

The storage, write-path and executor crates carry internal invariant
checks, whose failure means an engine bug, beside boundary checks: caps,
validation of untrusted input, guards around `unsafe`, meter budgets. Proof
work ([ADR-0825](./0825-formal-verification-query-engine-invariants.md),
[ADR-0964](./0964-named-verification-invariants.md)) aims to replace some
invariants, but the provers are early, so shipped builds keep every check.
Two questions can be answered first: what the internal checks cost in a
release-like build, and whether anything silently relies on one firing.

Two independent classifications of the sites shape the design. Only a
boolean assertion has an off form; the roughly 270 value-position `expect`,
`unwrap` and `unreachable!` sites have none but undefined behaviour and stay
proof targets. Some conditions mutate state. Release builds drop
`debug_assert!` ([ADR-0253](./0253-test-profile-opt-level.md) keeps it in
tests): those sites carry reliance data, not cost data.

## Decision

1. **One non-default cfg, read once.** `relate_unchecked_invariants` is a
   rustc `--cfg`, never a Cargo feature. `relate-core`, the lowest crate
   every in-scope crate depends on, reads it into one constant the macros
   consult, so no build is mixed, and is declared in the workspace
   check-cfg list ([ADR-0963](./0963-clippy-lint-policy-and-expect-baselines.md)).
2. **A second acknowledgement.** The cfg alone is a `compile_error!` unless
   a second, test-only cfg, `relate_unchecked_invariants_acknowledged`, is
   set too; docs call it unsupported, test-only.
3. **The macros.** `invariant!` and `invariant_eq!`, with `debug_` forms,
   replace the matching assertion site by site. By default each expands to
   exactly that assertion: same message, location and debug/release
   presence; a message is mandatory. Under the cfg a site is a plain no-op,
   its condition type-checked but not evaluated — never
   `unreachable_unchecked`, which makes an engine bug undefined behaviour.
   The cfg only switches checks off; a debug-only site never enters a
   release build.
4. **Forbidden uses**, enforced per PR by a new xtask `check-invariants`
   beside `check-unsafe` ([ADR-0959](./0959-unsafe-code-policy-gate.md)):
   use outside allow-listed modules (decoders, the VFS, the WAL scan, the
   markdown loader, the value-depth and token-ledger modules, surfaces,
   extensions and testing are denied); use in or around `unsafe`; a
   condition with a side effect (`&mut`, assignment, a mutating call — a
   false positive takes a `let`, never an exception); cap or budget words
   in the message; the cfg names anywhere but the invariant module, lint
   table, lane, gates document and xtask — never `.cargo/config.toml`, a
   build script, a release or publish workflow, or a Dockerfile.
5. **Release-artifact witness.** Under the cfg, `relate-core` links a
   `#[used]` marker. The release and dry-run workflows fail any artifact
   (CLI, FFI library, wheel module, wasm) holding it, and `check-package`
   asserts the packaged crates build without the cfg.
6. **Protected, never switchable:** caps and budgets
   ([ADR-0257](./0257-query-input-limits.md),
   [ADR-0462](./0462-value-nesting-depth.md), the WAL payload cap, meter
   charging); checks that keep a cap correct; re-validation of untrusted
   input — bytes, query text, filesystem listings, host values — even after
   an earlier pass (defence in depth); `unsafe` guards and their siblings;
   side-effecting conditions; the experimental Vortex store.
7. **The allow-list is the intersection.** A site switches only if both
   classifications call it an internal, pure, boolean invariant reading no
   untrusted input and guarding no `unsafe`; anything unproven stays
   protected. Of 154 jointly classified sites, 33 switch (27
   release-shipped, 6 debug-only), 19 stay protected (all 8 disagreements
   among them) and 102 have no off form. The executor's debug-only sites,
   seen by one classification only, wait for a second; the facade's three
   plan-rendering assertions are out of scope.
8. **The test lane** runs weekly and on dispatch, never per PR, never a
   gate: a cold build in its own target directory, outside the per-PR cache
   keys, adding the cfg through `CARGO_TARGET_<triple>_RUSTFLAGS` with the
   target pin and linker flags kept (bare `RUSTFLAGS` replaces both). Under
   a timebox it diffs per-test outcomes against a checks-on run of the same
   commit: pass→fail is reliance, pass→hang a check acting as a loop bound,
   fail→pass a false invariant; message-pinning tests are ignored, counted.
9. **Cost** is measured weekly or by hand, never gated: an interleaved
   on/off query-latency A/B in the release-semantics profile plus
   single-thread instruction counts; assertions duplicating a kept bounds
   check are the control group.
10. **Caps keep their gates**, run with checks on; the unchecked lane runs
    the memory-oracle and cap-boundary suites too: any on/off difference
    there is a misuse finding.

## Follow-up: side-effect-free conditions

Four checks mutate state in their condition: the executor's two
property-count assertions (slot remove and subtract), the `relate-core`
value-depth check (writes a thread-local memo) and the token-ledger
re-entry guard (replaces a borrow flag). Each becomes a mutation statement
plus an assertion on its result, then is re-classified; the ledger guard
stays protected as an `unsafe` guard, the depth check as cap-correctness.
The subtract also runs when a checkpoint load replaces rows of overlapping
legacy parts; it is correct only if every span worker of a part merges its
counts before the next part starts, which is unproven, so it stays
protected after its split.

## Alternatives considered

- **A Cargo feature.** Unification lets any dependent enable it for the
  whole build, `--all-features` would test the unchecked engine, and it
  would sit in published manifests, one step from a bundle
  ([ADR-0104](./0104-cargo-feature-bundles.md)). Rejected.
- **Switching debug assertions only.** No cost data. Rejected.
- **`unreachable_unchecked` under the cfg.** Undefined behaviour. Rejected.
- **Leaving the checks as they are.** A prover would replace checks blind.

## Consequences

- Shipped builds are unchanged; a conversion PR shows a flat latency A/B.
- A new in-scope assertion is `invariant!` when internal, `assert!` with a
  boundary comment when protected; when unsure, protected.
- Behind panic-to-error boundaries (FFI, Python) a bug becomes a wrong
  result under the cfg; hence research-only, for a weekly cold build. The
  hottest invariants are `expect`s the switch cannot reach: expect reliance
  data more than speed.

## Migration

One PR per slice, each off `main`: (1) macros, both cfgs, tests under
both, `check-invariants`, the lint entry and the core sites (the
property-count splits landed on their own); (2) the release witness and `check-package` evidence; (3)
executor release-shipped sites, after a masked re-scan, since a scan that
skips all code after a file's first test item undercounts; (4) executor
debug-only sites, after their second classification; (5) storage,
write-path and facade sites; (6) the weekly lane and its outcome diff.
Deferred: integer overflow checks as a separate lane dimension, and
re-classifying the split side-effecting checks.

## Later references

Section 8 describes the weekly lane's comparison as a diff of per-test
outcomes between a checks-on and a checks-off run of the same commit. The
lane implements it as a committed, shrink-only list of expected failures
(`scripts/unchecked-invariants-expected-failures.txt`). The checks-on run of
the same commit is main's normal CI, where these tests pass, so the list is
the stricter equivalent: it additionally fails when a listed test stops
failing, and it needs no second full run. An entry is removed only together
with the change to its site. The lane's usage and the rules for adding and
removing an entry are in
[`docs/testing/invariant-checks.md`](../testing/invariant-checks.md).
