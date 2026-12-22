# The ADR vault — authoring and querying the decision log

The decision log is a markdown vault
([ADR-0621](adr/0621-adr-markdown-vault.md)): every ADR under
[`docs/adr/`](adr/) carries its metadata as canonical YAML frontmatter and
loads as an `:adr` node, so agents and maintainers read and query it — by
area, tag, status or edge — instead of mining prose. This document is the
authoring and working reference for that corpus: the vault form, the CLI
workflow, minting and claim proof, the public-record rules, and the
writing guidance. The policy summary lives in AGENTS.md §1; the detail
lives here.

## The vault form

A new ADR is hand-authored in the codec's canonical form
([ADR-0621](adr/0621-adr-markdown-vault.md) on the codec of
[ADR-0406](adr/0406-markdown-vault-snapshot-codec.md)), so a vault
checkpoint never rewrites it:

```
---
type: adr
area: engine
claim: <40-hex sha of the mint claim commit>
date: YYYY-MM-DD
deciders: MemoryDB maintainers
name: NNNN-short-kebab-slug
status: proposed
status_note: in part by [ADR-NNNN](./NNNN-slug.md)
tags:
  - storage
  - wal
title: The decision in one line
REFERENCES:
  - "[[adr/NNNN-slug]]"
SUPERSEDES:
  - "[[adr/NNNN-slug]]"
---

# NNNN: The decision in one line

## Context
```

Keys sit in the codec's canonical order — `type: adr` first, then the
sorted property keys, then the sorted relationship keys — so `area`
follows `type:` and the `tags:` block precedes `title:`. Optional keys
are written only where the ADR carries the fact (`date`, `deciders`,
`status_note`); `REFERENCES`/`SUPERSEDES` are written only when non-empty,
one `  - "[[adr/NNNN-slug]]"` line per target under the key, sorted by
number, unique. `REFERENCES` holds every other ADR the file cites;
`SUPERSEDES` holds the ADRs it replaces. Every ADR mention — body text or
frontmatter value — is the same `[ADR-NNNN](./NNNN-slug.md)` link: one
vocabulary read two ways, the human-facing link and the machine-facing
edge. Metadata never repeats in the body: status, claim, date and
deciders live in the frontmatter alone.

### Status, superseding and immutability

Status lives in the frontmatter `status:` key: starts `proposed`, set
`accepted` only when agreed. An ADR co-landing with the implementation
it governs lands `accepted` — the PR's review is the agreement;
`proposed` is the mint-ahead state of an ADR landing alone (the
accepted-before-merge gate the `adr-numbers` check enforces). A
superseding ADR's `SUPERSEDES` entry
names the ADR it replaces; the replaced one's status becomes
`superseded`, any remainder in `status_note`. Accepted ADRs immutable —
later change = new ADR + **Later references** note on old one; the
one-time rewrite of the whole corpus
([ADR-0621](adr/0621-adr-markdown-vault.md)) — format-only in
every file save for the ticket scrub carried in the same spend:
body-prose rewords dropping internal ticket pointers in 34 files,
ticket pointers stripped from lifted metadata values (deciders,
titles, reference lists) in 83 files, 11 files carrying both —
spent the only exception to that rule — accepted ADRs are immutable
again, format and content alike.

### Filename and body shape

- Filename `NNNN-short-kebab-slug.md` (four-digit sequence, never reused);
  one decision per file; cite others as `[ADR-NNNN](./NNNN-slug.md)` links
- Template order: **Context**, **Decision**, **Alternatives considered**
  (each ends with rejection reason), **Consequences**
- **Executor / fast-path gate:** any ADR proposing a new executor operator
  or fast-path rung must explicitly answer in **Decision** /
  **Alternatives considered**: (a) why existing composable physical
  operators (`Scan`, `Filter`/`NodeBytecode`, `Expand`, `ExpandInto`,
  `HashJoin`, `SemiMasker`, `Aggregate`) cannot express the query class;
  (b) which existing bespoke rung(s) it subsumes or retires (or the ≥10×
  class-wide speedup justifying a new rung); (c) confirmation that it
  consumes `NodeBytecode` ([ADR-0720](./adr/0720-flat-bytecode-node-predicate-evaluator.md))
  or the general evaluator rather than introducing a new predicate subset;
  and (d) the perturbation / cliff invariants tested alongside the target
  query

### Areas and tags

`area` is exactly one of the six tracking areas (engine, cypher,
surface, cli, infra, ecosystem). `tags` are sorted kebab-case topic
labels — free-form, but prefer the vocabulary already in use, and a new
tag must differ from every one below by more than case, hyphenation or
singular/plural: adr-process, agents, auth, bolt, catalog, checkpoint,
ci, clients, commands, conformance, cookbook, dialect, did-you-mean,
docs, errors, executor, extensions, ffi, functions, help, http, index,
latency-suite, licensing, load, loadtest, mcp, memory, namespaces,
observability, ontology, output, parquet, parser, pattern-matching, perf,
planner, procedures, product, python, release, repl, result-metadata,
review, search, security, semantics, serve, skill, storage, telemetry,
testing, transactions, values, wal, wasm, workspace, write-path.

## Working with ADRs — open, query, add, link

The vault is the interface to the corpus: questions about the decision
log — which ADRs exist, what state they are in, what supersedes what,
which decisions a topic touches — are asked as queries, not answered
by grepping prose or listing directories. The relate CLI is the tool;
plain-text tools are the fallback only when it is not on PATH, and for
reading one file's full prose once a query has named it.

```bash
# QUERY directly — the vault root is docs/ (ADRs load as :adr), never
# docs/adr. Read-only (--read-only) and ephemeral (--load) opens load an
# unbootstrapped markdown vault directly into memory with zero disk
# mutations: no copy, no .relate/ sidecar, no lock files, and no
# working-tree dirt (ADR-0807). Never open the tracked docs/ writable (a
# writable open bootstraps .relate/ and checkpoints onto tracked files):
relate --load docs --mode jsonl "MATCH (a:adr) WHERE a.status = 'accepted' RETURN a.name LIMIT 5"
relate -d docs --read-only --mode jsonl "MATCH (a:adr)-[:SUPERSEDES]->(b:adr) RETURN a.name, b.name LIMIT 5"
```

The vault carries its schema with it: `docs/ontology.yaml` (ADR-0649)
is the committed ontology — the open installs its key declarations, the
REFERENCES/SUPERSEDES vocabulary, its indexes (RANGE on
`status`/`area`/`date`, FULLTEXT on `title` and `body`) and its current
graph type. Fulltext search works out of the box:

```bash
relate --load docs --mode jsonl \
  "CALL db.index.fulltext.queryNodes('adr_title', 'checkpoint') YIELD node RETURN node.name LIMIT 5"
```

A schema change is an edit to that file — `db.ontology.set` refuses
while it is present. **That edit path is the trust boundary:** anyone
who can commit to the repository changes the store's enforced schema
for every machine that opens the vault — binding key declarations (a
declared key that disagrees with a filename refuses the open), the
current graph type, and the installed indexes. A pulled
`ontology.yaml` change is DDL for your store: review it like one.

The everyday questions, as queries (all zero-mutation read-only directly
against `docs/`, via `--load docs` or `-d docs --read-only` —
[ADR-0807](adr/0807-read-only-unbootstrapped-markdown-vault-load.md)):

```bash
# By area and status — the review surface:
relate --load docs --mode jsonl \
  "MATCH (a:adr) WHERE a.area = 'engine' AND a.status = 'proposed' RETURN a.name, a.title ORDER BY a.name"
# By tag:
relate --load docs --mode jsonl \
  "MATCH (a:adr) WHERE 'checkpoint' IN a.tags RETURN a.name ORDER BY a.name"
# Fulltext over titles AND bodies — what the prose is for:
relate --load docs --mode jsonl \
  "CALL db.index.fulltext.queryNodes('adr_body', 'sidecar manifest') YIELD node, score RETURN node.name, score ORDER BY score DESC LIMIT 10"
# The edges around one decision — what it builds on, what cites it:
relate --load docs --mode jsonl \
  "MATCH (a:adr {name: '0649-vault-committed-ontology-file'})-[:REFERENCES]->(b) RETURN b.name"
relate --load docs --mode jsonl \
  "MATCH (b)-[:REFERENCES]->(a:adr {name: '0406-markdown-vault-snapshot-codec'}) RETURN b.name"
# Superseded chains — the current decision for a replaced one:
relate --load docs --mode jsonl \
  "MATCH (a:adr)-[:SUPERSEDES*]->(old) WHERE old.status = 'superseded' RETURN a.name, old.name"
# Before minting: does a decision on this topic already exist?
relate --load docs --mode jsonl \
  "CALL db.index.fulltext.queryNodes('adr_title', 'wal segment') YIELD node RETURN node.name, node.status"
```

- **ADD**: `python3 scripts/adr_mint.py` claims the number (it never
  writes the file); hand-write `docs/adr/NNNN-slug.md` in the vault form
  above — it loads as a node at the next open.
- **LINK**: `[ADR-NNNN](./NNNN-slug.md)` in the body, and the `NNNN-slug`
  key under `REFERENCES:` in the frontmatter (`SUPERSEDES:` when
  replacing) — the body link is for readers, the frontmatter key is the
  edge the database loads.

## Minting and claim proof

- Mint number via `python3 scripts/adr_mint.py` (atomic claim; never list
  directory). Minted numbers never below 0300
- **Mint late, mint once.** Mint only when the ADR text is written and the
  file lands in the same change — never during planning, never to reserve;
  an abandoned claim burns the number permanently
- Every added ADR carries mint proof: the frontmatter `claim:` key holds
  the 40-hex sha of mint's claim commit ([ADR-0301](adr/0301-adr-claim-proof.md)) — only the frontmatter
  key counts, a claim line in the body proves nothing. CI check
  `adr-numbers` requires it; run it locally with `make test-adr-scripts`
  and `python3 scripts/check_adr_numbers.py --base origin/main` (commit
  the ADR first: the claim leg reads committed diffs)

## Public records

**ADRs are public records.** No internal references — no ticket, issue,
or CIP proposal IDs; no internal tracker/chat/wiki links; no internal
host or tool names. No person names — roles, not people ("the
maintainers"). No sensitive information of any kind: credentials,
tokens, internal URLs, unreleased plans, customer or personal data.
The `adr-numbers` CI check fails any line a change adds under
`docs/adr/` carrying a Linear ticket id (`LABS-###`/`REL8-###`),
`CIP-###`, or a `linear.app` link —
and, repo-wide, any tracked line that ties a `CIP-###` id to
proposal-internal detail: quoted grammar, rule, section or deviation
labels, `NOTES.md` pointers, attribution phrases, approval facts,
quoted titles, or eval-corpus names. The repo-wide scan is not
diff-aware (existing lines fail too) and reads each line with its
successor, so a citation a line wrap splits mid-way fails as one
marker; a bare `CIP-###` id outside `docs/adr/`
does not fail, and the check's own fixtures
`scripts/tests/test_check_adr_numbers.py` and
`scripts/tests/test_adr_mint.py` are exempt.

## Writing guidance

An ADR records architecture and principles — the why and the shape of the
decision — not the implementation. Keep out:

- Code snippets, pseudo-code, and config dumps — name the surface or
  mechanism instead of quoting it
- File:line inventories of what changed — the diff is the record of that
- Step-by-step history of how the change was built or reviewed

Line budget for a newly written ADR, checkable with `wc -l
docs/adr/NNNN-*.md`: target **≤ 80 lines**, hard ceiling **150
lines**. Over the ceiling, cut detail — long alternative analyses,
restated context, implementation asides — never split one decision
into two ADRs to fit the budget. The budget is no corpus-wide
invariant: pre-existing files above the ceiling stand as the
one-time rewrite left them.
