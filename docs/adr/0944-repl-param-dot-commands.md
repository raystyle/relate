---
type: adr
area: cli
claim: 8a878bb7f6df30546567ded8777bb2dba6ce6da8
date: 2026-12-16
deciders: Relate maintainers
name: 0944-repl-param-dot-commands
status: accepted
tags:
  - cli
  - repl
  - params
title: The REPL sets, lists and clears query parameters with `.param` / `.params`
REFERENCES:
  - "[[adr/0073-interactive-cli-line-editing]]"
  - "[[adr/0402-zero-effect-write-notes]]"
  - "[[adr/0692-statement-timeout]]"
  - "[[adr/0742-bolt-read-access-mode]]"
  - "[[adr/0887-read-only-statement-scope-on-embedded-surfaces]]"
---

# 0944: The REPL sets, lists and clears query parameters with `.param` / `.params`

## Context

Query parameters reach the shell at launch only: `--param NAME=JSON` and
`--fetch-params NAME=SOURCE` seed one set that every statement of the
session binds. Changing a value means quitting and relaunching, and a
session cannot show what it has bound. The REPL's dot commands (`.begin`,
`.timer`, `.timeout`, `.info`, ...) are single-line, client-side verbs
dispatched by the session; none touches parameters.

Neo4j's `cypher-shell` has the reference behaviour, checked against
cypher-shell 2026.09 for this decision:

- `:param {a: 1, d: date('2024-03-14')}` evaluates a Cypher map expression
  once and merges its entries into the session's parameters; the value is
  frozen (`:param {now: datetime()}` keeps the instant of setting).
- `:param name => expr` sets one parameter from one expression.
- Bare `:param`, `:param list` and `:params` print the current set as a
  Cypher map, sorted by name, each value in constructor form
  (`date('2024-03-14')`, `duration('PT1S')`). `:params` is a full alias:
  `:params clear` clears.
- `:param clear` drops every parameter.
- An expression may use earlier parameters (`:param {x: $a + 1}`).
- A parameter set inside `:begin` survives `:rollback`: the set is session
  state, not transactional.
- A failed evaluation prints the engine's syntax error and changes nothing.

The `:`-prefixed spellings are a separate decision for every shell
command; this record covers the dot spellings only.

## Decision

### 1. Grammar

All forms are one line, case-sensitive, like the other dot commands:

| Form | Effect |
| --- | --- |
| `.param {k: expr, ...}` | evaluate the map expression once, merge every entry |
| `.param NAME => expr` | evaluate `expr` once, bind it to `NAME` |
| `.param` / `.param list` / `.params` | print the current parameters |
| `.param clear` / `.params clear` | drop every parameter |

`NAME` is a plain identifier (`[A-Za-z_][A-Za-z0-9_]*`) or a
backtick-quoted name; any other spelling, a non-ASCII name included, is
written quoted, as the listing writes it. `.params`
takes the same arguments as `.param`. Any other shape prints
`Usage: .param {map} | .param NAME => expr | .param [list] | .param clear`
and exits 1; in the interactive shell the session continues, in a piped
batch the run stops like any failed statement.

### 2. Typed, once, atomically

The expression is evaluated by the engine as `RETURN <expr> AS result`
with the session's current parameters in scope, so `datetime()`, `date()`,
`point()`, `duration()`, lists and maps produce typed values and an
earlier parameter can feed a later one. The result must be one row of one
value; the map form must evaluate to a map. The value is stored as the
engine's own value and never re-evaluated. A failure (syntax error,
unknown variable, wrong shape) prints the ordinary error and leaves the
parameter set exactly as it was: every entry is evaluated before any is
merged.

### 3. Launch parameters compose

`--param` and `--fetch-params` seed the same set `.param` edits. A
`.param` entry replaces a launch-time entry of the same name; `.param
clear` drops launch-time entries too, so a cleared name is the ordinary
missing-parameter error on use.

### 4. Evaluation is read-only (open point 2)

The evaluation runs on the session's connection under the read access mode
([ADR-0742](./0742-bolt-read-access-mode.md),
[ADR-0887](./0887-read-only-statement-scope-on-embedded-surfaces.md)) for
that call only, restored on every exit. An expression that would write (a
write procedure) is refused with the access-mode error; a `.param` never
changes the graph. The session's `.timeout` budget bounds the evaluation
like any statement ([ADR-0692](./0692-statement-timeout.md)).

### 5. Listing format (open point 1)

Listing prints one Cypher map literal on one line to stdout, sorted by
name, independent of `--mode`: `{a: 1, d: date('2024-03-14'), now:
datetime('2026-12-15T23:57:33.908Z')}`; an empty set prints `{}`. One line
because dot commands are single-line: the output pastes straight back into
`.param`. Values print in constructor form so the type round-trips,
and the line is rendered by the repository's one canonical re-parseable
literal (`relate_formatter::cypher_literal`), which writes temporals,
points and UUIDs as constructor calls and escapes control characters in
strings and names, so a value can never forge a second line or reach the
terminal raw.

### 6. Transactions and namespaces (open point 3)

The evaluation runs inside the open transaction when there is one, so an
expression reading the graph sees the transaction's own uncommitted state,
exactly as a statement does. It does not start, commit or fold into a
transaction, adds nothing to the zero-effect ledger
([ADR-0402](./0402-zero-effect-write-notes.md)) and is not a statement for
telemetry. The parameter set is session state: `.rollback` does not undo
a `.param`, `.begin` and `.commit` do not snapshot it. The evaluation uses
the connection's current namespace (`--namespace`, `USE`), so a graph
reading expression reads that namespace; the set itself is not
per-namespace.

### 7. Availability

The commands dispatch in the session, so they work with the `repl`
feature on (rustyline, [ADR-0073](./0073-interactive-cli-line-editing.md))
and off (the plain stdin loop), and in a piped batch.

## Consequences

- One user-visible addition in the dot-command family; no flag, no wire,
  no storage and no dependency change. `.help`, the hand-written `--help`,
  `docs/api/cli/spec.md` and the client-cli skill reference list the
  commands in the same change.
- A parameter value is data the listing can write back: a value with no
  Cypher literal form (a node, relationship, path, vector or byte array,
  alone or inside a list or map) is refused at set time with `a value with
  no Cypher literal form is not a parameter value`; the formatter's literal
  renderer owns which values those are.
- Typed parameter values live in memory for the session only; nothing is
  persisted or logged.

## Alternatives considered

- **Listing follows `--mode` (table/json/...).** Rejected: the listing is
  not a result set, a table or JSON row form cannot be pasted back, and a
  second renderer for session metadata would grow the formatter's surface
  for one verb. The cost is that an agent reading `--json` output sees one
  text line, which is still parseable by the Cypher grammar.
- **Writable evaluation.** Rejected: a parameter definition that can
  change the graph, silently, inside a transaction the user did not intend
  to write in, is the wrong default for a convenience command.
- **Snapshot and restore the set with `.begin`/`.rollback`.** Rejected:
  it diverges from cypher-shell, adds parallel state and surprises a user
  who sets a parameter inside a transaction to reuse it after it ends.
- **JSON values, like `--param`.** Rejected: JSON cannot express `date()`,
  `point()` or `duration()`; the engine evaluation gives typed values
  from the language the user is already typing.
- **Per-namespace parameter sets.** Rejected: no other surface scopes
  parameters by namespace, and the cost is one more map keyed by it.
