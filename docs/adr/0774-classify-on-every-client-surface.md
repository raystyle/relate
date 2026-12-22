---
type: adr
area: surface
claim: c9fbb6902bd4dd908e348cc11236349dcafe5bac
date: 2026-12-03
deciders: Relate maintainers
name: 0774-classify-on-every-client-surface
status: accepted
tags:
  - clients
  - ffi
  - python
  - result-metadata
  - wasm
title: Expose statement classification on every client surface
REFERENCES:
  - "[[adr/0162-query-type-on-result-and-bolt]]"
  - "[[adr/0502-typed-c-abi-v2]]"
  - "[[adr/0773-classify-statement-as-sent-for-access-gates]]"
---

# 0774: Expose statement classification on every client surface

## Context

[ADR-0773](./0773-classify-statement-as-sent-for-access-gates.md) gave the
engine `Connection::classify(cypher, params) -> Result<QueryResult>` — the
statement planned **as sent**, parameters bound, nothing executed — and
scoped it Rust-API-only: its two consumers (the MCP tools' read/write
split, the HTTP `READ` transaction guard) are in-process. An embedded
client host — a desktop or mobile app gating writes, an agent driving the
Python or JavaScript client — needs the same gate and cannot get it: the
client's only plan-only path is a caller-typed `EXPLAIN`, which a host
must wrap around the caller's text itself, re-introducing exactly what
ADR-0773 removed (an error echo quoting text the caller never sent, the
caret shifted by the prefix) and leaving `PROFILE`-prefixed statements
unclassifiable (`EXPLAIN PROFILE …` does not parse).

## Decision

The capability rolls out to every client surface, each in its own
convention over the one engine method:

- **C ABI**: `relate_classify_params` follows `relate_query_params`'s
  exact shape — the typed params builder in, a result handle out, a
  statement failure riding the result
  ([ADR-0502](./0502-typed-c-abi-v2.md)'s one error channel), the `EXPLAIN`
  run's result shape (query type, structured plan, plan-time
  notifications, no columns or rows) readable through the existing
  result accessors.
- **Language clients** (JavaScript, Java, Go, Swift, .NET) wrap that one
  symbol — clients wrap the C ABI only, no parallel protocol — each as
  its own `classify` beside its query-with-params entry point.
- **Python** binds `Connection::classify` through pyo3 directly (the
  surface's own convention: it has never wrapped the C ABI), returning
  the DB-API `ResultSummary`.
- **WASM** exports `classify` over a `classify_wire` helper beside
  `execute_wire`: the canonical wire envelope plus one key,
  `queryType`, the plan-derived classification
  ([ADR-0162](./0162-query-type-on-result-and-bolt.md)) the envelope
  does not otherwise carry — a run's type is its outcome, not its gate.
  The recording format is untouched; `renderResult` reads no `queryType`.

The CLI, HTTP, Bolt and MCP surfaces gain nothing: over HTTP and Bolt a
client sends `EXPLAIN <own statement>` and gets the caller-text echo
natively (both already classify through the engine method for their
gates), the MCP tools classify internally, and the CLI runs statements
as typed (a user-facing classify flag there is its own follow-up).

## Alternatives considered

- **Wrap `EXPLAIN` at each client**: re-introduces the shifted-caret,
  prefixed-echo errors ADR-0773 removed, and cannot classify
  `PROFILE`-prefixed statements at all.
- **A classify-specific wire shape for WASM** (a new envelope kind):
  rejected — the canonical envelope already carries the plan and the
  notifications; only the query type is missing, so one additive key on
  the classify path is the minimal change and every existing envelope
  consumer is unaffected.
- **Per-client protocols over HTTP/Bolt**: rejected by the C-ABI-only
  rule — a client feature ships as a C ABI symbol or not at all.

## Consequences

- Every client surface pins the same three invariants: classification of
  the statement as sent executes nothing (`PROFILE CREATE (n)` answers
  `w` and leaves the graph untouched); a syntax error echoes the caller's
  own statement, byte-identical to the plain run's report; parameters
  bind, so the plan is exactly the run's.
- The C ABI stays additive-only (a new symbol; no signature changes), so
  its major version is unchanged.
- ADR-0773's "Rust-API-only" scoping is superseded by this rollout; the
  engine method and its invariants are unchanged.
