---
type: adr
area: surface
claim: e70fbfb4806c99e65f2de31e38f8a6b614865883
name: 0819-mcp-write-cypher-returns-return-rows
status: accepted
tags:
  - mcp
  - result-metadata
title: MCP write_cypher returns the rows of a returning write beside its counters
REFERENCES:
  - "[[adr/0363-query-notifications]]"
---

# ADR-0819: MCP write_cypher returns the rows of a returning write beside its counters

## Context

The product MCP server's `write_cypher` documented "empty `columns`,
`columnTypes` and `rows`, the mutation counters under `stats`". The code
built empty `rows` but still took `columns` and `columnTypes` from the
executed result, so `CREATE (n:X {k: 1}) RETURN n.k AS k` answered
`columns: ["k"]` with `rows: []` — matching neither the docs nor the
statement. "Create, then return the new id" is a common agent write; the
Python and Node clients and the reference Neo4j MCP server's `write-cypher`
all return the `RETURN` rows, so an MCP agent had to issue a second
`read_cypher` to read back what it had just written.

## Decision

1. `write_cypher` answers the same canonical wire envelope as `read_cypher`:
   the statement's rows as objects under `rows` with matching `columns` and
   `columnTypes`, **and** the mutation counters under `stats`, with the
   always-present `notifications`, `plan` and timing members.
2. A writing statement without `RETURN` answers empty `columns`,
   `columnTypes` and `rows`, as before.
3. No new parameter: the rows are the statement's own result, bounded by the
   same per-statement row limit the tool already enforces, so there is no
   second mode to select.
4. The extension mount's `write_cypher` (ADR-0442) is a separate contract
   and is unchanged.

## Alternatives considered

- **Counters only, empty `columns`/`columnTypes`.** Matches the old text
  but forces a second call and diverges from the other clients. Rejected.
- **An opt-in `return_rows` parameter.** A second shape to document and test
  for no gain: returning rows costs nothing the statement did not already
  pay. Rejected.

## Consequences

- An agent reads the created ids from the write itself.
- A client that assumed empty `rows` on a write sees rows for a returning
  write; the envelope's keys and types are unchanged.
- `ResponseShape` is removed; both tools build one envelope.
