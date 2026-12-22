---
type: adr
area: cypher
claim: 6a81b2b059bfc5002d86ce00061cae7e58a1d6de
date: 2026-12-07
deciders: Relate maintainers
name: 0813-inline-expression-bodied-local-functions
status: accepted
tags:
  - dialect
  - executor
title: Expression-bodied local functions expand into the call site
REFERENCES:
  - "[[adr/0382-local-callables]]"
  - "[[adr/0395-nested-evaluation-budget]]"
  - "[[adr/0670-nested-eval-budget-one-million]]"
---

# 0813: Expression-bodied local functions expand into the call site

## Context

[ADR-0382](./0382-local-callables.md) rewrites every local function call to
`head( COLLECT { WITH <args> AS <temps> CALL (<temps>) { WITH <temps> AS
<params> <body> } RETURN <value> } )`. The shape is right for a function
whose body is a query, and uniform, but a function whose body is a value
expression (`DEFINE FUNCTION f(x) = <expr>`) pays for a subquery it does not
need. Measured on the 1.5.0 release, 100 000 calls over an `UNWIND`
(minimum of five runs, a loaded machine, ±10 %):

| Shape | µs per call |
| --- | --- |
| the expression written inline | 0.2 |
| `head([x IN [a] \| <expr>])` | 0.55 |
| bare `COLLECT { WITH a AS x RETURN <expr> AS v }` | 2.0 |
| local function (the ADR-0382 rewrite) | 4.4 |

The rewrite runs two nested clause-engine passes per call, and each pass
spends one tick of the per-statement nested-evaluation budget
([ADR-0395](./0395-nested-evaluation-budget.md),
[ADR-0670](./0670-nested-eval-budget-one-million.md)): a statement is capped
at 500 000 calls, and a statement that calls a function once per element of
a million-row input fails with `NestedEvaluationBudgetExceeded` although the
body is one multiplication. A sampling profile of the call shows no single
hotspot — the cost is the fixed per-pass setup (query clone, projection
classification, one-row projections) paid twice. 
ADR-0382 rejected expression-level inlining because "correct binding-aware
substitution would be a second scope engine". That holds for a body with
binders. It does not hold for a body that cannot bind.

## Decision

The resolver expands a call of an **expression-bodied** local function into
an expression, when the body is *inlinable*, and keeps the ADR-0382 subquery
rewrite for every other body.

**Inlinable.** A body is inlinable when every node is on an allow-list of
pure scalar forms — literals, `$parameters`, lists, maps, interpolated
strings, property access, binary, unary and comparison operators, `IN`, the
`IS` predicates, string matches, `CASE`, subscripts, static label tests,
parentheses, and non-aggregate function calls — and every variable is one of
the function's own parameters. The list is an allow-list: a form that is not
named (a comprehension, quantifier or `reduce`, a pattern, a subquery, an
aggregate or `count(*)`, a map projection, a dynamic `$(…)` label) is not
inlinable, and a variant added to the expression model later is not
inlinable until this list names it. Such a body has nothing that can bind or
capture a name, so replacing a parameter by its argument cannot be captured:
no scope analysis is needed, and the structural isolation of the subquery
shape (the body sees its parameters and nothing from the caller) is
preserved by the rule that every variable is a parameter. A body that fails
the rule falls to the ADR-0382 rewrite unchanged, so it behaves as before,
including its `UndefinedVariable` error for a caller's variable.

**Arguments.** Arity, defaults and the literal/declared-type check are the
existing argument completion, one policy for both shapes. Call-by-value is
kept: every argument is evaluated once per call, in argument order.

- A **trivial** argument — a variable, a short literal (a long string is
  bound instead, since its payload is not a node count), a
  `$parameter`, or a property read off one — is substituted into every use
  of its parameter, provided the parameter is read at least once.
  Duplicating it is unobservable (it is pure and cheap), and the
  substitution is simultaneous, so `f(b, a)` for parameters `(a, b)` swaps.
  A property read or `$parameter` can fail, so it is substituted only when
  the body evaluates it unconditionally (no `CASE`, `coalesce` or
  boolean operator); otherwise it is bound like any other
  argument. It is bound as well when a later argument is bound, since a
  substituted argument is evaluated inside the body, after every bound one,
  and the call-order failure must stay the first.
- Any other argument, and any argument whose parameter the body never reads,
  is evaluated once and bound by a one-element list
  comprehension under a fresh internal name (never one an argument spells, so no caller
  variable is captured):
  `head([_lcN IN [<arg>] | <body with the parameter replaced by _lcN>])`,
  nested in argument order. A fresh name cannot collide with anything the
  argument or the body reads, so `f(x * 2)` with a caller variable `x` and a
  parameter `x` is exact, and `f(rand())` evaluates `rand()` once however
  many times the body uses the parameter.

Each substituted copy of an argument is charged to the same clone budget as
the body (uses × the argument's node count), so a wide body with a deep
argument hits the authored budget error instead of exhausting memory. An
argument that holds an aggregate (bound by a comprehension it would become
an item of the enclosing projection and regroup it), a pattern, a subquery,
a map projection (its bare
items read the scope by name) or a dynamic label, a function with more than 64
parameters, or a call with more than 16 bound arguments (each is one comprehension nesting level), keeps
the ADR-0382 rewrite; the nesting-depth guard runs again on the resolved
statement, since expansion grows the tree.
A call site is expanded after its arguments are resolved and after the
callee's body has been resolved, so nested callables expand through each
other; the compile-side clone budget of ADR-0382 is charged by the same
lookup as before.

## Alternatives considered

- **Keep the subquery shape.** Rejected: it spends two nested passes and two
  budget ticks on a body that has no nested statement, and it hides the call
  from the planner.
- **Substitute every argument, trivial or not.** Rejected: a non-trivial
  argument duplicated into several uses is evaluated several times
  (`rand()`, cost), and an argument that is only reached under a `CASE` arm
  would be skipped instead of evaluated, which changes call-by-value and
  error behaviour.
- **Binding-aware substitution that also handles bodies with binders.**
  Rejected for now: it needs the second scope engine ADR-0382 declined.
  Bodies with binders keep the subquery shape; widening the allow-list later
  is an edit to one function.
- **A new executor operator for local calls.** Rejected: the expression
  form needs no executor change, and the per-pass cost it would remove is a
  property of every nested subquery, addressed separately.

## Consequences

- An inlinable call costs what the written expression costs when its
  arguments are trivial (about 0.2 µs, no nested pass), and about 0.55 µs per
  bound argument otherwise. Neither spends a budget tick, so an inlinable
  function can be called any number of times per statement.
- A call in a predicate plans as the hand-written expression (it already
  did, with the call hidden inside the filter's evaluation); tests pin the
  plan of the base query and its perturbations so the shape cannot regress.
- Query-bodied functions and local procedures are unchanged: they still run
  as nested subqueries, spend two ticks per call, and keep the 500 000-call
  cap. Their cost is a separate decision.
- The inline shape never calls `head` over a subquery, so a body that
  returns an error or null behaves as the expression does, which is what the
  subquery shape yielded for a single-row body.

## Later references

- [ADR-0924](./0924-braced-return-function-bodies-expand-like-expression-bodies.md)
  narrows the "query-bodied functions are unchanged" consequence: a braced
  function body that is exactly one `RETURN <expr> LIMIT 1` is registered as
  the expression-bodied function `= <expr>` and takes this ADR's inline path.
  Every other query body keeps the subquery rewrite.
- [ADR-0925](./0925-inline-functions-over-non-inlinable-helpers.md) keeps the
  expansion for a function whose written body calls a local function that is
  not inlinable: the call site resolves the written body, so the helper's
  subquery runs only where the body reaches it.
