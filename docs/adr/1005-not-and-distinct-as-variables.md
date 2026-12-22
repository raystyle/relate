---
type: adr
area: cypher
claim: e502add14e5acef8e77b0f267d930f03d1e22451
date: 2026-12-21
deciders: Relate maintainers
name: 1005-not-and-distinct-as-variables
status: accepted
tags:
  - dialect
  - parser
title: NOT and DISTINCT are variables when no operand or return item can follow
REFERENCES:
  - "[[adr/0191-keywords-as-symbolic-names]]"
  - "[[adr/0792-all-is-a-variable-when-no-item-follows]]"
---

# 1005. `NOT` and `DISTINCT` are variables when no operand or return item can follow

## Context

[ADR-0191](./0191-keywords-as-symbolic-names.md) permitted keywords to act as
unquoted symbolic names and variables where unambiguous, but left 20 reference
rows as syntax errors where existing keyword meanings took precedence.
[ADR-0792](./0792-all-is-a-variable-when-no-item-follows.md) resolved four
of those rows for `ALL` by treating `ALL` directly after `RETURN` or `WITH` as
a variable whenever no return item can follow it.

Fourteen reference rows for `NOT` and `DISTINCT` remained syntax errors:
four for `DISTINCT` (`ref-return-bare/DISTINCT`, `ref-with-first/DISTINCT`,
`ref-comparison/DISTINCT`, `ref-property-base/DISTINCT`) and ten for `NOT`
(`ref-return-bare/NOT`, `ref-with-first/NOT`, `ref-with-after-comma/NOT`,
`ref-where/NOT`, `ref-order-by/NOT`, `ref-property-base/NOT`,
`ref-list-element/NOT`, `ref-comparison/NOT`, `ref-function-arg/NOT`,
`ref-aggregate-arg/NOT`).

In Neo4j (Cypher 25), `MATCH (NOT) RETURN NOT`, `MATCH (DISTINCT) RETURN DISTINCT`,
`WITH 1 AS not RETURN not`, `WITH 1 AS distinct RETURN distinct`, and each of
the corresponding reference shapes parse without error and resolve `not` and
`distinct` as variables. In Relate, while `parse_node_pattern` already accepted
`(NOT)` and `(DISTINCT)` as variable bindings via `TokenType::is_schema_name()`,
reading them back failed with an unexpected token syntax error:
- `distinct_is_modifier` only checked whether the token following `DISTINCT` was
  not `AS`, consuming `DISTINCT` as a row modifier even at clause boundaries or
  before infix operators where no item could follow.
- `parse_not` unconditionally consumed `NOT` as prefix unary negation even when
  the following token could not begin an operand expression.

## Decision

1. **`DISTINCT` as a variable.** Directly after `RETURN` or `WITH`, `DISTINCT`
   is the row modifier only when a return item can follow, sharing the exact
   lookahead predicate introduced for `ALL` in ADR-0792 (`projection_modifier_item_follows`).
   When the next token cannot start an item (clause boundaries, EOF, semicolon,
   closing bracket, comma, dot, or any token classified by `TokenType::cannot_start_operand`),
   `DISTINCT` is an ordinary variable expression.

2. **`NOT` as a variable.** In expression position, `NOT` is parsed as unary
   prefix negation only when an operand expression can follow. When the next
   token cannot start an operand expression — clause boundaries or any token
   classified by `TokenType::cannot_start_operand` (delimiters, closers, separators,
   multiplication, ordering modifiers, conditional arms, or infix-only operators) —
   `NOT` is not consumed as prefix negation and falls through to the primary
   variable reader (`TokenType::is_schema_name()`), reading the variable `NOT`.
   Chained `NOT NOT` continues to read the outer `NOT` as unary negation and the
   inner `NOT` as the variable when no further operand follows.

3. **What stays unchanged:**
   - `RETURN DISTINCT <item>`, `RETURN DISTINCT *`, and `WITH DISTINCT <item>`
     continue to parse as projection modifiers.
   - `RETURN NOT <expr>` and `RETURN NOT NOT <expr>` continue to parse as unary
     negation.
   - `RETURN NOT + 1` remains a syntax error (unary plus is not accepted
     directly after prefix `NOT`).
   - `RETURN DISTINCT + 1` continues to parse as `DISTINCT` modifier followed
     by unary `+1` (and `WITH 1 AS DISTINCT RETURN DISTINCT + 1` as addition).
   - `count(DISTINCT ...)` and `count(DISTINCT)` remain set quantifiers inside
     function calls (`count(DISTINCT)` remaining an error for missing argument).
   - `NOT[0]` remains an error as `[` introduces an operand (list literal or
     comprehension), matching Neo4j.

## Consequences

- `MATCH (NOT) RETURN NOT` and `MATCH (DISTINCT) RETURN DISTINCT` parse and
  execute cleanly, as do all 14 retired reference rows.
- The 14 `NOT` and `DISTINCT` rows are removed from `EXCEPTION_IDS` in the
  parser tests; the exception table shrinks from 30 to 16 rows (leaving only
  the 16 over-acceptance rows).
- Unbound `RETURN NOT` and `RETURN DISTINCT` fail semantic analysis as undefined
  variables rather than failing at parse time, matching Neo4j.
