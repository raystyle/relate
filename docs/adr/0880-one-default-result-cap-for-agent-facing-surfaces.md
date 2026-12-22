---
type: adr
area: surface
claim: 58fa611902f88f367d044ea5741ddc1f5d2daed3
date: 2026-12-10
deciders: the maintainers
name: 0880-one-default-result-cap-for-agent-facing-surfaces
status: accepted
tags:
  - agents
  - mcp
  - output
title: One default result cap for agent-facing surfaces — rows and bytes, one truncation marker
REFERENCES:
  - "[[adr/0196-row-cap-for-agent-runs]]"
  - "[[adr/0403-in-band-truncation-records]]"
  - "[[adr/0407-agent-mode-override-ladder]]"
  - "[[adr/0232-network-surfaces-charter]]"
  - "[[adr/0819-mcp-write-cypher-returns-return-rows]]"
---

# ADR-0880: One default result cap for agent-facing surfaces — rows and bytes, one truncation marker

## Context

An agent client reads a result into a model's context, so a result that
is large costs money, buries the answer and can overflow the window.
[ADR-0196](./0196-row-cap-for-agent-runs.md) capped the CLI at 100 rows under a detected agent harness and
[ADR-0403](./0403-in-band-truncation-records.md) gave the cut an in-band marker. The MCP server, whose every client
is an agent, has neither: `read_cypher` and `write_cypher` return every
row (5000 rows measured, no marker; `serve` takes no `--max-rows`).
Servers that cap results for agents bound **both** rows and bytes —
MongoDB's MCP server 100 documents and 16 MiB, MotherDuck's 1024 rows and
50,000 characters — and the servers with no cap carry open requests for
one.

Surfaces today: the CLI caps rows under agent mode (rows only, no byte
budget); MCP caps nothing; the HTTP Query API v2 and Bolt serve drivers
that page or stream results themselves and cap nothing at the row level
(Bolt refuses a result retained past its byte limit, a memory guard, not an
agent policy); the Python, C ABI, JavaScript, Java, Go, Swift, .NET and WASM
bindings return the complete result to their calling program, which pages
with a cursor or `LIMIT`.

## Decision

1. **One policy, one budget.** An agent-facing result is cut at whichever
   comes first: **100 rows** or **64 KiB** of rendered result text. The row
   figure is ADR-0196's, unchanged; the byte figure is new and applies to
   the CLI's agent runs as well, so the two surfaces behave alike.
2. **One marker.** The cut is recorded with ADR-0403's `rowCap` record,
   `{"kept": N, "total": M}`, in the envelope an MCP tool already returns
   (the `truncated` key plus `rowCap`, as in the CLI's `envelope` mode). A
   byte cut adds one optional key to the record, `"by": "bytes"`; a row cut
   carries none, so existing readers are unaffected. `total` is the rows
   the statement produced.
3. **Returned rows only.** The cap applies to what is rendered, never to
   execution: an aggregate, `ORDER BY`, a write's effect and a count are
   computed over the full input, and a write still applies completely when
   its `RETURN` rows are cut ([ADR-0819](./0819-mcp-write-cypher-returns-return-rows.md)). `EXPLAIN`/`PROFILE` plans are not
   rows and are never cut.
4. **Who is an agent.** MCP: always — the cap is the server's default. CLI:
   ADR-0407's ladder, unchanged. HTTP Query API v2 and Bolt: never by
   detection (they serve existing drivers whose callers page for
   themselves), so both stay unchanged; an HTTP per-request `maxRows`
   opt-in is deferred until a caller asks for it, and Bolt's `PULL` already
   carries the client's own batch size. Library bindings: no cap;
   the agent-safety skill reference names `LIMIT` and cursors.
5. **Knobs.** `relate serve --mcp` gains `--max-rows` and
   `--max-output-bytes` (`RELATE_MAX_ROWS`, `RELATE_MAX_OUTPUT_BYTES`; `0`
   = unlimited) — the CLI's variable, now honoured by serve — so the
   operator, not the agent, can raise or lift the cap. The names avoid
   Bolt's library-level `--max-result-bytes`, a different guard.
6. **Per-call limits go only lower.** `read_cypher` and `write_cypher` take
   an optional `max_rows`; a value above the server's cap is clamped to it,
   so an agent can ask for less, never more.

## Consequences

- MCP clients that depended on receiving every row now get 100 and a
  marker; they raise the cap with `--max-rows`. This is a deliberate
  behaviour change, recorded in the changelog.
- HTTP and Bolt behaviour is unchanged for every existing driver.
- Specs for MCP, CLI and HTTP, the skill's agent-safety and client
  references, and a changelog fragment move with the implementation, which
  lands only after this ADR is accepted.

## Alternatives considered

- **A cap in the engine or the shared result type:** rejected — the engine
  returns complete results by contract and every non-agent caller relies
  on it ([ADR-0403](./0403-in-band-truncation-records.md) reached the same conclusion for the CLI).
- **Row cap only:** rejected — a hundred wide rows (long strings, vectors,
  nested maps) can exceed a window; prior art bounds both.
- **Detect agents on HTTP and Bolt:** rejected — a header sniff would
  silently truncate a driver's result; opt-in keeps drivers exact.
- **No default, document `LIMIT`:** rejected — the failure is silent and
  costly, and the user decided the safe default.

## Ruling

Accepted with the defaults (100 rows, 64 KiB) and the flag names as written;
the HTTP opt-in is deferred.
