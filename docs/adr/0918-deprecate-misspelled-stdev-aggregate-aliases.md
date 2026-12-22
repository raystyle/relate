---
type: adr
area: cypher
claim: 4e14816f617db89e418f2e3a5da3ac2dd7c1eaf3
name: 0918-deprecate-misspelled-stdev-aggregate-aliases
status: accepted
tags:
  - dialect
  - functions
  - observability
title: Deprecate the misspelled `stdev_pop`/`stdev_samp` aggregate spellings onto the GQL standard pair
REFERENCES:
  - "[[adr/0363-query-notifications]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0873-graduate-gql-stddev-spellings]]"
---

# ADR-0918: Deprecate the misspelled `stdev_pop`/`stdev_samp` aggregate spellings onto the GQL standard pair

## Context

The standard-deviation aggregates carry four accepted snake_case alias
spellings. Two of them — `stdev_pop` and `stdev_samp` — are misspellings:
the `stdev` stem drops the `d` of *deviation*, and no reference release
or standard registers them. The other two are the GQL standard names
`stddev_pop` and `stddev_samp`, graduated into the default dialect by
[ADR-0873](./0873-graduate-gql-stddev-spellings.md) as the spellings "GQL
users write first". The misspelled pair has no such anchor: it exists
only because the aggregate alias table once admitted it, and every call
silently executes as `stDevP`/`stDev`.

The deprecation machinery already exists on both sides. The function
registry's `deprecated_by` marks a catalog row deprecated exactly when it
names a replacement ([ADR-0497](./0497-catalogue-corpus-alignment.md)),
`SHOW FUNCTIONS` renders the `isDeprecated`/`deprecatedBy` cells from it,
and the statement-scoped query notifications
([ADR-0363](./0363-query-notifications.md) decision 5) resolve every
function call site against it, raising one `01N01`
`FeatureDeprecationWarning` per occurrence of a deprecated name — `id()`
today.

But the notification detector never sees an alias call's authored
spelling. The front end's lowering rewrites every alias spelling to its
display spelling before the IR exists (`stdev_pop` → `stDevP`), so the
plan the detector walks names the display spelling, which is not
deprecated. Marking the two rows `deprecated_by` alone would make
`SHOW FUNCTIONS` report a deprecation no query notification ever raises.

## Decision

1. **Mark the pair deprecated.** The registry's `stdev_pop` and
   `stdev_samp` rows carry
   `deprecated_by = stdDev_pop` / `stdDev_samp` — the graduated GQL
   standard spellings, in their catalog display casing. The rows stay
   callable and `SHOW FUNCTIONS`-listed; `stDev`, `stDevP`, `stddev_pop`
   and `stddev_samp` stay non-deprecated. Execution is untouched: the
   aliases still lower onto and execute as `stDevP`/`stDev`, unaliased
   columns keep their authored source text, and the plan cache keys and
   eligibility rules are unchanged.

2. **Preserve the authored spelling through the lowering.** The lowering
   boundary records every alias-resolved function call's authored
   spelling on the lowered statement — one entry per call site, in
   statement order, nested bodies included, authored casing preserved —
   and the planner carries that record onto the top-level `LogicalPlan`
   beside the clauses. The record is pure syntax: every alias spelling
   is collected, aggregate and scalar alike, and which of them is
   deprecated stays the function registry's fact. A `NEXT` stage or
   nested body never carries its own record; the statement's one list
   holds every occurrence.

3. **The deprecation detector reads the record through the one policy.**
   The statement-scoped derivation looks each recorded spelling up in the
   registry with the same lookup-and-push policy the surviving
   `Expr::Function` call sites use. A non-deprecated alias resolves to
   nothing; a deprecated one raises one `01N01` per recorded call site —
   `The function `stdev_pop()` is deprecated.` / `Use `stdDev_pop`
   instead.` — with the description naming the call exactly as authored.

## Alternatives considered

- **Mark the rows and leave the detector blind to them.** Rejected: the
  catalog would announce a deprecation no `EXPLAIN`/`PROFILE` consumer
  ever sees, splitting `SHOW FUNCTIONS` from the notifications that read
  the same table.
- **Resolve the aliases at the IR layer instead** — teach the IR's
  aggregate classification the alias spellings and stop rewriting the
  names. Rejected: the alias table is deliberately a front-end fact (the
  IR classifier is pinned to the canonical set), and the executor,
  planner and every name-matching consumer would have to become
  alias-tolerant to keep executing identically.
- **Carry the authored spelling on each lowered call node.** Rejected: it
  grows the IR's most-constructed expression variant and its equality
  for a diagnostic, where a per-statement record says the same thing at
  statement scope — the scope the detector already works at.
- **Carry the record on the lowering's statement bundle instead of the
  lowered `Query`** — return the authored spellings beside the `Query`
  and land them on the plan at the engine facade's compile sites.
  Rejected: the record would then reach a plan only where the facade
  remembered to land it — one site per compile path (the uncached
  admission tail, the parameterized cache compile), and none on the
  plan-cache re-plan path, which re-plans from the entry's retained
  lowered `Query` — so the invariant "a plan carries its statement's
  record" would hold by coordination, not construction. The
  `Query`-carried record reaches every plan through the one `plan`
  entry (the re-plan's included) at the cost of a usually-empty `Vec`
  field on the statement type.
- **Deprecate without a replacement.** Rejected: the replacement is the
  whole deprecation fact (ADR-0363 decision 5), and the GQL standard
  spellings are the natural replacements — the very pair ADR-0873
  graduated for these aggregates.

## Consequences

- A query calling `stdev_pop(...)` or `stdev_samp(...)` in any casing and
  any clause position — projections, `ORDER BY`/`WHERE` operands, `CALL`
  subquery bodies, `WHEN` branches, expression subqueries — reports one
  `01N01` per call site on `EXPLAIN` and `PROFILE`, while executing and
  answering exactly as before. Plain runs, which derive no notification
  list, are unchanged.
- The lowering pays one additional whole-statement walk per compiled
  statement (the admission gate's own walk shape) and a usually-empty
  `Vec` on every lowered statement and plan; the plan-cache entry's
  retained-size charge prices the record's copies.
- A later alias deprecation — scalar aliases included — needs only a
  registry row: the record already carries the authored spelling, and the
  detector's lookup already filters by the registry.
- The misspelled spellings remain callable until a later ADR removes
  them; deprecation is the notice, not the removal.
