---
type: adr
area: engine
claim: b881d2811089b46c60ffdb5c93d6e65985af04b3
date: 2026-12-21
deciders: Relate maintainers
name: 0996-one-limits-table-is-the-single-source-of-every-implementation-limit
status: accepted
tags:
  - limits
  - docs
  - testing
title: One limits table is the single source of every implementation limit
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0257-query-input-limits]]"
  - "[[adr/0462-value-nesting-depth]]"
  - "[[adr/0466-traversal-depth-admission-limit]]"
  - "[[adr/0843-engine-aware-traversal-depth-limit]]"
  - "[[adr/0958-code-shape-rules-are-an-xtask-gate]]"
  - "[[adr/0969-every-statement-runs-under-a-retained-memory-meter]]"
  - "[[adr/0982-wasm-host-stack-budget]]"
---

# 0996: One limits table is the single source of every implementation limit

## Context

Relate refuses input past a number of limits: the query text size and the
static nesting depth ([ADR-0257](./0257-query-input-limits.md)), the value
nesting depth ([ADR-0462](./0462-value-nesting-depth.md)), the traversal hop
bound ([ADR-0466](./0466-traversal-depth-admission-limit.md),
[ADR-0843](./0843-engine-aware-traversal-depth-limit.md)), the wasm host
stack budget ([ADR-0982](./0982-wasm-host-stack-budget.md)), the fractional
seconds precision, the integer and float literal ranges, the fulltext group
depth, and a set of resource and transport caps. Each is its own constant in
its own crate, and each value is written again by hand in the client
documents under `docs/api/` and in `docs/limitations.md`. Three problems
follow.

- **The same fact is split.** One limit can carry different values on
  different surfaces (the parameter value depth is 500 at the C boundary and
  128 in the Python, Bolt and JSON decoders), and a documented figure can
  lag its constant. Nothing names which is authoritative.
- **No single place lists the limits.** AGENTS.md says resource caps are
  "selected through one registry" in the preview module. That registry holds
  preview gates only; no registry of caps exists. A reviewer asking "what
  limits does the engine have, and is each tested at N and N+1 on every
  surface?" has to search.
- **Some limits are not enforced at all**: labels per node, properties per
  element, string length, and list, record and path size have no bound beyond
  the memory caps. Others are enforced and never named (numeric precision,
  the integer and float ranges), so they are neither published nor tested at
  their boundary.

[ADR-0462](./0462-value-nesting-depth.md) and
[ADR-0466](./0466-traversal-depth-admission-limit.md) describe behaviour that
has shipped and still carry the status `proposed`. This ADR does not change
them; moving them to `accepted` is the owner's decision.

## Decision

1. **One table.** Every implementation limit is a row of one table in
   `relate/relate-model/src/limits.rs`. The row's number is written there and
   nowhere else. `relate-model` is the placement because it is the one leaf
   every consumer already links: the parser depends only on it and the names
   crate, the error crate depends on the parser, and the extension kit
   (`extensions/relate-wire`) may link it under the dependency rules of
   [ADR-0103](./0103-engine-surfaces-testing-layout.md). `relate-core`
   re-exports it, so the seam for safety capabilities stays in one place.
   A surface-only cap (a transport frame, an HTTP admission limit) that
   becomes a row is declared in the table and read by the surface; a surface
   never keeps its own copy.
2. **The row.** A row is a closed identifier (so the match over the rows is
   exhaustive), a stable name that doubles as the docs anchor, a class
   (language, resource, or internal and not published), a value (a count, a
   byte size, a range, a digit count, or the statement memory meter), a unit,
   the knob that changes it where one exists, the per-surface effective
   values where a surface differs, the stages that enforce it, the refusal it
   raises (the status it should carry, the one it carries today while they
   differ, and the filed work that closes the gap), how it is accounted
   (fixed, or shared with the statement meter of
   [ADR-0969](./0969-every-statement-runs-under-a-retained-memory-meter.md)),
   the dialect register rule it answers to where one exists, a one-sentence
   behaviour description, and a status of enforced or planned. The doc text
   states behaviour and values only.
3. **Existing constants become aliases; private ones are deleted.** The
   public Rust constants (`MAX_QUERY_BYTES`, `MAX_NESTING_DEPTH`,
   `MAX_VALUE_DEPTH`, `MAX_TRAVERSAL_DEPTH` and its ceiling) keep their names
   and types as re-exports or const aliases of the row, so the public Rust
   surface does not change. Private constants are deleted and their call
   sites read the row. A value better derived from a unit constant (the
   fractional-seconds digits from the nanoseconds per second) keeps that
   expression, and the row is the one place it is written.
4. **One refusal constructor, no new error shape.** A limit refusal is built
   from the row. Until a separate decision changes the wire, each call site
   maps it back to the error variant it raises today, so no code, class or
   message changes. The `Error` type is not `#[non_exhaustive]`, so no
   variant is added to it by this decision.
5. **Generated documents.** `docs/reference/limits.md` and the limits
   sections of the client documents are rendered from the table between
   marker comments, and a check re-renders and compares them byte for byte
   (a regenerate flag restores them). Values only, never the standard's
   text. The wasm row links to the recursion inventory of
   [ADR-0982](./0982-wasm-host-stack-budget.md) rather than repeating its
   per-construct figures.
6. **Drift is a failing test.** Four checks tie the table to the code:
   the generated documents match; each owning crate drives its enforcement
   at the row's value and one past it through its own entry point; the
   refusal's classification equals the row's recorded current (or target)
   status; and the wasm inventory's depth row equals the table. While a row's
   current status differs from its target, the test asserts the current one
   and fails, naming the work, once the target holds, so the gap list only
   shrinks.
7. **One matrix of N and N+1 per surface.** A witness per row (an
   exhaustive match, so a new row without a witness does not compile) and a
   cell per row and surface (run, not applicable with a reason, or a known
   gap with a filed ticket, which only shrinks) drive every surface at the
   limit and one past it, judging by classification and never by message
   text. It reuses the existing cap-boundary machinery and harnesses; a
   non-Rust surface reads a matrix rendered at test time, as the wasm cap
   table already does.
8. **A shape-gate ratchet.** A rule in the code-shape gate
   ([ADR-0958](./0958-code-shape-rules-are-an-xtask-gate.md)) counts limit
   constants (`MAX_*`, `*_CAP`, `*_LIMIT`) declared in the engine and surface
   crates outside the table against a seeded allowlist, and the count only
   shrinks. Resource and heuristic thresholds that are not limits stay on
   the list, each with its reason.
9. **Limits that do not exist yet are rows, marked planned.** Labels per
   node, properties per element, string length and list, record and path
   size are listed as planned and documented as not enforced. Enforcing one
   changes behaviour, so it needs its own decision. List, record and path
   size share the accounting of the statement memory meter and add no second
   counter.
10. **AGENTS.md is corrected.** The line that says resource caps are selected
    through the preview registry is replaced: that registry holds preview
    gates, read-only scope and statement-shape guardrails, and the
    implementation limits live in this table.

This decision is documentation and structure. It changes no behaviour, error
code, wire shape or public Rust item.

## Alternatives considered

- **Keep each constant where it is and only generate the documents from
  them.** The documents stop drifting, but the same limit can still hold two
  values in two crates, and nothing lists the missing ones.
- **Put the table in `relate-core`.** The parser and the error crate cannot
  depend on it: the parser links only the model and names leaves.
- **A configuration file read at startup.** The limits are compile-time
  facts the parser and the planner use before any store opens, and several
  are checked in `const` contexts.
- **Add a typed `Error::LimitExceeded` variant now.** `Error` is not
  `#[non_exhaustive]`, so a variant is a breaking change to every exhaustive
  match; classification by a per-limit kind needs no new variant.

## Consequences

- A limit is added, changed or removed in one file, and the documents, the
  per-crate tests and the matrix follow from it or fail.
- The matrix makes "tested at N and N+1 on every surface" a compile-time
  coverage statement, with the gaps listed and shrink-only.
- The table's first landing re-points many call sites and must show every
  existing cap-boundary and wire-golden test passing unchanged.
- Raising the code a limit refuses with, enforcing the planned limits, and
  aligning the parameter value depth across surfaces change public behaviour
  and are separate decisions that need the owner's approval; this ADR neither
  makes nor assumes them.
- Where a limit's number is one the dialect register also constrains, the
  row names the register rule and the difference from Neo4j is recorded
  there.
