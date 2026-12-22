---
type: adr
area: engine
claim: f5059335e784a38a05008da817d11995e3687b56
date: 2026-12-01
deciders: Relate maintainers
name: 0746-vault-open-refuses-unparseable-frontmatter
status: accepted
tags:
  - load
  - storage
title: The markdown vault open refuses a file whose frontmatter does not parse
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0460-markdown-body-properties]]"
  - "[[adr/0621-adr-markdown-vault]]"
  - "[[adr/0649-vault-committed-ontology-file]]"
---

# ADR-0746: The markdown vault open refuses a file whose frontmatter does not parse

## Context

ADR-0406 §6 made a present-but-unparseable frontmatter block a load
tolerance: the file loads body-only, its raw text is preserved verbatim
at checkpoint, and — the decision's own words — "loading emits a
per-file warning." The warning never shipped. What shipped is the
no-silent-fallbacks shape the tolerance was supposed not to be: three
ADR files in this repository's own corpus carried a `title:` value with
an unquoted `": "` — invalid in the frontmatter grammar — and each
loaded as a node with its name and body only. Status, area, date, title,
tags and every outgoing REFERENCES edge were silently absent, so those
ADRs were invisible to every by-status and by-area vault query while
fulltext still found their bodies. The corpus carried the break for
weeks before anyone noticed.

The same open already refuses loudly on a far smaller degradation: a
key property whose value does not match its filename fails with the
file named. A parse failure drops strictly more — every property and
every edge — yet refused nothing.

## Decision

- A walked node file whose frontmatter block is present but does not
  parse fails the open. The error is authored, names the vault path,
  and carries the parser's message with its line — the same
  fail-closed shape as the key-mismatch refusal.
- The raw-file tolerance is removed end to end: the load classifies
  frontmatter as absent or parsed (no third state), the sidecar's
  `raw_files` record is dropped, and the checkpoint's raw-passthrough
  and modified-raw-refusal machinery goes with it. An old sidecar
  carrying `raw_files` opens unchanged — the unknown field is ignored
  and dies at the next write.
- A file with no frontmatter block at all stays a legal body-only
  file: that is the absent state, a shape of the grammar, not a
  failure.
- The repository's own decision log — `docs/adr`, itself a markdown
  vault — gains a corpus self-check in the markdown vault suite: a
  copy of `docs/adr` with its committed ontology
  ([ADR-0649](./0649-vault-committed-ontology-file.md)) opens as a
  store, every file must load with its key properties present, and the
  corpus round-trips through checkpoint and reload. The check would
  have caught the three dropped files in the change that broke them,
  under the tolerance and under the refusal alike.

## Alternatives considered

- **Keep the tolerance, ship the promised per-file warning** —
  rejected: a warning is invisible to queries and to every agent
  reading the graph; the graph is wrong either way, and the corpus
  incident shows the warning channel goes unread.
- **An open-time opt-in that tolerates** — rejected: two load
  behaviors for one store is a parallel state over the same input; the
  refusal is cheap to satisfy (fix one file) and the silent
  degradation is expensive to discover.
- **Load body-only but mark the node with a parse-failure property** —
  rejected: a marked node is still a half-loaded node answering
  queries with absent data; the error belongs at the boundary where
  the file is refused, not inside the data it failed to produce.

## Consequences

- A vault carrying genuinely broken frontmatter — Obsidian `@handle`
  values, Templater placeholders, the shapes ADR-0406 §6 was written
  for — now fails the open naming each file and its offending line.
  Fix or remove the file to open the vault. This trades "opens with
  nodes silently degraded" for "refuses with the file and line named";
  a vault that opens is a vault whose every node is fully loaded.
- The env-gated public-vault validation corpus
  (`RELATE_MARKDOWN_VAULTS`) only opens vaults whose frontmatter
  parses; a public vault with broken files refuses until they are
  fixed or excluded.
- ADR-0406 §6's tolerance paragraph and ADR-0460's tolerance bullet are
  amended by this decision (their Later references notes record it).
