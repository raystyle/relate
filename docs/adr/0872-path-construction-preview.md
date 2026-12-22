---
type: adr
area: cypher
claim: 8e8fa923b176bc6d42ce597cc2e84e2442a33520
date: 2026-12-10
deciders: the maintainers
name: 0872-path-construction-preview
status: accepted
tags:
  - cypher
  - dialect
title: Reopen `path-construction` preview and settle `PATH [ ... ]` semantics
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0637-path-construction-and-concatenation-preview]]"
  - "[[adr/0662-preview-gate-sites]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0756-hidden-preview-rows]]"
---

# 0872: Reopen `path-construction` preview and settle `PATH [ ... ]` semantics

## Context

[ADR-0637](./0637-path-construction-and-concatenation-preview.md) introduced
`PATH [ ... ]` path construction and `p1 || p2` path concatenation behind two
preview rows (`path-construction` and `path-concatenation`) with tentative
assumptions, and [ADR-0756](./0756-hidden-preview-rows.md) hid both rows.

The Cypher path value construction specification has now settled on two points
that diverge from ADR-0637's tentative assumptions:

1. A single-node constructor `PATH [n]` is **not** accepted: because `path` is
   a non-reserved identifier commonly bound to lists, `PATH [x]` always parses
   as a subscript on variable `PATH`. The constructor requires at least a
   node–relationship–node triple (odd length ≥ 3).
2. A `null` element inside `PATH [ ... ]` raises a malformed-path data
   exception rather than returning `null`.

Path concatenation (`path-concatenation`) is an independent preview row
governed by [ADR-0637](./0637-path-construction-and-concatenation-preview.md)
and is unchanged by this ADR.

## Decision

Reopen `path-construction` as a listed [ADR-0371](./0371-preview-feature-gating.md)
preview row (dropping its hidden slot) and align the constructor's grammar,
static typing, and runtime semantics with the settled contract:

- **Opt-in and gate site.** `path-construction` resolves through all three
  [ADR-0719](./0719-store-committed-config-file.md) carriers (`RELATE_PREVIEW`,
  `--preview` / `OpenOptions.preview`, store-committed `relate.yaml`). Without
  the opt-in, any `PATH [e1, e2, ...]` fails closed with the authored preview
  error (`preview feature 'path-construction' is not enabled: set
  RELATE_PREVIEW=path-construction`).
- **Unambiguous multi-element parse; drop `ParseOption::PathConstruction`.**
  Because a comma can never follow a subscript index, `PATH [first, ...]`
  always parses as `ExprKind::PathConstruct`, while `PATH [x]` (no comma)
  always parses as `ExprKind::Subscript` (raising `UndefinedVariable` when
  `path` is unbound and indexing normally when bound) and `PATH []` fails as a
  parse syntax error. Removing the one-element heuristic removes
  `ParseOption::PathConstruction`, `ParseOptions::path_construction`, and the
  whole-statement `path` token scan; `path-construction` gates solely at the
  AST detector (`DetectorKind::PathConstruction`,
  [ADR-0662](./0662-preview-gate-sites.md)).
- **Arity.** `PATH [ ... ]` requires an odd number of at least three elements
  (`node, relationship, ..., node`). Even element counts (such as
  `PATH [p, r]`) are rejected during front-end statement validation with
  `SyntaxError` regardless of row count, with an executor arity check retained
  as defense-in-depth.
- **Null elements.** Any `null` element (literal, unmatched `OPTIONAL MATCH`,
  or function returning `null`) fails at evaluation with `InvalidArgumentValue`
  (`ArgumentFault::MalformedPath`, GQLSTATUS `22G0Z`), never returning `null`.
- **Types and static typing.** Even positions require `Node` and odd positions
  require `Relationship`; wrong element types raise `InvalidArgumentType`
  (statically during scoped argument validation when the element's non-null
  kind is known at compile time, otherwise at evaluation). `ExprKind::PathConstruct`
  has static type `Path` across scope tracking, boolean-position validation,
  and builtin-argument typing.
- **Direction, cycles, connectivity, and aggregates.** Relationships are
  accepted in either stored direction and keep their stored direction; cycles
  and repeated relationships are accepted. A relationship whose endpoints do
  not match its neighbouring nodes fails with `InvalidArgumentValue`
  (`ArgumentFault::MalformedPath`, GQLSTATUS `22G0Z`) without exposing internal
  IDs or property values. `Expr::PathConstruct` participates in aggregate
  projection bind-and-rebuild like every other compound expression.
- **`path-concatenation` unchanged.** `PreviewFeature::PathConcatenation` stays
  an independent preview scope under
  [ADR-0637](./0637-path-construction-and-concatenation-preview.md).

## Alternatives considered

- **Keep ADR-0637's one-element heuristic and null-returns-null semantics.**
  Rejected: both contradict the settled Cypher specification and create
  surprising parse ambiguity for `PATH [x]` depending on unrelated tokens in
  the statement.
- **Reject even arity in the parser instead of front-end validation.**
  Rejected: parsing all comma-separated `PATH [e1, e2, ...]` forms into
  `ExprKind::PathConstruct` lets the preview gate run first (so disabled stores
  consistently report the opt-in error) while enabled stores still reject even
  counts at compile time with `SyntaxError`.
- **Reopen `path-concatenation` together.** Rejected: the two features are
  independent and graduate on separate schedules.

## Consequences

- Users opt in with `RELATE_PREVIEW=path-construction`, `--preview
  path-construction`, or `relate.yaml`.
- Removing `ParseOption::PathConstruction` simplifies `relate-parser` (no
  whole-statement scan or interpolated-string option override) and keeps the
  preview gate at one AST detector site.
- Built paths carry `Value::Path` identical to matched paths (`IS TYPED PATH`,
  path functions, equality, `WHERE`, node-pattern `WHERE`, subqueries, and
  aggregate projections).
