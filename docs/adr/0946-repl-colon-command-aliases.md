---
type: adr
area: cli
claim: d1a87d8c28302806a89f2b349a1c7b54c22e07e7
date: 2026-12-17
deciders: Relate maintainers
name: 0946-repl-colon-command-aliases
status: accepted
tags:
  - cli
  - repl
  - compatibility
title: Shell commands also answer to their `:` spelling, so a cypher-shell script runs unchanged
REFERENCES:
  - "[[adr/0073-interactive-cli-line-editing]]"
  - "[[adr/0194-cli-error-envelope-and-exit-codes]]"
  - "[[adr/0199-statement-progress-on-failure]]"
---

# 0946: Shell commands also answer to their `:` spelling

## Context

Scripts written for Neo4j's `cypher-shell` put shell commands on their own
lines with a leading colon (`:begin`, `:commit`, `:rollback`, `:param`,
`:exit`, `:help`), optionally `;`-terminated. Relate's shell spells the
same commands with a leading dot (`.begin`, `.commit`, `.rollback`,
`.exit`/`.quit`, `.help`, ...). A colon line today is a Cypher parse error
(`unexpected token ":"`), so such a script cannot run through `relate`
without rewriting every command line.

Checked against cypher-shell 2026.09, run with `--file`:

- `:help` lists exactly these commands: `:access-mode`, `:begin`,
  `:commit`, `:connect`, `:disconnect`, `:exit`, `:help`, `:history`,
  `:impersonate`, `:param`, `:rollback`, `:source`, `:sysinfo`, `:use`.
- A trailing `;` is accepted (`:help;`, `:begin;`, `:exit;`).
- An unknown command prints `Could not find command :foo, use :help to
  see available commands` and the run stops there (fail-fast); later lines
  do not run.

A statement cannot begin with `:` in Cypher, so a statement-initial colon
claims no valid syntax.

## Decision

### 1. One table, two spellings

A statement-initial `:` line is a shell command. It is the dot command of
the same name: the splitter treats a statement-initial `:` exactly like a
statement-initial `.` (one line, `;`-terminated or not), and dispatch maps
the colon spelling onto the dot table before the lookup. There is no second
command table or second `match`: every present and future dot command has its
colon spelling by construction, and arguments, output and exit codes are
those of the dot command.

### 2. Supported spellings

| cypher-shell | Relate |
| --- | --- |
| `:begin` `:commit` `:rollback` | the dot command of the same name |
| `:exit` | `.exit` (and `.quit` stays a dot-only spelling) |
| `:help` | `.help` |
| `:param` | `.param` once that command exists (`:params` likewise) |
| `:history` | `.history` once that command exists |

A colon spelling resolves only if its dot command exists in the build. The
dot-only commands (`.timer`, `.timeout`, `.checkpoint`, `.info`, `.quit`)
answer to their colon spelling too; cypher-shell never emits them, so this is
free, not a compatibility promise.

### 3. Unsupported commands fail loudly (open point 1)

`:use`, `:source`, `:connect`, `:disconnect`, `:impersonate`,
`:access-mode` and `:sysinfo` have no dot twin. Each prints a typed error
that names the command and why (`:connect: an embedded database has no remote
session`, `:use: ...; use USE or --namespace`), exits 1 and stops a piped or
`-c` run like any failed statement, so a script never runs half-translated. An
unknown name gets the existing `unknown command` error with its colon
spelling. `:use` and `:source` are the two with real value for scripts; this
record declines both for now (a session-namespace switch and an
include-a-file command each need their own decision: scope, nesting, and the
read of an arbitrary path).

### 4. Trailing `;` and spacing

One trailing `;` after a shell command is accepted, for the colon and the dot
spelling alike (the splitter already accepts `.begin;`). A command word is
case-sensitive, as the dot commands are.

### 5. Help and the spec

`.help` lists each command once with both spellings. `docs/api/cli/spec.md`
carries the cypher-shell command table with one of supported, alias or gap per
row, and the hand-written `--help` and the client-cli skill reference match.

### 6. Availability

The same handling applies with the `repl` feature on and off and in piped
batches: the splitter and the session dispatch are shared by every loop.

## Consequences

- A cypher-shell script using `:begin`/`:commit`/`:rollback`/`:exit` runs
  unchanged and identically to its dot twin; the two later commands join the
  table when they land, with no change here.
- No flag, wire, storage or dependency change.
- The `:` spelling carries no new behaviour, so a later decision that changes a
  dot command (including transaction semantics for whole-file runs) changes
  both spellings together.
- A script using `:use` or `:source` stops with a clear error instead of a
  parse error.

## Alternatives considered

- **A separate colon table.** Rejected: parallel state, drift between the two
  spellings.
- **Rewrite colon lines in a pre-pass on the whole input.** Rejected: it would
  touch string and comment content; the splitter already knows statement
  starts.
- **Implement `:use` and `:source` now.** Rejected for this record: each is a
  new feature with its own semantics.
- **Skip unsupported commands silently.** Rejected: a script that half-runs is
  worse than one that stops.
