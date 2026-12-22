---
type: adr
area: engine
claim: adea9aeefcbe0c0da235dce71d368204ffa56643
date: 2026-12-19
deciders: the maintainers
name: 0950-wasm-result-text-is-charged
status: accepted
tags:
  - wasm
  - memory
title: A statement's wire text is streamed into one charged String — the workspace limit bounds a WASM result's memory
REFERENCES:
  - "[[adr/0452-workspace-limit-enables-admission]]"
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
  - "[[adr/0682-engine-batch-consumer]]"
  - "[[adr/0816-wasm-per-call-read-only-execute]]"
---

# ADR-0950: A statement's wire text is streamed into one charged String — the workspace limit bounds a WASM result's memory

## Context

A WASM statement returns one JSON string, the wire envelope, and the page
parses it once. That hand-over is deliberate and stays: one crossing per
statement, the same keys, row order and number formatting on every surface.

Producing that string held the result three more times. `execute_wire`
cloned every engine row into a `CypherValue` map
(`query_result_to_cypher_rows`), turned those into a `serde_json::Value`
tree (`rows_for_result`), then rendered the tree with `to_string()`. The
engine's retained rows are charged to the statement's workspace ledger as
they arrive (ADR-0682); the three wire copies were not. Measured on the
release bundle, a plain `UNWIND range(1, 3000000) AS i RETURN i` returns a
41 MB string and takes linear memory from 18 MB to 1,966 MB, about 650
bytes per row, and a `concurrentLogicalWorkspaceLimit` of 256 MiB never
fires. A result a few times larger runs out of the 4 GB wasm32 address space,
the allocator failure is an `unreachable` trap, and the instance is gone
with every handle on it.

## Decision

1. **One streamed, charged text.** `relate::execute_wire_text`,
   `execute_wire_with_options_text` and `run_script_wire_text` return the
   envelope as JSON text. Rows are converted and encoded one at a time into
   the output `String`; the `CypherValue` copy and the JSON row tree no
   longer exist. The WASM `execute` and `executeScript` call them.
2. **Byte-identical output.** The text is exactly
   `execute_wire(..).to_string()`. The envelope's keys and their order come
   from `response_envelope` itself; the new `write_response_envelope` only
   replaces its `rows` array with a streamed one, and each row is still
   encoded by `row_to_wire_json`. A golden test compares the two over every
   value family, scripts and error envelopes included.
3. **The text is charged, before the memory is taken.** Before each growth
   of the output buffer the statement's retained ledger is charged for the
   old and the new buffer together, which coexist during the copy, and then
   settled at the capacity granted. That growth policy lives once, beside
   `WorkspaceCharge` in `relate-core`, and the storage layer's charged
   capture calls it too. A charge past `concurrentLogicalWorkspaceLimit` is the typed
   `resource limit exceeded: concurrent-logical-workspace-limit` error in the
   envelope's `error`; the handle stays usable. With no limit configured
   nothing is charged, as before.
4. **A script's texts are charged together.** `run_script_wire_text`
   holds one floor reservation for the script and charges each returned
   text to it as the text is produced, so a multi-statement script's total
   is bounded by the limit, not each text alone. A refusal is the typed
   error envelope for that statement and ends the run, like any statement
   error: later statements do not run.
5. **No new default.** An unconfigured handle is as unbounded as it was. A
   default ceiling for WASM is a behaviour change with its own decision.

## Consequences

- Peak memory for a returned result is the engine's retained rows plus one
  text, measured: the same 3M-row `RETURN i` took linear memory from 18 MB to 1,966 MB and 33 s before, and 631 MB and 4 s after; under a 256 MiB limit it is the typed refusal at 567 MB, where it was answered before.
- The new functions are additive; the JSON-value forms stay for the
  consumers that index into an envelope.
- The text's charge is the buffer's capacity (at most twice its length,
  and both buffers during a growth) and covers the Rust side only; the JS
  string the host receives lives in the JS heap.
- `query_result_to_wire_text` takes the result by value: the ledger that
  charged the rows is installed for the encoding and the reservation ends
  with the result.

## Not done

- A streamed or chunked result API, a binary envelope, or per-row crossings:
  the one-string hand-over is the contract.
- Charging `expressionMemoryLimit` or `logicalGraphSizeLimit` for results:
  neither bounds a result.
- Memory the engine takes before a row reaches the encoder. A
  variable-length expansion's result returning millions of rows still
  reaches 2 to 4 GB in the engine, ahead of both charges, and a larger one
  ends the instance; that is a separate change in the executor.
