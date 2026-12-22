---
type: adr
area: cypher
claim: 32d523ca71d8b8c27de0fd388f28ca310d8630f2
name: 0917-enforce-declared-parameter-types
status: accepted
tags:
  - dialect
title: Enforce declared procedure parameter types at compile time and runtime
REFERENCES:
  - "[[adr/0382-local-callables]]"
  - "[[adr/0371-preview-feature-gating]]"
---

# ADR-0917: Enforce declared procedure parameter types at compile time and runtime

## Context

Two gaps let a procedure call pass a value its declared parameter type
refuses:

- **Local callables** (`DEFINE PROCEDURE` / `DEFINE FUNCTION`,
  [ADR-0382](./0382-local-callables.md)): the written parameter types
  (`in :: INTEGER`) were parsed and syntactically validated, and a
  *literal* argument contradicting the written type was (and stays) a
  compile-time error — but nothing else was judged. A computed
  expression of statically-known type (`CALL p(toString(1))` with
  `in :: INTEGER`) passed the rewrite unchecked, and a runtime value —
  a variable, a parameter, a column yielded by an earlier procedure
  call — flowed into the body unchecked at any stage: the rewrite turns
  the call into plain pre-existing Cypher, and the parameter type
  annotation was dropped on the floor (ADR-0382 recorded the deferral:
  "declared parameter/output/return types are parsed and syntactically
  validated but not enforced at runtime").
- **Registered and built-in procedures**: the facade's compile-time
  `CALL` validation judged only *literal* arguments against the
  signature registry's declared type strings; the executor's per-row
  binder did (and stays) the authoritative runtime check — but raised
  it as a syntax-class error, off the class its own diverted executors
  (the vector/fulltext scans, the ontology family) already used for
  the same rejection.

## Decision

Enforce declared parameter types on every call path, each stage over
one admission policy:

- **One policy, two halves** (`relate-ir`'s `type_admit`): whether a
  statically-known expression kind (`type_admits_kind` — the
  compile-time half) or a runtime value (the executor's
  `value_admits_param_type`, folding the value's own kind back through
  the same table for every scalar arm) satisfies a written `TypeExpr`,
  plus the canonical rendering of a declared type
  (`render_type_expr`). The rule is the *parameter* rule, deliberately
  not the `IS ::` type-predicate rule (`relate-executor`'s
  `typematch`): a signature type is nullable by its grammar (`NOT
  NULL` there is a parse error, so a `null` argument fits every
  declared type), and the numeric scalars admit each other — an
  `INTEGER` argument widens to a `FLOAT` parameter and a `FLOAT`
  argument is admitted by an `INTEGER` parameter, both directions the
  literal rule at call sites has always applied. An undecided fact
  admits and stays the runtime's: an element-less list kind against a
  `LIST<…>` element type, a vector kind against a
  coordinate/dimension-constrained `VECTOR<…>(…)` (the value's own
  coordinates decide), a byte array against `ANY PROPERTY VALUE`.
- **Local call sites, compile time** (the front's `complete_args`):
  every *completed* argument — given and defaulted — whose
  statically-known kind (the front's one env-less argument resolution
  over the same relate-core tables: literals, lists, maps, the calls
  whose declared return the core table knows, `count(*)`, constant
  expressions over those) contradicts the written parameter type is
  the compile-time error the contradicting literal has always raised,
  the same sentence family (`Type mismatch: expected to be INTEGER but
  was STRING`, the `SyntaxError` class). The literal-only rule is
  subsumed: a literal resolves to its kind.
- **Local call sites, runtime**: the rewrite's parameter-importing
  scope call — the `CALL (<temps>) { … }` that materializes the
  arguments — now carries the declared types as its provenance: a
  `CallOrigin::LocalCallableImport` with one `ScopeImport` (the
  imported temp name, the written parameter name, and the parameter's
  declared type, `None` for an untyped parameter), lowered through the
  one `lower_type_expr` every type expression lowers through. The
  executor's import binding checks each row's imported values against
  the declared types and raises the typed
  `Error::invalid_argument_type` (`InvalidArgumentType`, the
  `TypeError` class) naming the parameter, the declared type and the
  actual. The shared-execution fast path for import-invariant bodies
  declines a typed import — the check is per row against each row's
  own values — and the inline expansion of an expression-bodied local
  function (ADR-0813) declines typed parameters for the same reason:
  it has no scope clause to carry the contract, so the call keeps the
  subquery rewrite. A call inside `CALL { … } IN TRANSACTIONS` never
  carries one (the combination is rejected on the whole compilation
  unit before any rewrite runs).
- **Registered and built-in procedures, compile time**: the facade's
  `CALL` validation resolves the lowered argument expression's
  statically-known kind — a literal, a list of statically-known items,
  a caller parameter's value, a call whose declared return
  relate-core's table knows, `count(*)` — and checks it against the
  signature registry's declared type strings through
  `kind_matches_proc_type`, the kind-level projection of the value
  matcher (the two answer alike for every kind a statement-text
  argument can spell). Everything a row decides stays the per-row
  binder's. The per-row binder keeps its check and now raises it
  through the same typed `invalid_argument_type` constructor its
  diverted executors already used, so every runtime argument-type
  rejection on the `CALL` path is one class.

## Alternatives considered

- **Typed imports on the `CallScope` import list itself** (each
  imported variable gaining an optional declared type). Rejected: the
  import list is read by the front's scope walks, the lowering, the
  planner's scope engine, export folding, pushdown eligibility and the
  executor's seed construction — every consumer across five crates
  would learn the typed form for a fact only the local-callables
  rewrite can produce. The origin already carries rewrite provenance
  (the redundant-`OPTIONAL` notification reads it); the contract rides
  it, and no `CallScope` consumer changes.
- **An error-raising expression the rewrite could emit** (guard the
  rebind with a type predicate and turn a false one into an error).
  Rejected: the dialect has no expression that raises a typed error —
  a false predicate can only filter rows silently, which would trade
  the type violation for a wrong-answer row.
- **Compile-time checking only** (refuse every statically-decidable
  mismatch, leave dynamic values unchecked). Rejected: the yielded-
  variable and parameter cases are exactly the runtime's, and the
  rewrite's own call-by-value shape (arguments materialized once per
  outer row, [ADR-0382](./0382-local-callables.md)) makes the import
  binding the natural per-row checkpoint.

## Consequences

- Calls that silently ran with a mistyped value now fail: locally with
  the compile-time sentence whenever the argument's own text decides
  its kind, otherwise at execution with the typed runtime error; on
  the registry path one stage earlier than before for
  statically-decided arguments. Every call that satisfied its declared
  types before still runs — the admission table subsumes the pinned
  literal rule exactly (the numeric pair both directions, null fitting
  every declared type).
- A local function with typed parameters never takes the inline
  expansion (ADR-0813): a typed call keeps the subquery rewrite, so
  the runtime check has its carrier. Cost is speed, never meaning —
  the inline gate's own principle.
- `CallOrigin` gains a variant in both the parser AST and the IR; the
  lowering maps it one-to-one and the redundant-`OPTIONAL`
  notification treats it like `Synthesized` (never user-authored,
  never `OPTIONAL`).
- The facade's `CALL` validation argument check and the executor's
  per-row binder answer through one matcher per layer
  (`kind_matches_proc_type` / `matches_normalized_type`), both in the
  registry's home beside the type strings they interpret, so
  compile-time and runtime cannot drift.
- The eval-suite ratchet only moves up: scenarios that pinned these
  rejections were failing before this change and begin passing;
  currently-passing scenarios are unaffected (valid calls keep
  running, and every sentence family the literal rules already raised
  is unchanged).
