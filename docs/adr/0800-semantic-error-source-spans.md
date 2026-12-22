---
type: adr
area: engine
claim: c102c7e56eea57a85aa60f96c55e9e047877c3ad
date: 2026-12-06
deciders: Relate maintainers
name: 0800-semantic-error-source-spans
status: accepted
tags:
  - errors
  - parser
  - semantics
  - output
title: Semantic errors carry an optional source span, rendered per surface
REFERENCES:
  - "[[adr/0003-tck-named-error-kinds]]"
  - "[[adr/0290-syntax-error-position]]"
  - "[[adr/0194-cli-error-envelope-and-exit-codes]]"
  - "[[adr/0260-trust-boundary-error-sanitization]]"
  - "[[adr/0046-cypherlite-parser-memorydb-runtime]]"
---

# ADR-0800: Semantic errors carry an optional source span, rendered per surface

## Context

Neo4j appends `(line L, column C (offset: O))` and a caret display under the
query to its compile-time semantic rejections (type mismatches, coercion,
arity). No Relate semantic check prints a position: the sentence form is the
whole message.

The infrastructure to change that does not exist:

- Parser **tokens** carry `line`/`col`; **AST nodes carry no position**.
  Only `ParseError` (syntax failures) knows where it happened, and its
  rendering is [ADR-0290](./0290-syntax-error-position.md)'s.
- `EngineError::Semantic` is `{ kind, message }`. Validation passes in
  `relate-front` (`validate/*`) raise it from AST shapes that have already
  lost their source location.
- The public `relate::Error::Semantic(String)` and each surface's failure
  mapping (Bolt, HTTP, Python, wasm, the CLI envelope) see only the string.

So this is an error-infrastructure decision, not a per-rule one. Spans must
be threaded parser → AST → validation → typed error → surface, and the
rendered form chosen once.

## Decision

1. **A span is a byte range.** `Span { start: u32, end: u32 }` over the
   statement text the parser was given, defined in `relate-model` (the lowest crate both the parser and the error channel already depend on). Line and
   column are derived on demand from the source (never stored beside the
   range), using the one windowing/char-boundary logic `ParseError` already
   owns, so a multi-byte character before the error cannot shift the caret.
   Offsets are statement-relative, as `ParseError` positions are today.

2. **Pilot scope: expression nodes only.** The parser records a span on
   every `Expr` node; clause, pattern and DDL nodes stay span-free until a
   later ADR extends them. The AST gains the span without changing node
   equality: spans are excluded from `PartialEq`/`Hash`, so plan caching,
   normalization and every AST-equality test are unchanged.

3. **One error family first: static expression checks.** The rules in
   `validate/static_types`, `static_calls`, `static_literal`
   (type/coercion/arity mismatches decidable from the statement text) raise
   spanned errors. All other semantic families keep the current form and
   are migrated one family per change, each repinning its own corpus rows.

4. **Spanned errors are a wrapper, not a new variant per family.**
   `relate_core::Error` gains one variant, `Located { error: Box<Error>,
   span: Span }`, and `EngineError::Semantic` gains `span: Option<Span>`.
   `Error::span()` returns the position and `Error::unlocated()` the inner
   error; every classification (`kind()`, class, GQLSTATUS, surface code
   mapping) reads through the wrapper to the inner error, so conformance
   matching and Neo4j codes are untouched. `None`/absent is the unspanned
   form and renders exactly as today. `EngineError::semantic(kind, msg)`
   stays and yields `None`; `semantic_at(kind, msg, span)` is the spanned
   form. This is the public-API change: `Error` is a public enum, so the
   new variant is a documented addition (spec, bindings, client
   references updated in the implementation).

5. **The error carries data; the renderer renders.** The span travels
   only as structured data: `message` stays the bare sentence and `Display`
   of a `Located` error is its inner error's `Display`, byte-for-byte. No
   layer below a surface formats a position. One renderer in
   `relate-error` turns `(error, source)` into the Neo4j form
   `message (line L, column C (offset: O))` plus the excerpt and caret
   lines, reusing `ParseError`'s excerpt window. Line and column are
   derived there from the span and the statement text.

6. **Per-surface rendering, aligned metadata.** Each surface calls the
   renderer with the statement it owns and exposes the same structured
   fields:
   - CLI: rendered suffix and caret lines on stderr as in
     [ADR-0290](./0290-syntax-error-position.md); `line`, `column`,
     `offset` in the [ADR-0194](./0194-cli-error-envelope-and-exit-codes.md)
     envelope.
   - Bolt / HTTP: the rendered text as the failure message (what Neo4j
     drivers display) and `line`, `column`, `offset` as metadata.
   - Python / wasm / C ABI: the same three integers plus the rendered
     text.
   - A surface that can expose a piece gets it in the same change
     (result-metadata alignment rule); a surface that cannot says so in its
     spec.

7. **Sanitization is unchanged.** The excerpt passes through the
   [ADR-0260](./0260-trust-boundary-error-sanitization.md) sanitizer; the
   caret is rebuilt from the column, never trusted verbatim, and windowing
   bounds the echoed source for pathological one-line statements.

8. **Migration is explicit.** Corpus rows that pin an affected message
   text are repinned in the implementation change with the Neo4j form;
   rows for unmigrated families are untouched. A spanned error whose span
   cannot be resolved against the source (a synthesized node) falls back
   to the unspanned form rather than printing a fabricated position.

## Consequences

- Span plumbing touches the parser's expression constructors once; later
  families reuse it without parser changes beyond their own node kind.
- Two forms of `Semantic` error coexist during the migration, visible to
  users as "some semantic errors have a position". The family list is the
  migration ledger.
- The public `Error` enum gains the `Located` variant; exhaustive matches
  outside the workspace must handle it (read through with
  `Error::unlocated()`).
- Memory per AST node grows by eight bytes on expression nodes; the
  planner-IR is unaffected because spans do not cross lowering.

## Alternatives considered

- **Bake the suffix into `message`.** Smallest change, matches Neo4j
  bytes, but breaks the byte-for-byte message invariant for every migrated
  row at once, gives surfaces no structured position, and cannot render a
  caret later.
- **Spans on every node and every family at once.** One repin, but a
  parser-wide change and a corpus-wide diff in one review; rejected for
  blast radius.
- **Line/column stored on nodes instead of a byte range.** Duplicates what
  the range plus source already determine and invites the column-unit
  mismatch (byte vs char) `ParseError` already had to fix.

## Later references

- [ADR-0824](./0824-located-error-position-resolved-at-connection.md) settles
  who supplies the statement text for the renderer: the engine resolves the
  position once at the connection boundary and the surfaces read it.
