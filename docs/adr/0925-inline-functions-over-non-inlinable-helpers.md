---
type: adr
area: cypher
claim: 5eb28d0286a015b7a73d3863b050e6ae55fbb9f8
name: 0925-inline-functions-over-non-inlinable-helpers
status: accepted
tags:
  - dialect
  - executor
title: A function that calls a non-inlinable local function still expands into the call site
REFERENCES:
  - "[[adr/0382-local-callables]]"
  - "[[adr/0813-inline-expression-bodied-local-functions]]"
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0924-braced-return-function-bodies-expand-like-expression-bodies]]"
---

# ADR-0925: A function that calls a non-inlinable local function still expands into the call site

## Context

[ADR-0813](./0813-inline-expression-bodied-local-functions.md) expands a call
of an expression-bodied local function into the call site when its body is
inlinable, and [ADR-0924](./0924-braced-return-function-bodies-expand-like-expression-bodies.md)
extends that to a braced body that is one `RETURN … LIMIT 1`. A body is
resolved when the function is defined: each call of another local function in
it is rewritten then. When the callee is itself inlinable the rewrite is an
expression and the caller stays inlinable. When it is not (its body binds,
with `reduce` or a comprehension, or reads the graph), the rewrite is a
`head(COLLECT { … CALL { … } })` subquery, the caller's resolved body is no
longer an expression, and the caller falls back to the subquery rewrite as a
whole — even when the call sits in a `CASE` arm that almost never runs:

```cypher
DEFINE FUNCTION octal(v) { RETURN reduce(o = …, i IN range(1, 30) | …).r AS r LIMIT 1 }
DEFINE FUNCTION press(b, v) { RETURN CASE WHEN b = 'oct' THEN octal(v)
                                          WHEN b STARTS WITH '*' THEN v * toInteger(substring(b, 1))
                                          ELSE v + 1 END AS r LIMIT 1 }
```

Measured on one machine (release build, 300 000 calls of `press` with the
button `*3`, minimum of three runs, a heavily loaded host, so the ratio
matters and the absolute figures do not): about 12.5 µs per call through the
subquery rewrite against about 0.8 µs expanded, and the subquery form spends
two ticks of the nested-evaluation budget per call
([ADR-0395](./0395-nested-evaluation-budget.md)), so a statement is capped at
500 000 calls while the expansion has no cap. A function applied once per
element of a large collection, with an occasional helper call, hits the cap
for a branch it rarely takes.

## Decision

Eligibility is decided on the body **as written**: a call of a local function
is an allowed node of an inlinable body (the allow-list of ADR-0813 is
otherwise unchanged). When a function's written body is inlinable but its
resolved body is not, the definition keeps the written body, together with
the definitions visible where it was defined: how many callables each
enclosing block had registered when it was registered.

At a call site the expansion binds **every** argument under a fresh internal
name (none is substituted, so each is evaluated once, in argument order, as
in ADR-0813's bound form), resolves the written body over those names with
only the recorded definitions visible — each local call in it is then
rewritten exactly as at any call site, inlined when the callee is inlinable
and a subquery otherwise — and wraps the result in the argument bindings
(`head([_lc1 IN [<arg>] | <resolved body>])`). The arguments are not resolved
again: they were resolved at the call.

- **A helper subquery runs only where the body reaches it.** The call sits
  where the author wrote it (a `CASE` arm stays lazy), so the helper's two
  ticks are spent by the calls that evaluate it, not by every call of the
  function.
- **No capture.** The helper calls read only the fresh names of the bound
  arguments and the body's own variables; a caller's variable never enters
  the resolved body.
- **Definition-time meaning.** Resolution sees only what was visible where
  the function was defined, so a local function defined later, even one that
  shadows a built-in the body calls, does not change what an earlier body
  means.
- Recursion, the clone budget and every other rule of ADR-0382 and ADR-0813
  are unchanged; the expansion budget is charged by the same lookups.
- A function with a typed parameter, a variable that is not a parameter, or
  a body that fails the allow-list for another reason keeps the subquery
  rewrite, as before.

## Alternatives considered

- **Substitute the parameters into the generated helper subquery.** Rejected:
  it needs a walker over the generated subquery's clauses — the second scope
  engine ADR-0382 declined — to save one comprehension level per argument.
- **Resolve the written body at the call site against everything visible
  there.** Rejected: a definition written after the function could rebind a
  name the body meant as a built-in, changing the meaning of code that did
  not change.
- **Leave it.** Rejected: the cost lands on the calls that never reach the
  helper, and the budget cap with it.

## Consequences

- A function that mentions a non-inlinable helper costs what an inlinable one
  costs per call (about 0.55 µs per bound argument) plus the helper's own
  cost on the calls that reach it; it can be called any number of times per
  statement.
- A trivial argument is bound rather than substituted in this form, so the
  body pays one comprehension level per argument (at most 16, beyond which
  the subquery rewrite is kept).
- A call that reaches the helper on every call still pays the helper's two
  ticks; only the function's own two ticks are removed.
- Results, null and error behaviour, and call-by-value order are those of the
  subquery form; the tests pin that against the same body behind a `WITH`
  clause.
