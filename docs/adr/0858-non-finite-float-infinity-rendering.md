---
type: adr
area: surface
claim: c74549bd85249526631e8205227907be0fea4a93
date: 2026-12-09
deciders: Relate maintainers
name: 0858-non-finite-float-infinity-rendering
status: accepted
tags:
  - output
  - values
title: Non-finite floats render as Infinity and -Infinity across Display and wire JSON
REFERENCES:
  - "[[adr/0239-format-flag-spelling-and-toon-mode]]"
  - "[[adr/0280-inf-nan-variable-semantics]]"
  - "[[adr/0743-one-typed-value-decoder]]"
  - "[[adr/0759-tostring-float-java-double-text]]"
---

# ADR-0858: Non-finite floats render as Infinity and -Infinity across Display and wire JSON

## Context

[ADR-0743](./0743-one-typed-value-decoder.md) item 5 established `float_text`
(`relate-model/src/value/float_text.rs`) as the engine's one float-text
vocabulary — spelling the three non-finite `f64` values as `NaN`, `Infinity`,
and `-Infinity` — and every engine-side text form (`relate_core::Value`
display and literal, Query API v2 plain and typed `Float` responses, EWKT
point text, the tagged JSON codec, and `toString()` via
[ADR-0759](./0759-tostring-float-java-double-text.md)) already emits those
three spellings.

One legacy split remained: `CypherValue`'s `Display` implementation
(`relate-model/src/value.rs`) formatted infinities as `Inf` and `-Inf` instead
of calling `float_text`. Because `wire::json_f64` (`relate-model/src/wire.rs`)
followed `CypherValue::Display` ([ADR-0280](./0280-inf-nan-variable-semantics.md)
item 3), every surface reading `Display` or the canonical JSON wire — CLI
`table`, `markdown`, `csv`, `json`, `jsonl`, `envelope`, `toon`
([ADR-0239](./0239-format-flag-spelling-and-toon-mode.md)), WASM wire
envelopes, and C FFI JSON wire — rendered `5.0 / 0.0` as `Inf` and
`-5.0 / 0.0` as `-Inf`, disagreeing with Neo4j (which renders `Infinity` /
`-Infinity` / `NaN`), with Cypher's own `toString()`, with HTTP Query API v2,
and with `.mode cypher` (which carried a duplicate `cypher_float_literal`
copy of `float_text` to emit `Infinity` / `-Infinity`).

## Decision

1. **`CypherValue::Display` delegates `CypherValue::Float` to `float_text`.**
   Non-finite floats render as `NaN`, `Infinity`, and `-Infinity`; finite
   floats keep the exact same decimal rendering (shortest round-tripping
   decimal with `.0` on integral values, never scientific notation).
2. **`wire::json_f64` delegates non-finite floats to `float_text`.**
   Non-finite floats encode on the canonical JSON wire as `"NaN"`,
   `"Infinity"`, and `"-Infinity"` instead of `"NaN"`, `"Inf"`, and `"-Inf"`,
   superseding [ADR-0280](./0280-inf-nan-variable-semantics.md) item 3.
   Every surface routed through `CypherValue::Display` or `wire::json_f64`
   (table, markdown, csv, json, jsonl, envelope, toon, WASM envelopes, C FFI
   JSON wire) moves in one step.
3. **Remove duplicate float-rendering copies.** `.mode cypher`
   (`surfaces/relate-formatter/src/cypher.rs`) deletes its local
   `cypher_float_literal` helper and calls `relate_model::value::float_text`
   directly; the HTTP Query API v2 plain-JSON encoder
   (`surfaces/relate-http/src/v2_json.rs`) drops its non-finite workaround
   branch and delegates directly to `wire::json_f64`.
4. **Other surfaces and decisions are unchanged.** Binary transports (Bolt
   PackStream `f64`, C ABI `relate_value_float`, Python/JS/Java/Go/Swift
   native doubles), `toString()` (`java_double_text`,
   [ADR-0759](./0759-tostring-float-java-double-text.md)), and
   [ADR-0280](./0280-inf-nan-variable-semantics.md) items 1, 2, 4, and 5
   (keyword resolution semantics and the `DELETE` diagnostic) are unaffected.

## Alternatives considered

- **Change only CLI table/CSV formatting, keeping `"Inf"`/`"-Inf"` on the
  JSON wire.** Rejected: splits table/CSV from JSON/JSONL/envelope/TOON,
  re-introducing the exact drift [ADR-0280](./0280-inf-nan-variable-semantics.md)
  rejected and keeping a second non-finite vocabulary beside `float_text`.
- **Keep `"Inf"`/`"-Inf"` everywhere and document the divergence.** Rejected:
  `Inf`/`-Inf` disagrees with Neo4j, with Cypher `toString()`, with HTTP
  Query API v2, and with JavaScript/Java float spellings, and was retained
  in [ADR-0280](./0280-inf-nan-variable-semantics.md) only to match the
  pre-existing `CypherValue::Display` output.

## Consequences

- Every text and JSON surface renders `5.0 / 0.0`, `-5.0 / 0.0`, and
  `0.0 / 0.0` uniformly as `Infinity`, `-Infinity`, and `NaN` (quoted as JSON
  strings in `json`, `jsonl`, `envelope`, `toon`, and wire envelopes).
- Breaking wire change for consumers parsing `"Inf"` / `"-Inf"` strings from
  JSON wire output (acceptable pre-1.0, recorded in the CHANGELOG). Native
  language clients (JavaScript, Python, Java, Go, Swift) read `f64` directly
  from the C ABI and are unaffected.
- `float_text` in `relate-model/src/value/float_text.rs` is now the single
  float-text renderer across the entire workspace (with `java_double_text`
  beside it solely for `toString()`,
  [ADR-0759](./0759-tostring-float-java-double-text.md)).
- [ADR-0280](./0280-inf-nan-variable-semantics.md),
  [ADR-0239](./0239-format-flag-spelling-and-toon-mode.md), and
  [ADR-0743](./0743-one-typed-value-decoder.md) carry Later references notes
  pointing here.
