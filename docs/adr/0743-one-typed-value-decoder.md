---
type: adr
area: surface
claim: 98275153109a28f2d28df06dcea9678173741d2b
name: 0743-one-typed-value-decoder
status: accepted
tags:
  - http
  - load
  - values
title: One typed-value decoder — the Query API request fold binds the types its tags name
REFERENCES:
  - "[[adr/0181-typed-query-api-wire-for-pull]]"
  - "[[adr/0236-query-api-v2-value-encoding]]"
  - "[[adr/0401-push-into-neo4j-aura]]"
  - "[[adr/0425-typed-request-wire-alignment]]"
  - "[[adr/0706-vector-packed-coordinates]]"
---

# ADR-0743: One typed-value decoder — the Query API request fold binds the types its tags name

## Context

The Query API v2 `{"$type": …, "_value": …}` envelope is spoken by four
sides of this codebase, and they disagree about what a tag means:

- **Pull decode** ([ADR-0181](./0181-typed-query-api-wire-for-pull.md),
  `relate-load`): full fidelity — temporals through `parse_iso`, UUID
  through `uuid_parse`, a Vector through `VectorCoordKind::from_alias`
  and the packed constructor ([ADR-0706](./0706-vector-packed-coordinates.md)).
- **Push encode** ([ADR-0401](./0401-push-command.md), `relate-load`):
  the exact inverse — every engine type re-encodes under its tag.
- **Serve response encode** ([ADR-0236](./0236-query-api-v2-value-encoding.md),
  `relate-http`): full fidelity.
- **Serve request decode** ([ADR-0425](./0425-typed-request-wire-alignment.md),
  `relate-http` `typed_params.rs`): accepts every tag liberally, then
  binds lossy values — every temporal and `UUID` as its ISO/hyphenated
  STRING (a note the module itself recorded: "typed values are built in
  Cypher, e.g. `date($p)`"), and `Vector` as a `LIST<FLOAT>` with
  `coordinatesType` ignored (verified: pushing
  `vector([1,2,3],3,INT8)` through `relate push` into a served remote
  lands `LIST<FLOAT NOT NULL>`; a pushed `datetime()` lands
  `STRING NOT NULL`).

That fourth side breaks a documented contract: `relate push`'s spec
(`docs/api/cli/spec.md`) says every value is a typed parameter "so a
pushed property keeps its Cypher type (`DATE`, `POINT`, `UUID`, …) on
the remote" — true against Neo4j, false against `relate serve`, where
push "succeeds" while silently degrading types. The same loss hits any
typed client of serve: `CREATE (n:T {d: $d})` with a typed `Date`
parameter binds a STRING property. The request decoder also carries
tolerances no other side has: a JSON-number `Integer`/`Float`/Vector
coordinate payload, a `Vector` without `coordinatesType`, the
Relate-only `{coordinates, crs}` Point object folded to a map, and
`str::parse`'s liberal non-finite spellings (`inf`, `INF`, `+Infinity`)
beyond the three every encoder emits.

Two decoders for one vocabulary is also a shape problem: the tag table
exists twice, and the second spelling is where the divergence lives.

## Decision

1. **One decoder, in the `relate` facade.** The tag table — the
   per-tag payload shapes and the engine value each tag binds, items 3–6
   of the ADR-0181 table — moves to the `relate` crate
   (`relate::typed_param_value`, `relate::typed_response_value`, and the
   `TypedValueError` they return, the ADR-0181 `DecodeError` variants
   and Display texts verbatim). The facade already owns the parameter
   folds: `params_from_map_with` exists precisely so "a dialect that
   decodes its own non-JSON shapes" can pass its decoder, and
   `plain_param_value` is the plain dialect's — the typed dialect's
   decoder ships beside them. Both consumers (`relate-http`,
   `relate-load`) already depend on `relate`, and a Rust client of the
   Query API gets the codec as public API. ADR-0181 item 9 kept the
   decoder out of the facade because growing the facade "for one
   surface's need" was the larger change; with two surfaces and a
   client-facing need, that rationale is void.

2. **The two folds keep their positional policies, and only those.**
   `typed_param_value` is the request fold (ADR-0425): an object is a
   typed value only when its keys are exactly `$type` and `_value`; a
   user map stays a map, a plain value folds plain
   (`plain_param_value`), and a non-envelope container recurses — a
   mixed parameters object keeps working. `typed_response_value` is the
   response-wire fold (ADR-0181): an envelope is required at every
   position (`Untagged` otherwise; a string `$type` without `_value` is
   `Malformed`). The shared table recurses `List`/`Map` elements
   through the caller's fold, so the two dialects differ only in
   position policy, never in what a tag means.

3. **The request fold binds the types the tags name.** Temporal tags →
   `parse_iso` under the ADR-0181 kind (`OffsetDateTime` and
   `ZonedDateTime` share the one `datetime` kind) → `Value::Temporal`;
   `UUID` → `uuid_parse` → `Value::Uuid`; `Vector` → the wire's six
   `coordinatesType` names resolved through the inverse of
   `query_api_name` (`from_query_api_name` — a wider `from_alias`
   spelling such as `INTEGER8` answers HTTP 400 on a real server, and
   `FLOAT16`/`BFLOAT16` have no wire name), each coordinate parsed as
   the declared kind, packed through `pack_decoded_values` into
   `Value::vector` — the one canonical constructor, so an
   out-of-kind-range integer fails at decode
   ([ADR-0706](./0706-vector-packed-coordinates.md)). A malformed
   payload is a 400 naming the tag, never a value of whatever type the
   payload happened to carry.

4. **Payload shapes converge on ADR-0181 items 4–6.** `Integer`,
   `Float`, and Vector coordinates are JSON strings — a JSON number
   under a typed request content type is now a 400 naming the tag
   (plain `application/json` requests still bind numbers, exactly as
   before). A `Point` is the EWKT string; the Relate-only
   `{coordinates, crs}` object → map fold is deleted, matching the
   response side's deletion ([ADR-0236](./0236-query-api-v2-value-encoding.md)):
   the tag says Point, so anything else is malformed, never a silent
   map. A `Vector` requires its string `coordinatesType`.

5. **Non-finite Float spellings tighten to the documented three** —
   `"NaN"`, `"Infinity"`, `"-Infinity"`, what `float_text` and every
   real encoder emits — then any string that parses to a finite `f64`.
   `str::parse`'s liberal aliases (`inf`, `INF`, `+Infinity`) and a
   decimal that overflows to infinity (`1e999`) are malformed. The code
   now matches ADR-0181 item 4's recorded text ("recognized first");
   a typed non-finite `Float` parameter still binds its float under the
   three spellings (the behavior the request fold already had), and the
   pull side tightens identically (no real encoder emits the aliases —
   both decoders accepted them by `str::parse` accident).

6. **One error contract.** `TypedValueError` carries the ADR-0181
   variants and Display texts verbatim (`unsupported typed value
   {tag:?}`, `malformed {tag} value: {detail}`, `untagged value …`,
   plus a `Plain` variant for the request fold's plain-leaf failures).
   The HTTP 400 message is `parameter <name>: <display>` — the plain
   fold's prefix shape; relate-http's two bespoke refusal texts
   ("graph entities cannot be query parameters", "not accepted as a
   parameter") collapse into the unified display. `TypedWireError`
   wraps it with the element id and property key exactly as before, so
   the pull failure messages are unchanged.

7. **Coverage.** The pull decoder's fixture pins are unchanged (they
   now exercise the facade fold); the facade ships its own unit and
   doctest coverage; relate-http pins typed `Date`/`UUID`/`Vector`/
   `Duration` parameters binding engine types (via `valueType()` and
   the typed response echo) and the tightened 400s; and a CLI e2e test
   pushes the typed store into a served remote and asserts the served
   properties keep their Cypher types — the A/B that found the bug.

The push encoder (`relate-load/src/push/wire.rs`) stays push-local: its
refusals (FLOAT16/BFLOAT16 coordinate kinds, non-finite coordinates) are
push's own policy and its tag spellings already ride `WireTag` and
`query_api_name`. Moving the encode table beside the decode table is a
later decision if a third speaker appears.

## Alternatives considered

- **Fix only the relate-http table (keep two decoders).** Rejected: the
  second table is the bug's habitat — this is the second time the two
  decoders disagree — and one policy with two spellings will diverge
  again (the code-shape rule: one canonical helper per policy).
- **`relate-http` depends on `relate-load`'s decoder.** Rejected: the
  server importing the loader/push client is the wrong direction, and
  it drags `ureq`/`base64`/`relate-parser`/`relate-splitter` into
  serve's dependency tree. The codec is not load's; load is merely its
  first consumer.
- **Home the table in `relate-core` (or `relate-model`).** Rejected:
  the envelope tag vocabulary is Query API protocol, not engine value
  codec — `relate-core`'s charter is values, errors, IDs, config, and
  `relate-model` cannot see `parse_iso`/`uuid_parse`/`pack_decoded_values`
  (the dependency runs the other way). The facade already carries the
  sibling folds and every constructor the table needs.
- **A new shared surface crate (the `relate-serve`/`relate-auth`
  pattern).** Rejected: one ~200-line decoder with two consumers does
  not justify a crate, a manifest, and boundary rules.
- **Tighten the request dialect to envelope-required** (reject plain
  parameters under a typed content type). Rejected: unverified against
  the real server, and it breaks hand-written mixed parameters for zero
  type-fidelity gain — a plain value binds plain, no type is lost. The
  leniencies that lose types (numbers-as-numbers, the legacy Point
  object, the liberal spellings) are the ones this decision removes.

## Consequences

- A typed request parameter keeps its Cypher type end to end:
  `relate push` into a served remote lands `DATE`, `UUID`, `VECTOR`
  (coordinate kind intact) and every temporal as its engine type; the
  push spec's contract is true against serve. `RETURN $d` under a
  typed request echoes the same tag it arrived under.
- Breaking, typed request dialect only (the project is pre-publish):
  a JSON-number `Integer`/`Float` payload, a number Vector coordinate,
  a `Vector` missing `coordinatesType`, the legacy `{coordinates, crs}`
  Point object, a liberal non-finite spelling, and every
  temporal/UUID-bind-as-STRING all become 400s naming the tag. Plain
  `application/json` requests, MCP parameters (plain, ADR-0425 item 3),
  the response encoder, Accept negotiation, and Bolt are unchanged.
- The pull side is unchanged for every captured fixture payload; the
  liberal float aliases tighten there identically (one spelling).
- The facade's public API grows `typed_param_value`,
  `typed_response_value`, and `TypedValueError` (rows in
  `docs/api/rust/spec.md`; doctests are the examples).
  `relate-load`'s `DecodeError` is replaced by the facade type — same
  variants, same Display — and `TypedWireError::error` carries it;
  `decode_value` is no longer load's own.
- ADR-0181's decoder text and ADR-0425's "today's decoder, unchanged"
  note are superseded by this decision's shared table (see their Later
  references notes).

## Later references

[ADR-0759](./0759-tostring-float-java-double-text.md) gives `toString()`
of a float, and of a point's coordinates, a second renderer beside
`float_text` in the same module — Java's `Double.toString` form, for
Neo4j parity. Item 5's spellings are unchanged, and `float_text` keeps
"never scientific notation" for every surface this decision names.

[ADR-0858](./0858-non-finite-float-infinity-rendering.md) brings
`CypherValue::Display`, `wire::json_f64`, and `.mode cypher` onto item 5's
`float_text` as well, removing the last `Inf`/`-Inf` exception.
