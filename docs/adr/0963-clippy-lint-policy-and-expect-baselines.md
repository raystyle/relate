---
type: adr
area: infra
claim: e90a60564db197511c3fa43287a27a28bb0f9651
date: 2026-12-20
deciders: the maintainers
name: 0963-clippy-lint-policy-and-expect-baselines
status: accepted
tags:
  - ci
  - lints
  - xtask
title: Clippy lints come from one workspace table, waivers are `#[expect]` with a reason, and the waiver count only shrinks
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0959-unsafe-code-policy-gate]]"
---

# ADR-0963: Clippy lints come from one workspace table, waivers are `#[expect]` with a reason, and the waiver count only shrinks

## Context

The review lanes keep reporting a class of findings a compiler can find
without a model: a clone of a reference-counted pointer that hides the
cost, a flag set that wants an enum, an unsafe block with no stated
contract. Across the last 120 merged pull requests the Rust review lane
produced 67 fixed findings of medium severity or above, and most of its
classes map to a named Clippy lint. CI runs Clippy with `-D warnings`, but
only the default lints; the restriction and pedantic lints that carry the
rest were off, and there was no workspace lint table and no `clippy.toml`.

Turning a lint on in a codebase this size means existing sites must not
block unrelated changes, and a baseline that can grow defeats the lint.
The repository already ratchets mechanical invariants with shrink-only
lists ([ADR-0103](./0103-engine-surfaces-testing-layout.md),
[ADR-0555](./0555-operators-stream-rows-never-accumulate.md)) and gates
unsafe code structurally
([ADR-0959](./0959-unsafe-code-policy-gate.md)).

Measured on production code (`--lib --bins`, toolchain 1.99.1, default
features), the baseline sizes are:

| lint | sites | | lint | sites |
|---|---|---|---|---|
| `arithmetic_side_effects` | 3,047 | | `map_err_ignore` | 212 |
| `wildcard_enum_match_arm` | 932 | | `allow_attributes_without_reason` | 160 |
| `expect_used` | 861 | | `allow_attributes` | 154 |
| `unreachable_pub` | 496 | | `cast_sign_loss` | 139 |
| `option_if_let_else` | 429 | | `let_underscore_must_use` | 118 |
| `needless_pass_by_value` | 354 | | `panic` | 105 |
| `cast_possible_truncation` | 311 | | `too_many_lines` | 101 |
| `redundant_closure_for_method_calls` | 246 | | `unreachable` | 89 |
| `unwrap_used` | 210 (17 in the storage, transaction and surface crates) | | |

Feature-gated experimental code (the `vortex-store` feature and the
standalone vortex lab crate) is not compiled by the default-feature lanes,
so none of these counts include it.

## Decision

**One lint table.** The root `Cargo.toml` carries `[workspace.lints.clippy]`
beside the rustc table, and every member opts in with `[lints] workspace =
true`. A crate-local lint table is not used. A lint enters the table only
when its baseline is small enough to review and a defect class that review
actually reports stands behind it.

**Test code.** A root `clippy.toml` sets `allow-unwrap-in-tests`,
`allow-expect-in-tests` and `allow-panic-in-tests`, so the test-only
population of those lints is not a baseline.

**Waivers are `#[expect]`.** An existing violation is excused in place by
`#[expect(clippy::lint, reason = "...")]` on the smallest enclosing item.
Because rustc reports an expectation whose lint no longer fires, a fixed
site fails the build until its waiver is deleted. The baseline therefore
shrinks by construction; the count check below stops it growing.

**The count ratchet.** `cargo xtask lint-baseline` counts every
`#[expect(clippy::...)]` attribute, keyed by crate and lint, whether or not
the lint is one this table names: any `#[expect]` is a waiver, and counting
all of them stops waivers drifting onto unratcheted lints. The counts are
committed in `testing/xtask/lint-baseline.txt`. The gate reads that file at
the merge base and fails any key whose count rises and any new key, and
fails a count that falls below its recorded value until the file is
lowered, so the file is the baseline and never a ceiling with slack. It
shares the merge-base reading and tracked-source plumbing of the code-shape
gate rather than carrying a second copy.

**Adopted now.**
1. Lints with no production site, denied with no baseline: `ptr_arg`,
   `todo`, `unimplemented`, `missing_safety_doc`, `transmute_ptr_to_ptr`,
   `needless_range_loop`, `explicit_counter_loop`, `needless_return`,
   `single_match`, `manual_unwrap_or_default`, `unwrap_or_default`,
   `inefficient_to_string`, `wildcard_in_or_patterns`, `too_many_arguments`.
2. Lints with fewer than about 30 production sites: `clone_on_ref_ptr`,
   `implicit_clone`, `struct_excessive_bools`, `fn_params_excessive_bools`,
   `redundant_type_annotations`, `large_stack_arrays`,
   `match_wildcard_for_single_variants`, and the two unsafe lints
   `undocumented_unsafe_blocks` and `multiple_unsafe_ops_per_block`
   (concentrated in the C ABI crate). Sites a suggestion could fix were
   fixed; the rest carry a waiver.

**Not adopted: nursery lints.** `redundant_clone`, `cognitive_complexity`,
`needless_collect`, `transmute_undefined_repr` and `large_stack_frames`
stay out: nursery lints are not stable across toolchain pins, and the
workspace pins one.

**Not adopted: `expect_used`.** The code-shape rules sanction `expect` with
an invariant message over a silent fallback; denying it would push authors
back toward the pattern the rules forbid.

**Scheduled follow-ups** (production counts at adoption):
- `allow_attributes_without_reason` (160) and `allow_attributes` (154), so
  every waiver is an `#[expect]` that explains itself;
- `unwrap_used` and `panic` denied as crate-root attributes in the storage,
  write-local, FFI, Bolt, HTTP, MCP, Python, WASM and CLI crates (17 and 0
  sites); a lint that applies to part of the workspace cannot live in the
  table, because a crate inheriting it cannot override one lint;
- `cast_possible_truncation` and `cast_sign_loss` in the storage and codec
  crates (about 35 sites), and `map_err_ignore` (212),
  `let_underscore_must_use` (118) and `unreachable` (89) workspace-wide;
- postponed until their baselines are reconsidered: `arithmetic_side_effects`
  (3,047), `wildcard_enum_match_arm` (932), `unreachable_pub` (496, which
  belongs with a module-level layer check) and `too_many_lines` (101).

Dropped as style with no defect class behind it: `option_if_let_else` (429),
`needless_pass_by_value` (354), `redundant_closure_for_method_calls` (246).

**Excluded: experimental Vortex code.** The `vortex-store` feature code and
the standalone vortex lab crate are outside the table and the ratchet: the
lab crate does not inherit the workspace table, and no waiver is added for
a site that only appears with Vortex features on. The re-entry condition is
that when Vortex is activated, it joins the table and the ratchet.

## Alternatives considered

- **`#[allow]` baselines.** Rejected: an `#[allow]` that stops applying
  stays forever, so the baseline never shrinks on its own.
- **One central list of file and lint.** Rejected: it drifts from the code
  on every refactor, while an in-place `#[expect]` moves with its item and
  fails when stale.
- **Deny everything workspace-wide at once.** Rejected: thousands of sites
  would be waived en masse, which records nothing.
- **Per-crate lint tables.** Rejected: the set would be restated in each
  crate and drift.

## Consequences

- A new clone of a reference-counted pointer, flag-set struct, unsafe block
  without a stated contract, or other table lint is a build failure before
  any review.
- The `#[expect]` population is the burn-down list. At adoption the table
  adds about 290 waivers, most of them in the C ABI crate.
- The review lanes can be told not to report what these lints cover; that
  prompt change is separate.
- The count gate lands as its own change on the shared ratchet plumbing;
  until it does, the waiver count is held by review.
