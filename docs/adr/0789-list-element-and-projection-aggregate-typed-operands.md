---
type: adr
area: cypher
claim: 7f8aa1e463c448d4d92018114af6d0be3275522b
date: 2026-12-05
deciders: Relate maintainers
name: 0789-list-element-and-projection-aggregate-typed-operands
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: A list element and a projection item's aggregate are typed arithmetic operands
REFERENCES:
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0651-plan-cache-hit-verification-without-front-reparse]]"
  - "[[adr/0787-aggregate-boolean-operand-typed-in-projection]]"
  - "[[adr/0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere]]"
---

# ADR-0789: A list element and a projection item's aggregate are typed arithmetic operands

## Context

[ADR-0788](./0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere.md)
types `-`, `*`, `/`, `%` and `^` operands at every expression node, and
left two operand shapes to the runtime: a list element (`l[0]`) and a
node holding an aggregate.
[ADR-0787](./0787-aggregate-boolean-operand-typed-in-projection.md) typed
an aggregate's return only for a projection item's *boolean* operands,
and kept `collect`'s return an element-less list.

The reference engine (Neo4j 2026.10.1, probed) types both during
semantic analysis, whatever the row count:

| Expression | Reference |
| --- | --- |
| `WITH ['a'] AS l RETURN l[0] * 2` | `Type mismatch: expected Float, Integer or Duration but was String` |
| `RETURN ['a'][5] * 2`, `RETURN ['a'][-1] * 2` | the same — the index never matters |
| `RETURN [['a']][0] * 2`, `RETURN ['a'][0..1] * 2` | `… but was List<String>` |
| `RETURN [1][0] OR true` | `Type mismatch: expected Boolean but was Integer` |
| `RETURN [[1]][0] OR true` | the list coercion sentence |
| `RETURN collect(1) * 2` | `… but was List<Integer>` (`collect(null)`: `List<T>`) |
| `RETURN count(*) * 'a'` | `… but was String` |
| `MATCH (n) WHERE collect(1) * 2 …` | the aggregation-placement error, first |
| `RETURN percentileDisc(1) * 'a'` | `Insufficient parameters for function 'percentileDisc'`, first |

A mixed list's element (`['a', 1][0]`), a caller's list parameter's
element and a map value (`{k: 'a'}['k']`) stay per row in Relate.

## Decision

1. **A subscript over a uniformly typed list is typed.** The derived
   result type of an index over a list whose elements share one decided
   kind is that kind; a slice keeps the list's own decorated kind. The
   index expression never matters. A heterogeneous, empty or undecided
   list, a map base and a caller's parameter (its element kinds are not
   part of its static type, [ADR-0503](./0503-template-keyed-plan-cache.md)'s
   placeholders aside) decline. The boolean positions read the same
   type: a subscript reading a list answers the list coercion sentence,
   one reading a scalar the operand-mismatch sentence.
2. **`collect`'s return carries its argument's kind.** `collect(x)` is a
   list of `x`'s decided kind (`List<Integer>`, `List<Node>`), and the
   element-less `List<T>` when the argument is undecided or null.
3. **A projection item types its aggregates' returns as arithmetic
   operands.** The one position ADR-0787 types for boolean operands —
   a `RETURN`/`WITH` item, subquery bodies included — now also types
   them for the arithmetic operand rule. Every predicate slot and every
   non-projection expression keeps deferring to the aggregation-placement
   rules, and an aggregate breaking its own arity contract anywhere in
   the node defers too, so its arity rejection stays first.
4. **A plan-cache hit over a value-decided list subscript is vetoed.**
   A list literal is one template placeholder whatever its elements, so
   `[1][5] * 2` and `['a'][5] * 2` share a cached plan whose verdicts
   differ — and a run that raises nothing (an out-of-range index, no
   rows) never reaches [ADR-0651](./0651-plan-cache-hit-verification-without-front-reparse.md)'s
   type-error retry. A hit whose plan reads a list with a value-decided
   uniform element through a subscript anywhere but as a whole item of
   the terminal `RETURN` runs its original compile instead, a fifth
   class in ADR-0651's ledger; the pin model carries `head()`/`last()`
   and `collect` returns so an alias over one counts. A terminal item is
   only output, so a literal-subscript projection keeps its hits.

## Alternatives considered

- **Type only the arithmetic position of a subscript.** Rejected: the
  boolean policy reads the same derived type, and the reference types
  the element in every position.
- **Type map-literal subscripts too** (`{k: 'a'}['k']`, `{k: 'a'}.k`).
  Rejected for now: a map carries no per-key kinds in the type model,
  and the property form shares its operand rule with property reads,
  which must stay unknown.
- **Veto every value-decided list subscript.** Rejected: a
  literal-subscript projection (`RETURN [10, 20, 30][1]`) is a cached
  shape the plan cache already serves, and its verdict never turns on
  the element kind.
- **Veto only subscripts in the typed positions.** Rejected: the
  positions are many (operators, predicate roots, `CASE WHEN`, call
  arguments, projected aliases) and re-deriving them in the planner
  drifts from the front; everything but terminal output is cheaper to
  veto whole.

## Consequences

- `WITH ['a'] AS l RETURN l[0] * 2`, `RETURN collect(1) * 2` and
  `RETURN count(*) * 'a'` fail at compile time as the reference does;
  `RETURN ['a'][5] * 2` stops answering `null`.
- Residuals, still per row: a map value read by key, a list built by a
  comprehension or returned by a call whose return the type table keeps
  element-less (`tail`, `keys`), `min`/`max` (ADR-0787's recorded
  divergence: the reference types `min('a')` as a String), and an
  undecided `collect` argument, which names `List<T>` where the
  reference lists every candidate element type.
- A statement reading a value-decided list literal's element anywhere
  but as terminal output never serves a cached plan on a hit; it
  compiles each time.

## Later references

The "map value read by key" residual above narrows by one case: a field
read off a `LOAD CSV WITH HEADERS` row (`row.field`) is typed String at
compile time, and an element of a headerless row (`row[0]`) is already a
String through the list-element fold, so `1 / row.field` is the reference's
compile-time `Type mismatch: expected Float or Integer but was String`
rather than a per-row failure. The row's type comes from the clause shape
alone, never from a value, so the plan-cache consequence above does not
apply. Any other map read by key stays per row.

[ADR-0803](./0803-map-key-comprehension-tail-collect-typed-operands.md)
narrows the residuals above again: a constant-key read of a map literal —
the subscript and the property spelling, an alias included — is typed at
plan time through the literal's per-entry kinds, a list comprehension's
bound name and `tail`'s return carry the iterated list's uniform element,
`keys` returns a declared `List<String>`, and a `collect` whose argument
is a property read lists the property domain's twenty-five candidates
where this ADR named `List<T>`; every other residual stands. The hit-veto
class of decision 4 folds its base resolution through comprehensions,
`tail` calls and map-literal key reads, so those value-decided elements
never serve a cached hit either — no new class, because a map literal
never extracts as one template placeholder.
