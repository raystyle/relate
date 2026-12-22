---
type: adr
area: cypher
claim: 169c71c010b260c668092a9585043884bd22518e
date: 2026-12-09
deciders: the maintainers
name: 0857-simple-path-mode-preview-gate
status: accepted
tags:
  - dialect
title: The `SIMPLE` path mode behind the `simple-path-mode` gate
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0454-obfuscated-literals-lexer-gate]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0811-gql-value-definitions]]"
---

# 0857: The `SIMPLE` path mode behind the `simple-path-mode` gate

## Context

GQL's path modes restrict a path pattern's candidate bindings: `WALK`,
`TRAIL`, `ACYCLIC` and `SIMPLE` (only a path's first and last node may
repeat). The engine parses and executes all four by default. The
reference implementation ships `WALK`, `TRAIL` and `ACYCLIC` and rejects
`SIMPLE` as invalid syntax: a statement using it fails there and answers
here, so a query that runs on Relate is not portable — the dialect floor
is wider than the language actually released.

The executor's `SIMPLE` semantics (the node-simple search with the
first/last close) are implemented and tested; the problem is only that
the syntax is accepted without an opt-in.

## Decision

Register `SIMPLE` as the listed `simple-path-mode` row of the
[ADR-0371](./0371-preview-feature-gating.md) preview registry, gated at
the AST-detector site [ADR-0811](./0811-gql-value-definitions.md)'s
`gql-value` row uses.

- **Detection**: the parser keeps reading `SIMPLE` as a path mode; the
  front's detector walks every path pattern of the statement — clause
  pattern lists and expression-embedded patterns, at any subquery depth
  — and reports a written `SIMPLE` mode. Path-search prefixes
  (`ANY SHORTEST SIMPLE`) and the `PATH`/`PATHS` noise word are covered
  because they share the one mode slot.
- **Disabled form**: the authored preview error
  (`preview feature 'simple-path-mode' is not enabled: set
  RELATE_PREVIEW=simple-path-mode`), not the reference's syntax error.
  [ADR-0454](./0454-obfuscated-literals-lexer-gate.md)'s lexer gate is
  the exception for constructs whose two forms lex differently; here the
  token stream is the same either way, and the authored error teaches
  the opt-in.
- **Enabled form**: unchanged — the existing semantics run as before.
- **Unaffected**: `WALK`, `TRAIL` and `ACYCLIC` stay ungated, and
  `simple` stays an ordinary identifier everywhere outside the path-mode
  position.
- **Opt-in sources**: the three additive carriers of
  [ADR-0719](./0719-store-committed-config-file.md) — `RELATE_PREVIEW`,
  the `--preview` flag / `OpenOptions.preview`, and the store-committed
  `relate.yaml` list. No new knob.

## Alternatives considered

- **Reject `SIMPLE` at the parser with a syntax error, like the
  reference.** Rejected: it deletes a working, tested mode rather than
  gating it, and a parse-option gate would duplicate what the detector
  already expresses with no disambiguation need.
- **Keep `SIMPLE` ungated.** Rejected: it widens the dialect floor ahead
  of a release that ships the mode, the window the registry exists for.
- **A hidden row.** Rejected: the mode has users of its own (benchmark
  workloads, ring-detection queries); a listed row keeps it reachable
  through the ordinary opt-in.

## Consequences

- A statement writing `SIMPLE` without the opt-in now fails at
  admission; stores and workloads that use it add `simple-path-mode` to
  their preview set.
- Ungated storeless entries (the dialect-floor `parse_and_lower`, used
  by unit tests without a store) still accept the mode, as for every
  detector-gated row.
- When a release ships the mode, the row and its detector are removed in
  the same change and `SIMPLE` becomes unconditional.
