---
type: adr
area: surface
claim: 3c0d3bdeb274a790c28242b27a9bb9c7911d78e3
date: 2026-12-10
deciders: the maintainers
name: 0882-explain-plan-reports-cypher-version-25
status: accepted
tags:
  - observability
  - result-metadata
title: The wire plan reports Cypher language version 25, in `version` and in the representation header
REFERENCES:
  - "[[adr/0002-cypher-25-semantic-target]]"
  - "[[adr/0046-cypherlite-parser-memorydb-runtime]]"
  - "[[adr/0357-plan-summary-placement-and-neo4j-plan-args]]"
  - "[[adr/0359-single-plan-renderer-at-the-boundary]]"
  - "[[adr/0365-http-query-api-v2-plan-node-shape]]"
---

# ADR-0882: The wire plan reports Cypher language version 25, in `version` and in the representation header

## Context

The root of every `EXPLAIN`/`PROFILE` wire plan carries two statements of
the Cypher language version: the `version` arg and the first line of the
`string-representation` arg (`Cypher <v>`). Both come from one constant,
`relate_model::plan_wire::CYPHER_VERSION`, whose value is `"5"`
([ADR-0357](./0357-plan-summary-placement-and-neo4j-plan-args.md) named it
"the Cypher language version" of the openCypher 5 front-end of
[ADR-0046](./0046-cypherlite-parser-memorydb-runtime.md)).

The engine's semantic target is Cypher 25
([ADR-0002](./0002-cypher-25-semantic-target.md)) and the parser accepts
exactly one language version: a `CYPHER 25` preamble parses, and
`CYPHER 5` is refused (`UnsupportedCypherVersion: 5 is not a valid option
for cypher version. Valid options are: 25`). Checked on a built `relate`:
`EXPLAIN RETURN 1` and `CYPHER 25 EXPLAIN RETURN 1` both report
`version` `"5"` and the header `Cypher 5`. A plan therefore names a
language the statement did not run under.

The reference does not say `5`: a live Neo4j 2026.09.0 reports `Version`
`"25"` and the header `Cypher 25` for `EXPLAIN RETURN 1` and for
`CYPHER 25 EXPLAIN RETURN 1`, and `dbms.components()` lists the Cypher
versions `["5", "25"]` it can run. Tools that read Neo4j-shaped plans read
this field to learn the language of the statement.

## Decision

1. The wire plan reports the language version the statement ran under.
   Relate runs exactly one, so `CYPHER_VERSION` is `"25"`: the root `version`
   arg is `"25"` and the representation header is `Cypher 25`. The two stay
   one constant, so they cannot disagree.
2. `CYPHER 5` stays a refusal. The constant is not a second, selectable
   language: a future second version would make the value come from the
   statement's resolved language, which is a later decision.
3. The planner and runtime identity args (`planner`, `runtime`, their
   `-impl` and `-version` args) are unchanged: they name this engine's own
   planner and runtime, not a Cypher version.
4. This replaces the single sentence of ADR-0357 that fixes `version` at
   `5`; the rest of ADR-0357 and ADR-0359 stands.

## Alternatives considered

- **Keep `5`.** Rejected: it names a language the engine refuses and
  diverges from the reference's plan for the same statement.
- **Report the product or planner version in `version`.** Rejected: that
  is what `planner-version` and `runtime-version` already carry, and the
  reference's `version` is the language version.
- **Derive the value from the statement's resolved language now.**
  Rejected for now: there is one language, so a per-statement value has
  nothing to vary over; one constant is the whole truth until a second
  version is admitted.

## Consequences

- The value is visible on every surface that carries the plan: the CLI JSON
  modes, Bolt result metadata, HTTP and MCP. A client that pinned `"5"` or
  the `Cypher 5` header now reads `"25"` / `Cypher 25`; no client decoder in
  the repository pins it.
- The pins move with the constant: the Bolt plan-metadata tests and the
  Python driver smoke test, the `plan_tree` example, the golden plan JSON in
  the CLI spec, and the constant's own doc comment. The HTTP plan-shape
  example of [ADR-0365](./0365-http-query-api-v2-plan-node-shape.md) keeps
  its recorded text; this ADR is the current statement of the value.
- A user-facing changelog entry records the change.
