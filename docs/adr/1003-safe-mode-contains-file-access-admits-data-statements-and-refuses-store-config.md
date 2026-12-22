---
type: adr
claim: 1a5f61b87e836600434a9a7e66df71547aa28a56
area: cli
date: 2026-12-21
deciders: Relate maintainers
name: 1003-safe-mode-contains-file-access-admits-data-statements-and-refuses-store-config
status: proposed
tags:
  - security
  - agents
title: Safe mode contains file access, admits data statements only, and refuses store configuration
REFERENCES:
  - "[[adr/0477-safe-mode]]"
  - "[[adr/0081-opt-in-load-csv-file-capability]]"
  - "[[adr/0723-remote-load-csv]]"
  - "[[adr/0849-safe-mode-refuses-whole-store-write]]"
---

# 1003: Safe mode contains file access, admits data statements only, and refuses store configuration

## Context

ADR-0477 defines safe mode as an opt-in profile for statements an agent
writes, with two narrow guardrails (label-less new nodes, unbounded reads).
Defaults stay permissive and this ADR does not change them. Measured on the
current CLI with `--safe`:

- A script of statements from someone else runs in order with no listing.
  Under `--safe`, `CREATE INDEX`, `DROP INDEX`, `CREATE CONSTRAINT`,
  `CALL db.createLabel`, `CALL dbms.listConfig` and `SHOW DATABASES` all
  run; only the unfiltered `MATCH (n) DETACH DELETE n` was refused.
- `LOAD CSV` from a file is off by default and needs `--load-csv-dir`; the
  flag is independent of `--safe`. A symlink inside that directory that
  points outside, and a `..` path, are already refused.
- A store, bundle or folder received from someone else may carry
  `relate.yaml`. Opening it can enable preview features and select an
  installed, pinned folder codec whose child process is spawned on open.
  Nothing is fetched, and nothing is announced.

Safe mode is a statement-shape policy; these three gaps are what a statement
or a received store can still reach under it.

## Decision

Safe mode gains three rules. None applies unless safe mode is on.

1. **File access is contained or refused.** Every file a statement can make
   the engine read (`LOAD CSV` files, the folder-store walk, `relate.yaml`
   and the committed ontology at open) is resolved to its real path and
   must lie inside the directory the user named (`--load-csv-dir`, the
   store root); a path that resolves outside is refused with the safe-mode
   error naming the path. Symlinks are followed when the resolved target is
   contained, so ordinary layouts keep working. Outside safe mode behaviour
   is unchanged. CLI-only writes the statement does not control (`clone`,
   `skill install`, extension install, history) are out of scope.
2. **Statements are data statements.** Under safe mode a statement is
   admitted only if it reads or writes graph data: `MATCH`, `OPTIONAL
   MATCH`, `CREATE`, `MERGE`, `SET`, `REMOVE`, `DELETE`, `WITH`, `UNWIND`,
   `RETURN`, `FOREACH`, `UNION`, subqueries of those, and `EXPLAIN` or
   `PROFILE` of them. Refused with `SafeModeViolation` naming the kind:
   every `CALL` of a procedure, `SHOW`, schema statements (index and
   constraint DDL), `USE`, administration, and `LOAD CSV`. This closes the
   script gap: a received `.cypher` file cannot change the schema, call a
   procedure or read a file under `--safe`, and the refusal names the first
   offending statement before any statement runs, because the script is
   classified in full first (the all-or-nothing form of ADR-0849).
3. **Store configuration is announced and refused.** On every open, a
   `relate.yaml` that enables a preview or names a codec prints one stderr
   line naming each. Under safe mode the open refuses both with a typed
   error: a store that needs them is reopened without `--safe`.

## General option (not safe-mode only)

`--plan-only` (name open) parses the statements, prints their kinds and
counts and the refusal class each would meet under safe mode, executes
nothing, and exits 0 or 6. It is the "what will run" view for a script from
a file or stdin, and the same classifier as rule 2 feeds it.

## Consequences

- **Breaking only inside safe mode.** An agent profile that today runs DDL
  or `CALL` under `--safe` will be refused; the refusal text names the
  kind and the way out (`--no-safe`). Surfaces that expose safe mode
  (CLI, `serve`, the open option) get the same rules through one engine
  check; Bolt, HTTP and MCP map the refusal like the existing one. Escalate
  for owner approval before landing the implementation.
- One classifier, one table of admitted clause kinds, extended with the
  `SafetyFeature` registry (ADR-0477) as separate features so a later
  `--safe=<list>` selects them individually.
- Tests: a table of every statement kind with the expected admit or refuse;
  a symlink pointing outside, inside and via `..` for each file access; an
  open of a store with each `relate.yaml` key under safe and not safe.
- Out of scope: sandboxing the process, network access from `LOAD CSV`
  remote (its own flag, ADR-0723), and CLI-side writes.
