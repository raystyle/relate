---
type: adr
area: engine
claim: 0a0ae2c583d82a1f3cc55c8253d4debc534919c4
date: 2026-12-10
deciders: Relate maintainers
name: 0867-source-spans-cover-every-statement-construct
status: accepted
tags:
  - errors
  - parser
  - semantics
title: Source spans cover every statement construct; every semantic rejection is located
REFERENCES:
  - "[[adr/0800-semantic-error-source-spans]]"
  - "[[adr/0824-located-error-position-resolved-at-connection]]"
  - "[[adr/0290-syntax-error-position]]"
  - "[[adr/0260-trust-boundary-error-sanitization]]"
---

# ADR-0867: Source spans cover every statement construct; every semantic rejection is located

## Context

[ADR-0800](./0800-semantic-error-source-spans.md) put a byte-range span on
every expression node and made the static expression checks report a
position; [ADR-0824](./0824-located-error-position-resolved-at-connection.md)
resolved it to line, column and offset once at the connection and exposed it on
every surface and client. Both were deliberately scoped: decision 2 of
ADR-0800 left pattern, clause and DDL nodes span-free "until a later ADR
extends them".

That scoping leaves the larger part of the semantic checks unlocated, and
the pilot is not a stopping point: a user cannot tell which constructs are
covered, so partial coverage reads as inconsistency. Neo4j
appends `(line L, column C (offset: O))` to nearly every compile-time semantic
rejection; Relate does so only for rules that fire on an expression. A
rejected pattern, an invalid label expression, a variable bound twice, a
`DELETE` of a non-entity, a `RETURN` that conflicts with its `ORDER BY`, a
misplaced clause and a bad `CALL` all print the bare sentence today, although
the engine knows exactly which source text is at fault. Roughly 270 raise
sites in about 25 validation modules sit behind span-free nodes: the pattern
and match-shape checks, the write-clause checks (`CREATE`, `MERGE`, `SET`,
`REMOVE`, `DELETE`), projection and aggregation scope, structure and variable
scope, call-site checks, and the command constructs (schema `CREATE`/`DROP`
`INDEX`/`CONSTRAINT`, `SHOW`, `ALTER DATABASE`, `USE`, `LOAD CSV`,
`FOREACH`, `UNWIND`, `IN TRANSACTIONS`, conditional and `SEARCH` clauses).

The error channel, the renderer, the surfaces and the clients need no change:
a located error already flows through them. What is missing is the span on
the nodes those rules inspect.

## Decision

1. **One span carrier for every node.** `relate-model` gains `SourceSpan`,
   a `Copy` newtype over `Option<Span>`, the generic wrapper
   `Spanned<T> { node: T, span: SourceSpan }`, and the trait `HasSpan`.
   `Spanned<T>` derefs to `T`, and its `PartialEq` and `Hash` delegate to `T`
   and ignore the span, so plan caching, normalization and every AST-equality
   test are unchanged, exactly the invariant ADR-0800 set for `Expr`. `Expr`
   implements `HasSpan` through its existing field, so a rule reads
   `EngineError::semantic(..).located(node.span())` for any node kind. `None` still marks a
   synthesized node and is never replaced by a fabricated range.

2. **A span's start is the node's anchor.** The position rendered for a
   node is where the reference engine reports it: the operator token of an
   infix, postfix or property expression (`a.x`, `a[0]`, `a + b`, `a IS NULL`,
   `a:L`), a parenthesized expression's inner start, otherwise the node's
   first token. `end` is the end of the node's last token. Only `start` is
   rendered, so a parent's start may lie after a child's; no consumer may
   slice source text by a span or assume a parent covers its children.
   This corrects ADR-0800's expression spans, which started at the left
   operand and so disagreed with the reference for infix operands.

3. **Every statement construct gets a span.** The end state is a span on
   every AST node a semantic rule can blame, with no construct exempt:
   - **Pattern family:** `PatternPath`, `NodePattern`, `RelPattern`,
     `QuantifiedPathPattern`, each spanning its full text, plus a
     `label_span` on `NodePattern` and the relationship pattern's type
     expression covering the whole label expression. Operators inside a label
     expression are spanned where a rule needs to blame one.
   - **Clause family:** every clause struct (`MATCH`, `CREATE`, `MERGE`,
     `DELETE`, `SET`, `REMOVE`, `RETURN`, `WITH`, `UNWIND`, `FOREACH`,
     `LOAD CSV`, `CALL`, `CALL { }`, `IN TRANSACTIONS`, `USE`, the
     conditional and `SEARCH` clauses, standalone `ORDER BY`) spans keyword to
     end, and the items a rule can single out (`SetItem`, `RemoveItem`,
     `ReturnItem`, `OrderByItem`, `WhenBranch`, index and join hints, scan
     hints, procedure output columns) span their own text.
   - **Command family:** the schema nodes (`CREATE`/`DROP` `INDEX` and
     `CONSTRAINT` with their names, options and entity types), the `SHOW`
     nodes, `ALTER DATABASE` and the other administration commands span their
     text and the parts a rule rejects (the option map, the offending name,
     the unsupported form).
   A construct is not out of scope because it is rarely used or because its
   rejection is "by command shape": a rejected `CREATE DATABASE` points at
   the statement as Neo4j does.

4. **A rule reports the narrowest node at fault.** Each rule names the node
   it blames (the variable's pattern, the offending item, the label
   expression), never the whole clause when a part is at fault, and never a
   span inferred from a neighbour. A rule whose node is unspanned
   (synthesized) raises the unlocated form, as ADR-0800 decision 8 already
   says.

5. **Neo4j parity both ways.** The reported position matches the one Neo4j
   gives for the same statement, checked live before a family is migrated. A
   rule for which Neo4j prints no position stays unlocated here, and the
   differing rows are recorded rather than guessed at.

6. **One change, with a provocation table, and it finishes.** Every family
   lands together: the spans on every construct, every semantic raise site
   moved to `semantic_at`, and one table-driven integration test (statement,
   expected line/column/offset per rule) covering them all. A rule is either
   located, or recorded in the table as deliberately unlocated because Neo4j
   prints no position for it (decision 4). The table is the ledger: a rule
   appears in it exactly when it is located. A guard fails when a semantic
   raise site is neither located nor in the table's unlocated list, so a new
   rule cannot ship unlocated by accident. Corpus rows that pin an affected
   message are repinned in the same change, as ADR-0800 decision 8 requires.

7. **Nothing downstream changes.** Rendering, sanitization, the per-surface
   exposure and the client accessors are ADR-0800's and ADR-0824's and stay as
   they are; a newly located rule shows its position on every surface in the
   same change that locates it, with no surface or client edit.

8. **Boundary.** Parse-time rejections already carry the syntax position
   ADR-0290 defines and are outside this change. Rejections raised in the
   planner (the IR has no spans) or the executor are backstops behind the
   front end's own checks; where one is the only check for a rule, the rule
   is listed as unlocated with the reason, after a live check of what the
   reference prints.

## Consequences

- The position suffix is the renderer's; the ABI and surfaces carry
  line/column/offset as structured fields. Corpus rows that pin rendered
  message text are repinned, and the change carries a changelog fragment.
- Node structs grow by a span slot (8 bytes plus the `Option` tag, padded),
  and the parser's pattern and clause builders take a start offset the way
  the expression builders already do. The planner IR is unaffected because
  spans do not cross lowering.
- The change is large (about 270 raise sites in about 25 modules) but
  mechanical; the provocation table is the review aid.
- A clause is held as `Spanned<..>` in its `Clause` variant and stamped once
  at the parser's clause entry; items consumed as slices (`ReturnItem`,
  `SetItem`, `RemoveItem`, `OrderByItem`, hints) carry the span as a field.
- Code that builds these nodes (the normalizer, desugaring, tests) wraps
  them with `Spanned::synthetic(node)`.

- **What lands and what is listed.** The front end's rules are located and
  checked against the reference by `semantic_positions.rs`: a `LOCATED` table
  (positions equal to the reference's), a `DEVIATIONS` table (both locate, at
  different tokens), an `UNLOCATED` table (the reference prints none) and a
  `GAPS` table. A gap is a rule the reference locates that a layer below the
  front end raises without a span — a planner or executor rule such as the
  conclusion rule (`MATCH (n)` alone), aggregation in `WHERE`, arity and
  unknown-function rejection, or a non-grouped variable beside an aggregate —
  because the IR carries no spans. A gap that gets closed fails its test
  until it moves to `LOCATED`. The guard `raise_sites_tests.rs` fails on any
  semantic raise site in the front end that is neither located nor listed in
  `unlocated_raise_sites.txt` with its reason. Carrying clause and
  expression positions through lowering, so the planner can locate its own
  rules, is the follow-up that empties `GAPS`.
- Parse-time rejections keep the syntax position of ADR-0290.

## Alternatives considered

- **A side table of spans keyed by node id.** Keeps the node structs
  untouched, but needs stable node ids the AST does not have and a second
  structure that normalization and desugaring would have to keep in step.
- **One family per change.** Smaller reviews, but it leaves the language
  half-located for the length of the campaign and repeats the repin per
  family; rejected in favor of a single change.
- **A `span` field on each node struct.** Works, but repeats the field and
  its equality handling on every node; the shared wrapper states it once.
- **Stopping at the expression, pattern and clause families.** Rejected: it
  would leave schema, `SHOW` and administration rejections bare, repeating
  the pilot's inconsistency one level up.
- **Locate by clause only.** Cheap, and already better than nothing, but it
  points at the whole clause where Neo4j points at the offending token, so
  carets and columns would disagree with the reference.

## Later references

- [ADR-0921](./0921-clause-spans-write-before-call-in-transactions.md) carries
  `SourceSpan` across lowering onto mutating and procedure-call
  `relate_ir::Clause` variants and locates `WriteBeforeCallInTransactions` on
  the offending write clause, closing its `GAPS` row.
