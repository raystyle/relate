---
type: adr
area: cypher
claim: 6774c51cc068026ebc268a32962c6a5865a5beca
date: 2026-12-02
deciders: Relate maintainers
name: 0754-quantified-predicate-reads-later-singleton-final-binding
status: accepted
tags:
  - executor
  - pattern-matching
  - semantics
title: A quantified predicate over a later-declared singleton reads its final binding
REFERENCES:
  - "[[adr/0335-unbound-variable-fails-not-null]]"
---

# 0754: A quantified predicate over a later-declared singleton reads its final binding

## Context

[ADR-0335](./0335-unbound-variable-fails-not-null.md) §5 recorded that a
predicate inside a quantified path pattern sees a non-local singleton
declared later in the pattern as `null`, and bound such names to `null` on
the quantification's evaluation row. The premise was labelled Neo4j-verified;
it does not hold. On Neo4j 2026.09.0 and 2026.10.2, over the graph
`(a {h:5})-[:R]->(b {h:1})-[:R]->(u {h:3})`:

- `MATCH ((a)-[e]->(b) WHERE u.h IS NULL)+ (u) RETURN count(*)` returns 0;
- the same with `u.h IS NOT NULL` returns 3;
- `MATCH ((a)-[e]->(b) WHERE a.h > u.h)+ (u) RETURN count(*)` returns 1 (only
  the one-iteration trail ending at `u = b`).

The later singleton is evaluated against its final binding, once per
iteration. The `null` pre-binding pruned trails that are valid under that
rule (the openCypher acceptance row for references to non-local
unconditional singletons returned 2 rows where Neo4j returns 3).

## Decision

This ADR supersedes the quantification half of ADR-0335 §5 only; the
`OPTIONAL CALL` unit-row half is unchanged.

1. A quantified group's predicates are classified once per pattern by
   `relate_ir::qpp_predicate_split`: a predicate reading a name that an
   element after the quantification declares, and the group does not, is
   *deferred*; every other predicate is *eager* and runs per hop as before.
2. The GPM walker drops the `null` pre-binding. Eager predicates gate each
   hop; deferred predicates ride every accepted state with its iteration
   count and run at completion, once per iteration, against that iteration's
   element bindings (the group lists' entries) over the final row.
3. The fast operators (frontier NFA, shortest route, junction split, path
   reversal) decline a path with a deferred predicate
   (`relate_ir::path_defers_qpp_predicates`); the walker answers.
4. "Later-declared" is static: a name declared by an element after the
   quantification in the same path. Two consequences are part of this
   decision:
   - A name declared only in another comma-separated path of the same
     `MATCH` is not deferred. Reading it per hop now raises the
     undefined-variable error of ADR-0335 instead of reading `null`.
   - A name the entering row already pins and a later element also
     declares is deferred: the per-hop check skips the predicate and the
     completion check re-reads the same pinned value.
5. A name bound nowhere stays a plan-time undefined-variable error. A
   quantification nested in another stays a parse-time error.

## Alternatives considered

- **Keep the `null` binding.** Rejected: it contradicts Neo4j and prunes
  valid trails.
- **Evaluate the deferred predicate at accept with the later name bound
  early.** Rejected: the later element has not been walked at accept.

## Consequences

- Queries with a quantified predicate over a later singleton return the
  rows Neo4j returns.
- Such patterns run on the per-row walker.
- A predicate over a name declared only in a sibling path of the same
  `MATCH` changes from reading `null` to the undefined-variable error.
