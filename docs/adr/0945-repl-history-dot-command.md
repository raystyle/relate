---
type: adr
area: cli
claim: dee40146b047e11b4b761a61311dd780bf462870
date: 2026-12-17
deciders: Relate maintainers
name: 0945-repl-history-dot-command
status: accepted
tags:
  - cli
  - repl
  - history
title: The interactive shell keeps a statement history and lists, filters and clears it with `.history`
REFERENCES:
  - "[[adr/0073-interactive-cli-line-editing]]"
  - "[[adr/0199-statement-progress-on-failure]]"
---

# 0945: The interactive shell keeps a statement history and lists, filters and clears it with `.history`

## Context

The interactive shell keeps the statements entered in a rustyline editor
history ([ADR-0073](./0073-interactive-cli-line-editing.md)), reachable
only through the arrow keys. It dies with the process, there is no history
file, and nothing lists, searches, clears or counts it. A build without the
`repl` feature (the plain stdin loop) keeps no history at all. A user cannot
see what a session has run, and cannot find an earlier statement without
paging back through it.

Neo4j's `cypher-shell` is the reference, checked against cypher-shell
2026.09 for this decision, in a terminal session:

- `:history` prints the session's entries numbered from 1, oldest first.
  A multi-line statement is one entry; its continuation lines are
  indented under the number column.
- Shell commands are recorded too, and so is the `:history` line itself.
- `:history clear` prints `Removing history...` and empties the list.
- Any other argument (`:history 1`) prints the usage text; there is no
  re-run by number, no count and no filter.
- A launch flag `--history` takes a file path, `in-memory` or `disable`;
  the default writes a history file under the user's home directory.
- A non-interactive run (`--file`, piped stdin) records nothing.

This record follows `cypher-shell` for the model (one numbered list, a
clear verb, the `--history` control, interactive only) and departs from it
where a shell user is better served: a bounded listing, a count, a filter,
no self-recording and no duplicates. The `:`-prefixed spelling is a
separate decision for every shell command (one alias rule over the dot
table); this record covers the dot spelling.

## Decision

### 1. Grammar

| Form | Effect |
| --- | --- |
| `.history` | print the last 5 entries |
| `.history N` | print the last `N` entries |
| `.history [N] TEXT` | print the last 5 (or `N`) entries that contain `TEXT` |
| `.history clear` | drop every entry |

One line, case-sensitive, like the other dot commands. `N` is a positive
integer and is taken as the count only when it is the first word. `TEXT` is
the rest of the line, trimmed, matched as a case-sensitive substring of the
entry (a multi-line entry matches across its lines). `clear` alone is the
clear verb, so the text `clear` cannot be searched for on its own (`.history
clear x` filters for `clear x`). `N` of zero, or a count too large to hold,
prints `Usage: .history [N] [TEXT] | .history clear` and exits 1; in the
interactive shell the session continues. There is no re-run by number.

### 2. What is an entry

One submitted input is one entry: the completed, non-empty input, trimmed,
a multi-line statement staying one entry. Every input is recorded —
Cypher statements and dot commands alike — except the `.history` command
itself in any of its forms, so the listing never grows by looking at it.

### 3. No duplicates

Submitting an entry that is already in the history removes the earlier
copy and appends the new one at the end: the history holds each distinct
entry once, ordered by its latest use. The rule applies to the session list,
to what the arrow keys and backward search recall, and to the history file.

### 4. Output

Entries print to stdout, oldest first, one numbered block per entry: the
entry's position in the whole history, right-aligned in a three-column
field, two spaces, the entry; continuation lines of a multi-line entry
indent to the entry column. A filtered or limited listing keeps the
entries' own numbers (it shows a window onto the list, never a renumbering).
The output is session metadata, not a result set, so it follows no
`--mode`; no match, or an empty history, prints nothing and exits 0.

### 5. Recall and search

In the `repl` build the editor offers the same history through the up and
down arrow keys and backward incremental search with Ctrl-R. The editor
reads the session's list, not a copy of its own: one list, so recall,
search and `.history` cannot disagree. `.history clear` empties both.

### 6. Interactive sessions only

Only the interactive shell records, lists and persists. A piped or `-c` run
records nothing, writes no history file, and `.history` there prints
nothing. The command is accepted in every run mode and build, and records
in the interactive shell of a build without `repl` as well; arrow-key
recall and Ctrl-R need the `repl` feature.

### 7. A history file

Entries persist across interactive sessions, so recall and search reach back
past the current one.

- **Location.** The project's `.relate/history` when the working directory
  holds a `.relate/` folder (the project sidecar; the CLI never creates it for
  this), else `$HOME/.relate/history` (the directory is created owner-only,
  `0700`). The file is created `0600`.
- **Control**, spelled as in `cypher-shell`: `--history PATH` (an explicit
  file), `--history in-memory` (list in the session, write nothing) and
  `--history disable` (record nothing); `RELATE_HISTORY` carries the same
  values. Without the flag the location rule applies.
- **Format.** One entry per line, a newline inside an entry written as `\n`
  and a backslash as `\\`; read back the same way. The file keeps the 1000
  most recent distinct entries, the oldest dropped first.
- **Failure is quiet.** An unreadable or unwritable file prints one warning
  at start and the session carries on in memory; a history problem never fails
  a statement. The file is rewritten with the list at exit and after each
  `.history clear`, and appended as entries are entered, so a killed session
  keeps what it ran.
- **Privacy.** Statements can carry literals and secrets. The file is
  owner-only, `.history clear` also truncates it, and `--history disable` /
  `in-memory` keep a session out of it. A project `.relate/` is hidden state;
  a project that commits it should ignore `history` (the spec says so).

## Consequences

- One user-visible addition in the dot-command family, one new launch flag
  (`--history`) and one env var (`RELATE_HISTORY`), documented in the
  spec's flag table and `--help` in the same change, with `.help`, the
  skill reference and a changelog fragment.
- The editor history and the listing cannot drift: one list feeds both, and
  clear acts on both.
- The first file the CLI writes under `$HOME/.relate`; the config-directory
  rule (XDG, `~/.config`) is a different location and keeps its own files.
- The memory and file cost is bounded at 1000 short entries.
- A user who pasted a secret into a statement can drop it with
  `.history clear`.

## Alternatives considered

- **Record the `.history` line like any other input** (as `cypher-shell`
  does). Rejected: every look at the history would add an entry and push a
  real one out.
- **List the whole history by default.** Rejected: a long session buries the
  prompt; five is a glance and `.history N` is the way to see more.
- **Keep duplicates.** Rejected: a repeated statement would crowd the
  bounded list and the search; move-to-end keeps recent use at the end.
- **`.history N` to re-run an entry.** Rejected: a replayed write is a hazard
  in a shell that already offers arrow-key recall and search.
- **Record piped runs.** Rejected: they would fill the user's history with
  script text and make a script's run depend on, and write to, the user's
  file.
- **Memory only, no file.** Rejected: `cypher-shell` persists by default, and
  recall across sessions is what users expect of a shell.
- **Use the existing config directory (`~/.config/relate`).** Rejected: the
  requested homes are `$HOME/.relate` and the project's `.relate/`.
- **Output follows `--mode`.** Rejected: not a result set, and a table or
  JSON form of numbered lines buys nothing.
