---
type: adr
area: cypher
claim: ccb96b1ad4356f60cfcf0d4d58b48c46a0681fde
date: 2026-12-10
deciders: Relate maintainers
name: 0869-variable-length-bound-may-be-a-parameter
status: accepted
tags:
  - cypher
  - dialect
  - parameters
  - preview
title: A parameter may be a variable-length relationship bound, behind a preview opt-in
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0466-traversal-depth-admission-limit]]"
  - "[[adr/0503-template-keyed-plan-cache]]"
---

# 0869: A parameter may be a variable-length relationship bound, behind a preview opt-in

## Context

`MATCH (a)-[:R*1..$n]->(b)` is refused. Relate reads the `$n` after `..` as the
relationship's property-map parameter and fails `InvalidParameterUse`; a QPP
quantifier `{1,$n}` is a parse error. Callers hard-code the largest bound and
filter afterwards.

Measured on Neo4j 2026.09-community (a fresh container, authentication off),
every form is a syntax error, also under `CYPHER 25`: `*1..$n` and `*$n`
(42N32, "Parameter maps cannot be used in 'MATCH' patterns"), `*$n..$m`
(42I06, invalid input `..`) and `{1,$n}` (42I06, invalid input `$`). So this is a
**dialect extension**: Relate would accept what Neo4j rejects. The maintainer
ruled to keep the feature; the two sub-decisions below (preview gating, NULL)
and the depth-cap reuse are defaults the maintainer can still change.

## Decision

1. **Grammar.** In the legacy bracket form, each bound of `*` may be an integer
   literal or a parameter: `*1..$n`, `*$n` (exactly `n` hops), `*$n..`,
   `*..$n`, `*$lo..$hi`. The quantifier form (`{m,n}`, `+`, `*` postfix)
   keeps its refusal; extending it is a follow-up.
2. **Preview gate (default).** The feature is the preview row
   `varlen-param-bounds` (ADR-0371), a parse-site gate threaded as a
   `ParseOptions` field. Off, the parameter keeps its floor refusal.
3. **Resolve once, at parse.** The parser resolves each bound from the
   statement's bound parameters while it builds the AST, so everything
   downstream sees the literal spelling's tree: the same operator, the same
   validators (ADR-0466's traversal-depth admission limit included), the same
   planning. Nothing declines to the per-row walker.
4. **Value rules**, each a typed error before any traversal, classed like the
   same value as a `LIMIT` operand: an unbound parameter `ParameterMissing`; NULL
   (default: refused, never "unbounded") and any other non-integer
   `InvalidArgumentType`; a negative `NegativeIntegerArgument`; a value past the
   literal's range (`u32::MAX`) `IntegerOverflow`; an upper bound above the
   traversal-depth limit `TraversalDepthExceeded` exactly as an equal literal.
   `0` is valid (`*0..$n` includes the start node).
5. **Plan cache.** A statement whose plan resolved a bound from a parameter is
   not inserted into the plan cache (the admission's insert-eligibility
   predicate, beside the dynamic-operand exclusion): the bound is folded into
   the plan, so a hit would serve one execution's bound to the next. It
   compiles on every run. A cache key that includes the resolved bounds, which
   would restore reuse, is a follow-up.

## Consequences

- Callers pass the bound; one statement text serves every depth.
- A statement using the feature is not portable to Neo4j; the preview gate and
  the docs name it as an extension.
- Statements with a parameter bound pay parse and plan each run.
- `PROFILE` shows the literal spelling's operators for the parameter spelling
  (a plan-shape test pins this across reversed direction and clause `WHERE`).
- Tests: the parser resolves and refuses each value class; the engine runs the
  bound values `0`, in-range, huge, negative, NULL, float, string, boolean,
  above the depth cap and unbound; the gate off keeps `InvalidParameterUse`;
  repeated runs of one text with different bounds never share a plan.

## Alternatives

- Leave as is (Neo4j parity): no divergence, keeps the workaround.
- Accept without a preview gate: faster adoption, but ships a divergence ungated.
- Treat NULL as unbounded: a silent widening of a traversal on a missing value.
- Resolve at lowering, after validation: the validators and the depth limit
  would see a placeholder, so the parameter spelling could diverge from the
  literal's behaviour.
