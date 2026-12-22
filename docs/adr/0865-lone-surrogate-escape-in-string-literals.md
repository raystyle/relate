---
type: adr
area: cypher
claim: 1a328123a4b05a0b846ec90398c88c423e7f3a20
date: 2026-12-10
deciders: the maintainers
name: 0865-lone-surrogate-escape-in-string-literals
status: accepted
tags:
  - dialect
  - parser
  - values
title: A lone surrogate escape in a string literal reads as U+FFFD
REFERENCES:
  - "[[adr/0505-parse-pipeline-token-and-string-representation]]"
  - "[[adr/0619-source-level-unicode-escapes]]"
---

# 0865: A lone surrogate escape in a string literal reads as U+FFFD

## Context

A `\uXXXX` escape that names a surrogate (U+D800..U+DFFF) and is not the
first half of an adjacent high-then-low pair was rejected by the string
lexer with `InvalidUnicodeLiteral`: Relate strings are UTF-8 and cannot hold
a lone surrogate, and the lexer refused to drop or corrupt it silently. The
reference server accepts it. Measured on a Neo4j 2026.09 server:

- `size('\uD83D')` and `size('\uDE00')` are 1; the valid pair
  `'\uD83D\uDE00'` is one code point.
- `'\uD83D' = '\uDE00'` is true: both read as the same substitute
  character.
- `size('\uDE00\uD83D')` is 2 and `'\uD83D' + '\uDE00' = '\uD83D\uDE00'`
  is false: only an adjacent high-then-low escape pair is a code point;
  every other surrogate escape is one substitute character.

A query that runs there failed here with a syntax error, so the dialect
floor was narrower than the server's.

## Decision

1. A surrogate escape that is not part of an adjacent high-then-low pair is
   one U+FFFD REPLACEMENT CHARACTER in the decoded string, in plain string
   literals and in interpolated string literals alike.
2. An adjacent high-then-low pair stays the single supplementary code
   point, unchanged.
3. Other malformed escapes (fewer than four hex digits, non-hex digits) keep
   `InvalidUnicodeLiteral`.
4. Unchanged by this decision: backtick names keep their text verbatim (they
   carry no escapes), and a source-level escape outside a string literal
   keeps [ADR-0619](./0619-source-level-unicode-escapes.md)'s rule that a
   surrogate value is not an escape and stays rejected.

## Alternatives considered

- **Keep rejecting and document the divergence.** Typed and loud, but a
  query the reference server accepts fails here for a value it cannot
  round-trip either. Rejected: parity on the observed behaviour wins.
- **A string model that holds lone surrogates.** Exact, but every string
  consumer, storage codec and wire format would change for a value no real
  data carries. Rejected.
- **Substitute behind a preview gate.** The substitution matches observed
  server behaviour, so a gate only delays parity. Rejected.

## Consequences

- `size`, equality and concatenation over these literals match the
  reference server.
- A deliberate, documented departure from the lexer's earlier rule that no
  escape is silently replaced; the substitution is the one case, and it is
  what the reference server does.
- The Cypher syntax reference documents the rule; the lexer tests pin the
  pair, lone high, lone low, low-then-high and the interpolated-literal
  forms.
