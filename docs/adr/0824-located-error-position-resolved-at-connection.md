---
type: adr
area: engine
claim: 719ad9d2e7145d823c7907113baa6c632d1cf079
date: 2026-12-08
deciders: Relate maintainers
name: 0824-located-error-position-resolved-at-connection
status: accepted
tags:
  - errors
  - output
  - surfaces
title: A located error carries its resolved position, filled once at the connection boundary
REFERENCES:
  - "[[adr/0800-semantic-error-source-spans]]"
  - "[[adr/0290-syntax-error-position]]"
  - "[[adr/0194-cli-error-envelope-and-exit-codes]]"
  - "[[adr/0260-trust-boundary-error-sanitization]]"
  - "[[adr/0502-typed-c-abi-v2]]"
---

# ADR-0824: A located error carries its resolved position, filled once at the connection boundary

## Context

[ADR-0800](./0800-semantic-error-source-spans.md) put a byte-range `Span` on
`Error::Located` and decided that a single renderer derives
`(line, column (offset))` and the caret from `(error, source)`. It left open
who supplies `source`. The static expression checks now raise located errors,
and no surface exposes the position, because none has the statement text where
it builds its error shape:

- the C ABI, Bolt and HTTP error shapes are built from the `Error` alone
  (`engine_error_json(e)`, `engine_error`, the failure mapping);
- a streamed or pulled failure reaches the surface long after the statement
  was handed over;
- the CLI splits a script into statements, so only the statement text, not the
  script, is the right source for a statement-relative position.

The engine, by contrast, always holds the statement at the point it returns an
error: `Connection` runs one statement per call.

## Decision

1. **The position is resolved once, in the engine, where the statement is.**
   `Error::Located` carries `{ error, span, position }`, where
   `position: Option<Position>` and
   `Position { line, column, offset, source_line }` — the 1-based line, the
   1-based character column, the byte offset of the span start, and the text
   of that source line. `Error::at(span)` leaves `position` `None`.
   `Error::resolve_position(self, statement)` fills it from the statement text
   (via `Span::line_col`) and is idempotent. It is a no-op on an error that is
   not located, and leaves `position` `None` when the span does not fit the
   text (a synthesized or foreign span): never a fabricated position.

2. **One call site per statement entry.** `Connection`'s statement entry
   points (query, execute, classify, and the cancellable, streamed and pulled
   variants) resolve the position of any `Err` once, on the way out, with the
   statement text they were given. No surface resolves a position.

3. **Surfaces read data.** A surface reads `Error::position()` and never
   derives line or column itself:
   - the Display text of a located error is unchanged
     ([ADR-0800](./0800-semantic-error-source-spans.md)); a renderer in
     `relate-error` produces the Neo4j form
     `<message> (line L, column C (offset: O))` and the excerpt and caret
     lines, from the `Position` alone;
   - CLI: the suffix and caret on stderr as in
     [ADR-0290](./0290-syntax-error-position.md), with `line`, `column`,
     `offset` in the [ADR-0194](./0194-cli-error-envelope-and-exit-codes.md)
     envelope;
   - Bolt and HTTP: the failure message carries the rendered suffix (what
     Neo4j drivers display); the failure metadata carries the position as a
     structured `{ line, column, offset }`;
   - C ABI, Python and wasm: the error shape gains `line`, `column` and
     `offset` (absent when the error is unlocated), beside the message.

4. **Sanitization is unchanged.** The excerpt is engine-sourced text and
   crosses the same sanitizer as any engine text
   ([ADR-0260](./0260-trust-boundary-error-sanitization.md)); the caret is
   rebuilt from the column, never trusted verbatim, and the echoed line is
   windowed for pathological one-line statements.

5. **Classification is unchanged.** Every classifier reads through `Located`
   to the inner error ([ADR-0502](./0502-typed-c-abi-v2.md));
   `position` never enters a classification.

## Consequences

- No surface needs the statement text, so streamed and pulled failures render
  the same as immediate ones.
- `Located` grows by the position (a small owned line); only located errors
  pay it, and only after a rejected statement.
- The ADR-0800 statement that line and column are "never stored" is amended
  for the resolved copy only: the span stays the source of truth, the
  `Position` is a derived cache filled at the boundary.
- A script position is not offered: positions are statement-relative, as the
  syntax-error positions already are.

## Alternatives considered

- **Thread the statement into each surface's renderer.** Matches ADR-0800 as
  written, but touches every error-building site in six surfaces and cannot
  render a failure that surfaces after the statement text is out of scope.
- **Bake the suffix into the message.** Smallest change, but loses the
  structured position and breaks the byte-for-byte message invariant for
  every located error at once.

## Later references

- [ADR-0800](./0800-semantic-error-source-spans.md) leaves the source of the
  statement text open; this ADR settles it.
