---
type: adr
area: engine
claim: 4ed105bd86780f06d5822bef9fd233d3a9d8b75b
name: 0814-shortest-route-profile-rung
status: accepted
tags:
  - observability
  - pattern-matching
title: The shortest-route rung in PROFILE
REFERENCES:
  - "[[adr/0538-traversal-rung-observability]]"
  - "[[adr/0186-match-clause-shortest-path-bfs]]"
  - "[[adr/0776-shortest-route-relationship-predicates]]"
---

# ADR-0814: The shortest-route rung in PROFILE

## Context

ADR-0538 names the traversal rung that served a `MATCH` clause: the chain
kernel, the hub-star, the frontier-NFA rung, or the per-row walker. The
shortest-path route (ADR-0186, ADR-0556, ADR-0776) is a fifth engine, and it
is not a rung of that ladder: it runs inside the per-row walk, one
(pattern, input row) evaluation at a time, and a clause can mix evaluations
the route took with ones it declined. A clause whose `SHORTEST` patterns all
ran as layered searches therefore reports `walker`, the same value as a clause
that enumerated every path, and the difference is the one a user investigating
a slow `SHORTEST` query needs (a decline to the walker is exponential on a
cyclic graph).

## Decision

1. **A new rung value, `shortest-route`.** `KernelRung::ShortestRoute`
   (wire `KernelRung: "shortest-route"`, text plan `[kernel shortest-route]`)
   joins the vocabulary. It carries no payload and no hop count.
2. **It means the route took at least one evaluation of the clause.** The
   fact lives with the clause's route state, which is already scoped to the
   one `match_clause` call and shared by its input rows: the route marks it
   when it takes an evaluation, and the operator ladder reads it once the
   walk returns, reporting `shortest-route` instead of `walker`. A clause the
   route declined entirely still reports `walker`. No per-row work is added
   beyond one flag write per taken evaluation, and a nested evaluation
   (`CALL`, `EXISTS`, `FOREACH`) has its own route state, so it cannot mark or
   unmark the enclosing clause.
3. **A standalone clause builds its stage state at the fallthrough.** A
   clause outside a chained pipeline carries no stage cache; the ladder builds
   the one the walk would have resolved for itself, so the flag has a home the
   ladder can read.
4. **Reported on every surface through the shared plan presentation**, as ADR-0538
   describes; the vocabulary is additive and no surface encodes it separately.

## Alternatives considered

- **Return a disposition from the GPM walk entry point.** Rejected: threads a
  new return type through the walk, the single-path entry and the clause loop
  for one boolean, and moves the walk body to carry it.
- **A thread-local counter read around the walk.** Rejected: a nested
  evaluation's route runs on the same thread and would mark the enclosing
  clause, which ADR-0538 rules out.
- **A rung per route shape (pair, fan, loop).** Rejected: the shape is the
  anchor's business and already visible through the plan's operator details;
  the question the rung answers is route versus walker.

## Consequences

A `SHORTEST` clause that silently falls back to the walker is visible as
`walker` in PROFILE, and one the route serves says so. Consumers that match
on the closed set of rung names see a new value; the set is documented as
growing with the rungs. A clause that mixes taken and declined evaluations
reports `shortest-route`, which states that the route ran, not that it served
every row.
