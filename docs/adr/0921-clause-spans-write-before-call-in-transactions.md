---
type: adr
area: engine
claim: ed5bb226a8c0b72ce18ee698cfe699ae9718929e
date: 2026-12-14
deciders: Relate maintainers
name: 0921-clause-spans-write-before-call-in-transactions
status: accepted
tags:
  - errors
  - parser
  - planner
  - semantics
title: Carry mutating-clause SourceSpans into relate-ir and locate WriteBeforeCallInTransactions
REFERENCES:
  - "[[adr/0210-call-in-transactions-batching]]"
  - "[[adr/0566-compile-time-static-rejections-are-syntax-errors]]"
  - "[[adr/0800-semantic-error-source-spans]]"
  - "[[adr/0824-located-error-position-resolved-at-connection]]"
  - "[[adr/0867-source-spans-cover-every-statement-construct]]"
---

# ADR-0921: Carry mutating-clause SourceSpans into relate-ir and locate WriteBeforeCallInTransactions

## Context

[ADR-0867](./0867-source-spans-cover-every-statement-construct.md) added
`SourceSpan`, `Spanned<T>`, and `HasSpan` to `relate-model` and stamped a
source span onto every clause node in `relate-parser`, while leaving
`relate-ir` span-free and recording planner-raised rules in
`semantic_positions.rs`'s `GAPS` table for follow-up lowering work.

`WriteBeforeCallInTransactions` (42I25) is one of those planner-raised
rules: it depends on the procedure registry's write predicate and on the
`NEXT`-chain write history accumulated during planner validation. Previously
it emitted the bare string
`WriteBeforeCallInTransactions: a write cannot precede CALL IN TRANSACTIONS`
with no write clause name, no remedy, and no source position.

## Decision

1. **Carry `SourceSpan` across lowering on mutating and procedure-call
   `relate_ir::Clause` variants.**
   - Re-export `SourceSpan` and `HasSpan` from `relate-core` alongside
     `Span` and `Position`.
   - Add `span: SourceSpan` to `relate_ir::Clause::{Create, Merge, Call,
     Delete, Set, Remove, Foreach}`, copied directly from each parser
     clause's `Spanned<T>.span` during lowering in `relate-front`.
     Hand-built and synthesized IR nodes use `SourceSpan::default()` (`None`).
   - Implement `HasSpan` for `relate_ir::Clause` (`Catalog` delegates to the
     wrapped parser clause's `span()`).
   - Because `SourceSpan`'s `PartialEq` and `Hash` ignore the wrapped span
     ([ADR-0867](./0867-source-spans-cover-every-statement-construct.md)),
     `relate_ir::Clause` keeps its derived `PartialEq` with zero equality
     change for tests, normalization, or plan caching.

2. **Record the first unbatched write site in `WriteHistory` and raise a
   located `WriteBeforeCallInTransactions` error naming the clause and remedy.**
   - `WriteHistory` in `relate-planner` stores `Option<WriteSite>`
     (`clause: &'static str` from the canonical `ir_clause_keyword`, plus
     `span: Option<Span>`) for the first unbatched write preceding
     `CALL { … } IN TRANSACTIONS` — in the same part, inside an enclosing
     `CALL { … }` / `WHEN` / `FOREACH` body, or in an earlier `NEXT` stage.
   - The rejection text becomes:
     `WriteBeforeCallInTransactions: <CLAUSE> writes before CALL { ... } IN TRANSACTIONS: run it as a separate statement first, or move it inside the subquery`.
   - When the write site carries `Some(span)`, the error is wrapped via
     `Error::at(span)` (`Error::Located`), so `Connection::resolve_position`
     ([ADR-0824](./0824-located-error-position-resolved-at-connection.md))
     surfaces `{ line, column, offset }` across WASM, CLI, Bolt, HTTP,
     C ABI, and all language clients without touching any surface crate.
     Unspanned IR stays unlocated (`None`) and never fabricates a position.
   - Pointing `Error::Located` at the offending write clause rather than at
     the trailing `CALL` clause tells callers which write triggered the rule
     in multi-line and `NEXT`-chained queries; `semantic_positions.rs` moves
     the row from `GAPS` to `DEVIATIONS`, recording the reference's `CALL`
     position beside Relate's write-clause position.

3. **Keep `Error::Syntax` (`Neo.ClientError.Statement.SyntaxError`, compile
   stage).**
   - `42I25` is a compile-time `SyntaxError` in Neo4j (`42001 / 42I25`) and
     in the compatibility suites ([ADR-0566](./0566-compile-time-static-rejections-are-syntax-errors.md)).
     Switching to `Error::Semantic` would flip the protocol error code and
     move classification from compile stage to runtime stage.

## Alternatives considered

- **Locate the error on the `CALL … IN TRANSACTIONS` clause instead of the
  preceding write clause.** Matches Neo4j's `(line, column, offset)` token
  in `semantic_positions.rs`'s `LOCATED` table, but in multi-line queries
  fails to identify where the offending write sits while the message names
  that write. Rejected; recorded explicitly in `DEVIATIONS`.
- **Store a parallel `clause_spans: Vec<SourceSpan>` alongside
  `SingleQuery::clauses`.** Avoids adding fields to `relate_ir::Clause`, but
  parallel vectors silently drift whenever a pass inserts, removes, or
  reorders clauses. Rejected.
- **Format `at line N` directly into the planner error string.** Violates
  [ADR-0800](./0800-semantic-error-source-spans.md) §5 and
  [ADR-0824](./0824-located-error-position-resolved-at-connection.md): the
  planner does not hold source text, and baking line numbers into the text
  omits structured `{ line, column, offset }` metadata on WASM, CLI, Bolt,
  HTTP, C ABI, and language clients. Rejected.
- **Move `WriteBeforeCallInTransactions` to `Error::Semantic`.** Breaks
  Neo4j `42001 / 42I25` error-class parity and shifts the error from compile
  stage to runtime stage. Rejected.

## Consequences

- `WriteBeforeCallInTransactions` names the offending write clause, gives
  the two remedies, and exposes structured `line`, `column`, and `offset` on
  every surface automatically.
- Mutating and procedure-call `relate_ir::Clause` variants grow by eight
  bytes (`SourceSpan`).
- Closes the `WriteBeforeCallInTransactions` entry in
  `semantic_positions.rs`'s `GAPS` table and establishes the `SourceSpan`
  pattern for closing remaining planner gaps.
