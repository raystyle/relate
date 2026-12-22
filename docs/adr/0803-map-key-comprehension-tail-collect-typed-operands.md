---
type: adr
area: cypher
claim: e8e87ea76e16a60ea2fb229dc9d3bb9be6696f1d
date: 2026-12-07
deciders: Relate maintainers
name: 0803-map-key-comprehension-tail-collect-typed-operands
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: A map-literal key read, a comprehension or tail element, and a property-domain collect are typed operands
REFERENCES:
  - "[[adr/0503-template-keyed-plan-cache]]"
  - "[[adr/0651-plan-cache-hit-verification-without-front-reparse]]"
  - "[[adr/0787-aggregate-boolean-operand-typed-in-projection]]"
  - "[[adr/0789-list-element-and-projection-aggregate-typed-operands]]"
---

# ADR-0803: A map-literal key read, a comprehension or tail element, and a property-domain collect are typed operands

## Context

[ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)
typed the list element and the projection item's aggregate, named its
remainder — a map value read by key, the element of a comprehension, a
`tail` or `keys` return, and an undecided `collect` argument — and
recorded an alternative keeping map-literal key reads per row: a map
carries no per-key kinds, and the property form shares its rule with
property reads, which must stay unknown.

The reference engine (Neo4j 2026.10.2 enterprise, probed live on
2026-12-07, the newest release published — no 2026.11.x is out, and
every behavior claimed for its release/2026.11 line matches the probe)
types that remainder during semantic analysis, whatever the row count:

| Expression | Reference |
| --- | --- |
| `RETURN {k: 'a'}['k'] * 2`, `RETURN {k: 'a'}.k * 2` | `Type mismatch: expected Float, Integer or Duration but was String` |
| `WITH {k: 'a'} AS m RETURN m['k'] * 2` | the same — an alias carries the literal's kinds |
| `RETURN {k: [1]}['k'][0] * 2` | answers `2` — the key read composes with the list fold |
| `[x IN ['a'] \| x][0] * 2` | `… but was String` |
| `[x IN [1] \| x * 2][0] * 's'` | `… but was String` |
| `[x IN ['a'] \| x][0..1] * 2` | `… but was List<String>` |
| `RETURN tail(['a','b'])[0] * 2` | `… but was String` |
| `RETURN keys({a:1})[0] * 2` | `… but was String` — value-independent, an unknown map argument included |
| `MATCH (n) RETURN collect(n.x) * 2` | `… but was List<Boolean>, List<Float>, … or List<List<DateTime>>` — all twenty-five property-domain candidates |
| `MATCH (n) WITH n.x AS v RETURN collect(v) * 2` | the same listing — an alias carries the domain |

A variable-key map subscript, an absent key, a heterogeneous list's
element, a comprehension iterating a property and `tail` of a property
list stay per row in the reference too, and `collect(null)` and a
`collect` parameter keep `List<T>`.

## Decision

1. **A map literal carries its entries' kinds, and a constant-key read
   resolves through them.** A map literal's derived type maps each
   literal key to its value expression's kind, and the scope-payload
   seam carries it, so an alias flows. A subscript whose index is a
   string literal naming a present key, and the `.k` property spelling
   on the same base, resolve to that entry's kind; an absent key, a
   non-literal index and every non-literal base decline to the per-row
   path. The read composes with the list-element fold, the engine's
   key-less map kind stands, and property reads on every other base
   stay unknown. This reverses
   [ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)'s
   recorded alternative: the property form shares its rule with unknown
   property reads only on bases that are unknown.
2. **A comprehension's bound name carries the iterated list's element
   kind.** The bound name resolves to the iteration domain's uniform
   element through the canonical element fold, under an environment
   layer that lives inside the comprehension's own expression; the
   filter-only form yields the bound kind, the projection form folds
   the projection under the layered environment, and the predicate is
   never typed. The clause-scope binder-shadow gap is untouched, and an
   undecided input declines. `tail` returns a list of its argument's
   uniform element — declining when the argument is element-less or
   not a list — and `keys` gains a fixed declared `List<String>`
   return, value-independent, so no argument is typed for it.
3. **A `collect` over a property read lists the property domain's
   candidates.** A property read derives the property-domain type and
   the payload seam carries it, so the direct and the alias-carried
   forms render alike: the operand-mismatch sentence names the
   twenty-five candidate list kinds — the thirteen scalar element
   kinds, then their nested list kinds, a nested Vector excluded —
   from one canonical enumeration where it named `List<T>`. A
   `collect` over null, a parameter, or an expression built from
   property reads keeps `List<T>`.
4. **The list-subscript hit-veto class sees through the new bases.**
   The pin model's base resolution folds a comprehension, a `tail`
   call and a constant-key map read to the underlying pinned list's
   element, so the class
   [ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)
   added to
   [ADR-0651](./0651-plan-cache-hit-verification-without-front-reparse.md)'s
   ledger covers the new value-decided reads unchanged, terminal
   `RETURN` items excepted as there. No new class: a map literal never
   extracts as one template placeholder
   ([ADR-0503](./0503-template-keyed-plan-cache.md)) — a scalar entry
   extracts per token under a type-tagged placeholder name, so its
   verdict cannot flip across hits, and a list-valued entry collapses
   to the one list placeholder whose element the existing class
   already guards. A `keys` statement that only outputs its list keeps
   its hits; a `keys` read subscripted into a further expression joins
   the declared-return rows' own veto class — the same behavior
   `labels()` and `nodes()` subscripts already show: safe, the return
   is the name's so no verdict can flip, but the hit is a wasted
   compile.

## Alternatives considered

- **Keep
  [ADR-0789](./0789-list-element-and-projection-aggregate-typed-operands.md)'s
  map-literal alternative.** Rejected: the probe types both spellings,
  inline and through an alias, and a validation-layer per-key
  representation leaves the engine's kind vocabulary and every
  non-literal property read untouched.
- **Build the reference's expression inference for candidates** (its
  `collect(n.x + 'a')` lists the expression's own candidates).
  Rejected for now: the property-domain listing covers the shapes the
  probe pins; expression-inferred listings stay a recorded residual.
- **A new hit-veto class for map-key reads.** Rejected: map literals
  extract per value with type-tagged placeholder names, so only a
  list-valued entry leaves a value-decided element — the existing
  class's territory.

## Consequences

- The probed sentences fail at compile time: the map-key spellings,
  comprehension and `tail` elements and the `keys` return name their
  kind where Relate ran the per-row evaluator, and a `collect` over a
  property read names the candidate enumeration where it named
  `List<T>`.
- Residuals, still per row: property reads on non-literal bases,
  variable-key map subscripts, absent keys (null), heterogeneous
  lists, a comprehension iterating a property, `tail` of a property
  list, a pattern comprehension's `Path` elements, and `min`/`max`
  ([ADR-0787](./0787-aggregate-boolean-operand-typed-in-projection.md)'s
  recorded divergence). A `collect` over an expression still names
  `List<T>`. `labels()`, `nodes()` and `relationships()` were never
  per-row: their pre-existing `static_call_return` rows type them at
  plan time, unchanged by this ADR.
- A statement reading a value-decided element through a comprehension,
  a `tail` call or a map-literal key anywhere but as terminal output
  never serves a cached plan on a hit; scalar map-literal key reads
  and a `keys` statement that only outputs its list keep their hits,
  and a `keys` read subscripted into a further expression is vetoed
  like `labels()`' and `nodes()`' subscripts — a wasted compile, never
  a flipped verdict.
