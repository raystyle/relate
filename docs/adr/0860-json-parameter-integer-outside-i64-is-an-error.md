---
type: adr
area: engine
claim: d13052a51a96f3bdacab6965500c8402270e3db9
date: 2026-12-09
deciders: Relate maintainers
name: 0860-json-parameter-integer-outside-i64-is-an-error
status: accepted
tags:
  - parameters
  - errors
  - json
title: A JSON parameter integer outside the INTEGER range is an error on every surface
---

# 0860: A JSON parameter integer outside the INTEGER range is an error on every surface

## Context

Every JSON parameter path (CLI `--param`, HTTP, MCP, and the typed
decoders) shares one number decoder. It binds a token that fits `i64` as
INTEGER, rejects a token in `i64::MAX+1 ..= u64::MAX` with `integer
exceeds i64 range`, and binds any larger integer token as a FLOAT. So
`9223372036854775808` is refused while `18446744073709551616` silently
becomes `1.8446744073709552e19`, losing digits with no signal. The
build does not enable serde_json's `arbitrary_precision`, so the
decoder cannot tell `1e20` from `100000000000000000000` once parsed.

## Decision

- A JSON number written as an integer (no fraction, no exponent) that
  does not fit `i64` is rejected on every parameter path with the
  existing `integer exceeds i64 range` error, whatever its magnitude.
  Nothing is bound as FLOAT in its place.
- A number written with a fraction or exponent stays FLOAT.
- serde_json keeps no source token, so the check runs on the JSON text
  before it is parsed, in one helper
  (`relate_model::serde_value::check_integer_tokens`) that every entry
  holding parameter text calls: CLI `--param` and `--fetch-params`,
  `relate::params_from_json` (FFI, WASM), the HTTP Query API and
  transaction bodies, and each MCP message. A value that reaches the
  decoder already parsed keeps the decoder's existing `u64` refusal; an
  integer past `u64` cannot arrive there without having passed an entry
  check.

## Consequences

- The CLI test that pins `x=99999999999999999999` as FLOAT 1e20 changes
  to pin the error.
- A caller that relied on the silent widening writes `1e20` or
  `100000000000000000000.0`.
- Behaviour is identical across the CLI, HTTP, MCP and typed paths.

