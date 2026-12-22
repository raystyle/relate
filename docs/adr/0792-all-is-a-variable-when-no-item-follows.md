---
type: adr
area: cypher
claim: 57691c34584a7b6b31d1ee3042e9d3e718c7221c
date: 2026-12-06
deciders: Relate maintainers
name: 0792-all-is-a-variable-when-no-item-follows
status: accepted
tags:
  - dialect
  - parser
title: ALL after RETURN or WITH is a variable when no return item can follow
REFERENCES:
  - "[[adr/0191-keywords-as-symbolic-names]]"
---

# 0792. `ALL` after RETURN or WITH is a variable when no return item can follow

## Context

[ADR-0191](./0191-keywords-as-symbolic-names.md) let keywords act as
variables, and kept the `RETURN`/`WITH` projection modifier `ALL` ahead of the
variable reading. Four reference rows stayed syntax errors on that ground:
`ref-return-bare/ALL`, `ref-with-first/ALL`, `ref-comparison/ALL` and
`ref-property-base/ALL`. Neo4j accepts every one of them: probed live on 2026.05 (Cypher
25), `WITH 1 AS all RETURN all`, `RETURN all, 2 AS b`, `WHERE all = 1` and
`RETURN ALL < 2` all read `all` as a variable. Neo4j's own acceptance suite
relies on it (`SHOW CONSTRAINTS YIELD name AS all … RETURN all, unique`).

The same probe shows where the modifier still wins in Neo4j: `RETURN ALL 1
AS x`, `RETURN ALL + 1`, `RETURN ALL -1` and `RETURN ALL [0]` treat `ALL`
as the modifier because an expression follows; `RETURN ALL DISTINCT 1` stays
an error; `all(x IN … WHERE …)` stays the quantifier; `count(all)` stays the
set quantifier with a missing argument.

## Decision

After `RETURN` or `WITH`, `ALL` is the projection modifier only when a return
item can follow it. When the next token cannot start an item, `ALL` is an
ordinary variable, the same keyword-priority rule `DISTINCT` already follows
before `AS`. The next tokens that make `ALL` a variable:

- the item ends: `AS`, `,`, `;`, `)`, `}`, the end of the statement, `.`
- a tail or clause keyword follows: `ORDER`, `SKIP`, `LIMIT`, `WHERE`,
  `UNION`, `RETURN`, `WITH`, `MATCH`, `OPTIONAL`, `UNWIND`, `CREATE`, `MERGE`,
  `DELETE`, `DETACH`, `SET`, `REMOVE`, `FOREACH`, `CALL`, `LOAD`
- an infix-only operator follows -- an operator that only sits between two
  operands and cannot start an expression; the membership is
  `TokenType::is_infix_only_operator`, the one home of the set

Unchanged: `RETURN ALL <item>`, `ALL(` as the quantifier function, the
in-`fn(` set quantifiers, `GROUP BY ALL`, and the syntax error for
`ALL DISTINCT`. A variable that was never bound still fails semantic
analysis (`RETURN all` with nothing in scope), as in Neo4j.

## Consequences

- `WITH 1 AS all RETURN all` and the projection spellings above parse and run.
- Those four reference rows move out of ADR-0191's exception list; the exception
  table in the parser tests shrinks from 34 to 30 rows.
- `RETURN ALL` alone no longer fails at parse time; it fails as an undefined
  variable, the Neo4j outcome.
- `DISTINCT` and `NOT` keep ADR-0191's decision.

## Later references

[ADR-1005](./1005-not-and-distinct-as-variables.md) moves `DISTINCT` and `NOT`
from ADR-0191's exception list to accepted: `DISTINCT` after `RETURN` or `WITH`
shares the lookahead predicate with `ALL` when no return item can follow, and
`NOT` in expression position is a variable when no operand expression can follow.
