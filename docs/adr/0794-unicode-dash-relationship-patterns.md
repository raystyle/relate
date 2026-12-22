---
type: adr
area: cypher
claim: aea2bdf52a959ebf1acfa125ca7aa1137f42d003
date: 2026-12-06
deciders: Relate maintainers
name: 0794-unicode-dash-relationship-patterns
status: accepted
tags:
  - dialect
  - parser
  - pattern-matching
title: Relationship patterns accept the openCypher Unicode dash and arrowhead spellings; every operator stays ASCII
REFERENCES:
  - "[[adr/0056-opencypher-tck-language-contract]]"
  - "[[adr/0182-unicode-identifiers]]"
  - "[[adr/0619-source-level-unicode-escapes]]"
---

# ADR-0794: Relationship patterns accept the openCypher Unicode dash and arrowhead spellings; every operator stays ASCII

## Context

The openCypher grammar spells a relationship pattern from three
productions that each admit Unicode alternatives beside their ASCII
member: `oC_Dash` (12 spellings — the ASCII `-` plus U+00AD SOFT HYPHEN,
U+2010 HYPHEN, U+2011 NON-BREAKING HYPHEN, U+2012 FIGURE DASH, U+2013
EN DASH, U+2014 EM DASH, U+2015 HORIZONTAL BAR, U+2212 MINUS SIGN,
U+FE58 SMALL EM DASH, U+FE63 SMALL HYPHEN-MINUS, U+FF0D FULLWIDTH
HYPHEN-MINUS), `oC_LeftArrowHead` (the ASCII `<` plus U+27E8, U+3008,
U+FE64, U+FF1C) and `oC_RightArrowHead` (the ASCII `>` plus U+27E9,
U+3009, U+FE65, U+FF1E) — so `MATCH (a)⟨–[r]–⟩(b)` is grammar-legal
wherever `MATCH (a)<-[r]->(b)` is. The grammar's split is total: the
`oC_Dash` alternatives appear in `RelationshipPattern` and nowhere else;
its expression productions spell their operators as the literal ASCII
`-` ([ADR-0056](./0056-opencypher-tck-language-contract.md) carries the
floor contract).

Relate's lexer classified all 19 non-ASCII members as
`InvalidUnicodeCharacter` — the one-character rejection
[ADR-0182](./0182-unicode-identifiers.md) authors, which the TCK's
Mathematical3 [1] scenario pins for the subtraction position
(`RETURN 42 — 41` must raise a `SyntaxError` whose detail is
`InvalidUnicodeCharacter`). Live Neo4j's parser (its Cypher5/Cypher25
ANTLR grammar) confirms the acceptance shape: `arrowLine: ARROW_LINE |
MINUS`, `leftArrow: LT | ARROW_LEFT_HEAD`, `rightArrow: GT |
ARROW_RIGHT_HEAD` — the same three-token split with free per-position
mixing.

## Decision

1. **Three single-character token types** — `UnicodeDash`,
   `UnicodeLeftArrowHead`, `UnicodeRightArrowHead` — classified by one
   lexer helper (`lexer::unicode_pattern_symbol`) over the three
   code-point tables, each token borrowing its own literal (no fusion:
   the ASCII `->`/`<-` have no Unicode twins; the parser composes the
   single-character tokens). `TokenType::Dash` stays ASCII-only, so
   every operator site — additive/subtractive, unary minus, `-=`, the
   SHOW settings filter start, the vector dimension sign, list-slice
   negatives — matches `Dash` exactly and rejects the Unicode
   spellings without an edit: fail-closed by construction.
2. **Acceptance rides the existing head-composition arms** of
   `Parser::read_relationship_heads`: the plain head dash accepts either
   family; the spaced left head (ASCII `<` or a Unicode left head) is
   followed by a dash of either family; the tail read widens through
   `TokenType::is_relationship_tail` (+ the Unicode dash); the spaced
   right-head peek widens to the ASCII `>` or a Unicode right head. The
   classification widens in lockstep: `is_relationship_start` gains the
   Unicode dash and left head, the WHERE-variable lookahead's
   relationship-head entries with them, and the pattern-body superset
   and the expression-context gates derive. The spaced ASCII `<` head
   stays unclaimed in expression contexts and the DDL FOR-target
   lookaheads (the deferred split recorded on
   `is_relationship_start`); the Unicode left head carries no comparison
   meaning and is claimed wherever it appears. Graph-type declaration
   syntax keeps its CIP-fixed ASCII spelling.
3. **A Unicode pattern symbol surfaced where no rule accepts it is the
   character-level `InvalidUnicodeCharacter` rejection**, raised at the
   parser's one error-construction point (`error_at_token`) — the
   Mathematical3 [1] subtraction query keeps its detail and position
   now that the character lexes as a token instead of an error token.
4. **The code-point sets follow the openCypher grammar exactly**,
   including U+2212 MINUS SIGN, which live Neo4j's `ARROW_LINE` set
   excludes; a dash- or arrowhead-like code point outside the
   productions (U+1806, U+058A, U+2039, …) stays
   `InvalidUnicodeCharacter`.

## Alternatives considered

- **Widen `TokenType::Dash` over the Unicode dashes:** arithmetic and
  unary minus, `-=` and list-slice negatives match `Dash` at every
  site, so `RETURN 1 – 2` would parse — breaking the grammar's own
  split and the Mathematical3 [1] detail. Rejected.
- **Fuse the two-character Unicode spellings in the lexer** (`⟨–` as
  one token, an ASCII × Unicode fusion matrix): the parser already
  composes spaced heads, so fusing duplicates that composition at the
  token layer and multiplies the token set; Neo4j's own grammar keeps
  the three tokens single-character. Rejected.
- **Gate the spellings behind a preview feature:** the alternatives are
  floor grammar, not an extension; gating them would regress
  grammar-legal queries and no syntactic surface here is in flux.
  Rejected.
- **Keep rejecting the code points everywhere (status quo):** the floor
  grammar accepts them in relationship patterns and the floor is the
  contract. Rejected.

## Consequences

- `MATCH (a)-[r]–(b)` parses and runs; every spelling family — plain
  head dash, spaced left head, mixed ASCII/Unicode per position, spaced
  right head — lands on the same direction matrix as its ASCII twin.
  Single-dash forms (`(a)–⟩`, `(a)⟨-`, `(a)–`) stay rejections reported
  from the relationship pattern itself.
- The DDL FOR-target lookaheads (`CREATE INDEX`/`CREATE CONSTRAINT …
  FOR (…)`) follow the widened head set through `is_relationship_start`;
  the spaced ASCII `< -` head stays their one excluded spelling, the
  deferred acceptance recorded on the predicate.
- A source-level `\uXXXX` escape still cannot spell any of the
  characters ([ADR-0619](./0619-source-level-unicode-escapes.md)'s
  boundary: escapes widen whitespace and identifier text only), so
  `MATCH (a)\u2013(b)` keeps its rejection.
- The statement normalizer renders each token's own literal, so a
  Unicode-spelled pattern is its own cache template, exactly like the
  spaced ASCII spellings today.
