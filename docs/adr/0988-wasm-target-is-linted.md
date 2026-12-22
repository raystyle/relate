---
type: adr
area: infra
claim: 88bf9b8479e45cd8278ecb78851b5e51c866abee
date: 2026-12-21
deciders: the maintainers
name: 0988-wasm-target-is-linted
status: accepted
tags:
  - ci
  - clippy
  - wasm
title: The wasm32 target is linted by clippy, not only type-checked
REFERENCES:
  - "[[adr/0963-clippy-lint-policy-and-expect-baselines]]"
---

# ADR-0988: The wasm32 target is linted by clippy, not only type-checked

## Context

The all-features workspace lint (ADR-0963) compiles for the host target. The
wasm bindings keep their browser-only code behind `cfg(target_arch =
"wasm32")` (the whole of `relate-wasm`'s binding layer and its
`wasm_bindgen_test` suites, and the wasm branches of `relate-storage`), so
no lint lane ever sees it. The `wasm` stage ran `cargo check` for the
target, which type-checks but applies no lint and does not build the wasm
test targets. A change to that code was reviewed by hand only.

## Decision

1. The `wasm` stage runs `cargo clippy -D warnings` for
   `wasm32-unknown-unknown` in place of the two `cargo check` commands:
   the engine crates that carry wasm32 code (`relate`, `relate-executor`, `relate-core`, `relate-parser`, `relate-storage`, libs only), and `relate-wasm --lib --tests` (so the
   `wasm_bindgen_test` suites compile and lint). `relate-storage`'s tests
   are excluded: a dev dependency does not build for wasm32.
2. Clippy reuses the `check` artifacts, so the stage adds no separate build;
   measured warm, the two invocations take about 22 s.
3. Feature-gated code stays covered by the host all-features lane; a combined
   wasm32 all-features lane is not added (the only wasm feature is the
   test-only `trap-probe`, linted by the stage that builds it).

## Consequences

- Lints that fire only in wasm32 code (an unused `mut` from a `&self`
  conversion, a dead helper) fail the PR instead of the next local build.
- The stage needs the clippy component in the polyglot image; it is the same
  toolchain the other Rust stages use.
