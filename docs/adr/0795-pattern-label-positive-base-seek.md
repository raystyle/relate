---
type: adr
area: engine
claim: 2c35b1333759ffd78ef7a9c19ab5c117dd9ad6f3
date: 2026-12-06
deciders: Relate maintainers
name: 0795-pattern-label-positive-base-seek
status: accepted
tags:
  - index
  - pattern-matching
  - perf
  - planner
title: Pattern label expressions seek on their positive base — the full expression is the per-candidate residual
REFERENCES:
  - "[[adr/0010-label-property-indexes]]"
  - "[[adr/0024-match-rewrite-planner]]"
  - "[[adr/0344-query-plan-node-tree-and-per-operator-metrics]]"
  - "[[adr/0351-cheapest-element-start-for-unbound-patterns]]"
  - "[[adr/0486-range-index-starts]]"
  - "[[adr/0541-resolve-tokens-to-ids-once-per-plan]]"
  - "[[adr/0720-flat-bytecode-node-predicate-evaluator]]"
---

# 0795: Pattern label expressions seek on their positive base — the full expression is the per-candidate residual

## Context

The pattern grammar accepts complete label expressions on a node — a
negation beside plain labels (`(x:Cell&!Symbol)`), a negated group, a
disjunction under a conjunction. The read path, though, keys population
selection on the static conjunction alone: any other expression lowers
with an empty retained label list, so the candidate funnel answers from
the all-nodes tail, evaluating the expression against every node in the
store. The `WHERE` spelling of the same requirement — `MATCH (x:Cell)
WHERE NOT x:Symbol` — scans the `Cell` population and seeks wherever a
property predicate serves an index: one requirement, two spellings, two
populations. The disjunction fold already keys its base-carrying shape
on the conjunction riding beside the `Or`.

The plan tree narrates the gap instead of closing it: a lone node with
any label shape names `NodeByLabelScan`, so `(x:Cell&!Symbol)` narrates
a label scan while the runtime walks all nodes — and [ADR-0486](./0486-range-index-starts.md)'s
plan visibility stops at the single static label, leaving every other
label expression in its decline set with the fused narration.

## Decision

1. **The positive required base keys the population.** A label
   expression's base is the plain-label leaves of its top-level `And`
   spine, grouped spellings flattened like flat ones — the names every
   matching node carries whatever else the expression requires. The
   base populates the node pattern's retained label list at lowering (a
   static conjunction's base is its own operand list, so exact shapes
   are unchanged), and the existing machinery keys on that list
   unchanged: label scans and indexed seeks ([ADR-0010](./0010-label-property-indexes.md)), the
   pricing ladder ([ADR-0351](./0351-cheapest-element-start-for-unbound-patterns.md)), the token
   resolution the planner already runs ([ADR-0541](./0541-resolve-tokens-to-ids-once-per-plan.md)). A `Not`,
   `Or`, wildcard or dynamic subtree contributes nothing; a top-level
   `Or` or `Not` answers an empty base and keeps today's serve — a bare
   disjunction its per-arm lookup, a bare negation the all-nodes tail.
   The complete expression stays on the pattern beside the base (one
   field, one fact); comma-separated `MATCH` parts merge bases rather
   than rebuilding them.

2. **The full expression is the per-candidate residual — the exactness
   net.** The retained list is a superset key, never the complete
   requirement; the static-conjunction question stays the exactness
   question, so a mixed shape stays non-exact. Gates that must not
   over-answer keep the exact by-name predicate — the per-candidate
   label check and every exact-set guard: kernels, shortest paths,
   worst-case joins, capped and counted callers. Call sites that may
   over-answer and narrow later read the superset predicate (the list
   is non-empty): seek eligibility, index servability, pricing,
   narration. The funnel serves the base-keyed population and
   re-applies the complete expression per candidate through the
   existing evaluator ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) — the negation can
   never be dropped. The pinned anti-pattern is the fold that once
   treated collected labels as the whole requirement and silently
   discarded a negated group; with the split, a by-name arm
   structurally cannot answer a mixed shape.

3. **The narration names what the runtime keys.** The start-element
   gate behind the seek narration ([ADR-0486](./0486-range-index-starts.md)) gains the mixed-base
   arm: one retained base label narrates `NodeIndexSeek` where a priced
   literal bound serves an index, `NodeByLabelSeek` for the per-row
   bound, else the `NodeByLabelScan` the base actually keys — the
   residual rendered the way the clause-`WHERE` spelling renders its
   filter detail, never hidden in the pattern text. Narration and
   funnel read the same base, keeping [ADR-0486](./0486-range-index-starts.md)'s
   never-claim-an-unserved-seek rule, so the label-scan-narrated
   all-nodes walk disappears: both spellings of one requirement narrate
   the same operator and details and cost the same db hits.

4. **The rewrite folds rebuild, never narrow.** Folding a `WHERE` label
   conjunct into a pattern node ([ADR-0024](./0024-match-rewrite-planner.md)) accepts mixed shapes:
   folded positive labels join the expression's `And` spine, the base
   is recomputed from the rebuilt expression, and the negation and any
   other residual are preserved verbatim. The faithfulness guard — the
   derivation that declines whenever the expression is not a plain
   conjunction — stays the seam: a fold that cannot rebuild the
   complete expression declines instead of narrowing the requirement.

5. **Read path only.** Write-side rejection of non-conjunction label
   expressions in `CREATE`/`MERGE` patterns stands unchanged: the write
   contract is documented, tested behavior.

## Alternatives considered

- **Keep the all-nodes tail.** One filter over the whole store is
  correct and needs no new derivation. Rejected: it prices the pattern
  spelling of a requirement at the whole store against a seek for the
  `WHERE` spelling, and the tree narrates a scan the runtime does not
  run.

- **Fold the expression to its positive labels at lowering and drop the
  rest.** The retained list becomes the requirement; no residual, no
  predicate split. Rejected: wrong answers — `(x:Cell&!Symbol)` would
  return the `Cell` nodes that are also `Symbol` — the dropped-negation
  history re-committed as design.

- **A bespoke negation-aware seek operator.** Rejected: the composable
  operators already express the class — a base-keyed scan or indexed
  seek plus the per-candidate expression check; the change is which
  population they key on, not a new rung, and the residual rides the
  existing evaluator ([ADR-0720](./0720-flat-bytecode-node-predicate-evaluator.md)) rather than a new
  predicate subset.

## Consequences

- Both spellings of one label requirement read the same population,
  narrate the same operator and details, and cost the same db hits;
  plan-shape assertions pin the parity across the syntactic
  perturbations (inline map vs clause `WHERE`, `$param` vs literal,
  `NOT` vs `&!`, grouped, multi-negated and `(A|B)&C` shapes, reversed
  direction, a quantified-path interior), beside differential answer
  tests on stores with and without the index.
- A base-keyed scan is a superset scan: its length says nothing about
  how many nodes match, and the exact-set gates keep reading the exact
  predicates, so a capped or counted caller never mistakes the
  population for the answer.
- Spine-less shapes are untouched — a bare negation, disjunction,
  wildcard or dynamic atom alone keeps today's serve and narration —
  and so does the write path.
- [ADR-0486](./0486-range-index-starts.md)'s plan-visibility decline set narrows to the spine-less
  and unservable shapes (a Later references note there records the
  revision); the operator names and details spelling are unchanged and
  now cover the mixed-base arm.
