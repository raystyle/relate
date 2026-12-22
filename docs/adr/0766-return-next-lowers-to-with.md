---
type: adr
area: engine
claim: ca3026bde0c8226f1b04521ab8bd3ba9aefa8674
name: 0766-return-next-lowers-to-with
status: accepted
tags:
  - cypher
  - memory
title: A NEXT boundary after a RETURN lowers to a WITH, so the handoff streams like any projection
REFERENCES:
  - "[[adr/0287-catalog-ddl-unit-output-in-next-chains]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# 0766: A NEXT boundary after a RETURN lowers to a WITH

## Context

`stmt1 NEXT stmt2` runs stmt1, then seeds stmt2 with stmt1's result rows.
The executor implements the boundary as a separate stage: stage 1's
`RETURN` lands every row in a retaining output container, and the walk
then clones each cell into seed rows for stage 2. The boundary is
therefore a barrier that holds the whole intermediate result twice, each
node value carrying its labels and every property.

The same pipeline written with `WITH` streams. A `WITH`/`RETURN` follower
folds the rows as they are produced (ADR-0555), so memory follows the
answer, not the intermediate row count. A statement that fits under the
per-statement expression cap as `MATCH (a), (c) WITH a, c RETURN count(*)`
is refused as `MATCH (a), (c) RETURN a, c NEXT RETURN count(*)`, although
the two are the same computation: a `RETURN` whose result only feeds the
next stage hands over exactly the rows and columns a `WITH` of the same
items does.

## Decision

1. **A stage boundary after a `RETURN` lowers to a `WITH`.** When a stage's
   single part ends in `RETURN` and the next stage is a single part, the
   lowering splices the next stage's clauses after a `WITH` carrying the
   `RETURN`'s `DISTINCT`, grouping keys, items, `ORDER BY`, `SKIP` and
   `LIMIT`. The chain is fused front to back. No new operator, executor
   path or fast-path rung is added: the fused statement runs on the
   existing projection pipeline.
2. **Column names are preserved, never fabricated.** Only a `RETURN`
   whose every column is aliased, or named by the `WITH` rules (a bare
   variable or a map projection of one), fuses; the fused items are the
   items the user wrote. A `RETURN` with an unaliased expression keeps its
   stage, so the existing refusal of an unaliased expression before `NEXT`
   still fires.
3. **These boundaries keep their own stage:**
   - a stage or next stage that is a `UNION` (the parts share one seed
     bag);
   - a stage that ends without a `RETURN`, whose unit-output seeding
     (ADR-0287) owns the boundary;
   - a next stage that opens with a conditional (`WHEN`), which evaluates
     per row against state its predecessors' branches left, or with `USE`,
     which must open its statement;
   - the body of an `EXISTS`, `COUNT` or `COLLECT` subquery expression,
     whose mid-chain shadowing rule (42N07) reads each stage's export.
4. **The rewrite happens at lowering, once.** Every consumer reads the
   fused statement: top-level statements and `CALL { … NEXT … }` and
   expression-subquery bodies alike, with no second walker to keep in step.
5. **Visible consequences.** `EXPLAIN` and `PROFILE` of a fused chain show
   one pipeline with no stage link, and a fused nested body counts as one
   nested pass, not one per stage. Query results are unchanged.

## Consequences

- A `NEXT` chain over a folding or limited stage costs what the `WITH`
  form costs, in time and memory.
- A stage that must retain (a stage ending in a non-fusable shape, or a
  consumer that is itself a breaker) still charges its own state and
  refuses with the typed capacity error.
- The stage walk and its seed cloning remain for the non-fusable shapes
  only.

## Later references

None yet.
