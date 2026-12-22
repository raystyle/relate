---
type: adr
area: cypher
claim: 7388a447eb3a5ae88062e048ad456a3aa1e4c517
name: 0924-braced-return-function-bodies-expand-like-expression-bodies
status: accepted
tags:
  - dialect
  - executor
title: A braced function body that is one RETURN … LIMIT 1 expands like an expression body
REFERENCES:
  - "[[adr/0382-local-callables]]"
  - "[[adr/0813-inline-expression-bodied-local-functions]]"
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0917-enforce-declared-parameter-types]]"
---

# ADR-0924: A braced function body that is one RETURN … LIMIT 1 expands like an expression body

## Context

[ADR-0813](./0813-inline-expression-bodied-local-functions.md) expands a call
of an expression-bodied local function (`DEFINE FUNCTION f(x) = <expr>`) into
the call site when the body is inlinable, and leaves every query-bodied
function on the [ADR-0382](./0382-local-callables.md) subquery rewrite. The
braced form is the query-body spelling, and authors write it for bodies that
are a single expression too:

```cypher
DEFINE FUNCTION f(x) { RETURN x % 7 AS r LIMIT 1 }
```

That body is not a query in any sense that matters to evaluation: it has no
clause but the `RETURN`, so it emits exactly one row holding one value, the
expression. It still pays the full subquery price. Measured on one machine
(300 000 calls over a `reduce`, minimum of three runs, a loaded host, so the
ratio matters and the absolute figures do not):

| Shape | µs per call |
| --- | --- |
| the expression written inline | 0.19 |
| `= <expr>` function (ADR-0813) | 0.18 |
| `{ RETURN <expr> AS r LIMIT 1 }` function | 5.4 |

Each call also runs two nested passes and spends two ticks of the
per-statement nested-evaluation budget
([ADR-0395](./0395-nested-evaluation-budget.md)), so a statement is capped at
500 000 calls: a function applied once per element of a million-row input
fails with `NestedEvaluationBudgetExceeded` although its body is one
arithmetic expression. ADR-0813 recorded that query bodies keep that cost as
"a separate decision"; this is the narrowest part of it, the one where the
two spellings are the same function.

## Decision

A braced function body is **an expression body** when it is exactly:

- one `RETURN` clause and no other clause, no `UNION`, no `NEXT`, and no
  nested or `VALUE` definition;
- one projection item that is not `*`, with no `DISTINCT`, grouping,
  `ORDER BY` or `SKIP`;
- a literal `LIMIT 1`; and
- no aggregation in the item.

The resolver rewrites such a function to the expression-bodied function whose
body is the item's expression (the alias is not visible outside the body, so
it is dropped), when it registers the definition. From there every rule of
ADR-0813 applies unchanged: the allow-list decides whether the body is
inlinable, a parameter that declares a type keeps the subquery rewrite whose
import binding enforces the type ([ADR-0917](./0917-enforce-declared-parameter-types.md)),
a body that reads any variable that is not a parameter keeps the rewrite and
its `UndefinedVariable` error for a caller's variable, and a body that fails
the allow-list falls to the ADR-0382 rewrite — now as the expression-bodied
rewrite, which is the same subquery with the same single result.

The rewrite is not applied to procedures, to a body with any other clause
(`WITH`, `MATCH`, `UNWIND`, a subquery), to a body with several items, to a
`UNION` body, or to a body that aggregates; all keep the ADR-0382 shape.

## Alternatives considered

- **Leave it, and tell authors to write `= <expr>`.** Rejected: the two
  spellings are the same function, and the failure is a budget error far
  from the cause.
- **Also expand bodies of several `WITH` steps into chained one-element
  comprehensions.** Rejected here: the aliases of a `WITH` clause scope
  differently from comprehension binders (a same-clause sibling reference is
  an error in the subquery and would succeed as a nested binder), so it needs
  its own rule and tests. Recorded for a later decision.
- **Charge the compiler-built wrapper pass nothing.** Rejected: the user's
  body runs inside the wrapped call, so its per-part ticks are the charge
  ADR-0395 sizes against compounding bodies; removing them lets a
  many-arm procedure do proportionally more work before the budget trips.

## Consequences

- A braced `RETURN … LIMIT 1` function is as cheap as its `=` twin (about
  0.2 µs, no nested pass, no tick) whenever its body is inlinable, and may be
  called any number of times per statement. A function applied 1.1 million
  times in one statement runs.
- Behaviour is unchanged: one row, one value, the same null and error
  results, evaluation in argument order, the same declared-type enforcement.
  A body that is not inlinable still spends two ticks per call.
- The test that pinned a braced single-`RETURN` function to the budget now
  pins a body with a `WITH` clause, the shape that keeps the rewrite.
- A function that calls a local function whose body is not inlinable still
  takes the subquery path as a whole; widening that is a separate decision.

## Later references

- [ADR-0925](./0925-inline-functions-over-non-inlinable-helpers.md) keeps the
  expansion for a function whose written body calls a local function that is
  not inlinable: the call site resolves the written body, so the helper's
  subquery runs only where the body reaches it.
