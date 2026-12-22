---
type: adr
area: ecosystem
claim: cd12ca47e5bcfd7e90a75e1ede261e8b51d08b47
date: 2026-12-09
deciders: the maintainers
name: 0863-folder-codec-file-selection-and-spec-mappings
status: accepted
tags:
  - extensions
  - ontology
  - storage
title: Folder codecs select their own files, and the structured codec maps them through the ontology's data source tables and mappings
REFERENCES:
  - "[[adr/0834-folder-codec-extensions]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0874-ontology-graph-spec-2-0-0-bump]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
---

# ADR-0863: Folder codecs select their own files, and the structured codec maps them through the ontology's data source tables and mappings

## Context

If the host chose a codec's files by extension alone
([ADR-0834](./0834-folder-codec-extensions.md)), `.env` and
extension-less `CODEOWNERS` would never reach any codec, and a codec whose
mapping names a few files would still receive every file of its
extensions. Which files a codec reads is the codec's knowledge.

A codec for structured files — CSV, line files, JSON and YAML documents —
needs a mapping from rows to nodes and relationships. The Ontology Graph
Spec already models one: `data_source_tables` describe tabular sources and
`data_source_mappings` map their rows
([ADR-0874](./0874-ontology-graph-spec-2-0-0-bump.md)). A private mapping
language would be a second model that drifts.

## Decision

1. **The codec selects its files.** `select` is a wire method and a trait
   member. At open the host walks the folder and offers every candidate
   path in one sorted call; it reads, sends and guards only the paths the
   codec answers, and an answer outside the offer fails the open. Each path
   is decided on its path (and the ontology) alone, so the host may offer
   any subset. The walk never offers anything under a hidden directory
   (`.relate/`, `.git/`), a hidden entry that is not a plain file, a name
   carrying a control character, the store's own files
   ([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §3), the
   codec's views, or an excluded path
   ([ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)). The
   Rust kit's default keeps the paths with a declared `fileExtensions`
   extension.
2. **Hidden files are an opt-in.** A codec declaring `walksHiddenFiles`
   is offered hidden files (`.env`, `sub/.npmrc`); every other codec sees
   none, and never writes one: a patch path naming a hidden file refuses.
3. **Patches stay in the selection.** A patch writes and deletes only
   selected files. A written path the folder does not hold is offered to
   `select` alone and refused unless selected; a written path the load did
   not read but the folder now holds refuses as a folder changed on disk.
   A checkpoint's written files join the selection; a file outside it is
   neither read nor guarded, and a new file joins at the next load.
4. **Declared views are validated.** Each `viewFileNames` entry must be
   one plain file name — non-empty, no `/` or `\`, not `.` or `..`, no
   control character, none of the store's own files under the case and
   Unicode fold — or the handshake fails. Views are never offered or
   guarded.
5. **The structured codec maps through the spec.** The first-party
   `structured` codec reads `extensions.data_source_tables` and
   `extensions.data_source_mappings` in the Ontology Graph Spec 2.0 shape
   through the spec crate's typed model, and runs its `mappable`
   validation (every reference resolves, every relationship end is
   identified) before compiling. `NODE` and `RELATIONSHIP` mappings are
   supported; `QUERY` refuses the compile; `mode` and `depends_on` are
   accepted and ignored; with several mapping lists,
   `extensions.custom.relate.mappings` must name one. It asks for the
   ontology, refuses at commit, and opts into hidden files.
6. **A table is a view over files.** The spec gives property and
   identifier mappings no extension slot, so the view lives under the
   table's `custom.relate`: a `files` glob (default the table id), a
   `format` (`csv`, `lines`, `json`, `yaml`; default by extension), a
   `template` and `skip` pattern for line files, a `rows` path for
   documents in a small invertible subset of JSONPath. A column's
   `custom.relate.path` locates its cell, with bindings for the entry
   names and indexes the `rows` wildcards bind and for the file (`$file`).
   A CSV or line cell is a string unless the ontology declares a type,
   parsed from the cell's text; a document value is read into its declared
   type by lossless steps only. A value that fits no step refuses, naming
   the file, row, property, column and types — never the value, so a
   secret in `.env` stays out of logs.
7. **Identity and joins.** A `NODE` mapping needs `identifying_properties`,
   each `STRING` or `INTEGER`; `identifying_columns` (and `node_column`
   join entries) are converted to the properties those columns map, and a
   column no property maps refuses the compile, since a write could not
   fill it. A node's key is its file plus its identifying values (a
   document row's, its file plus its concrete rows path), so reordered rows
   keep their ids. A relationship matches each end's columns against the
   end node's identifying values: from the end node's own table it is a
   foreign-key cell, from any other table a join-table row.
8. **Minimal write-back.** Untouched rows stay byte-identical: CSV is
   scanned by byte position (RFC 4180, a BOM, the header row), lines by
   line, and every edit — a cell write, a row append, a row delete — goes
   through the YAML kit's one span splice, which refuses overlapping
   edits. The codec decodes the edited files again and refuses unless they
   read back as the requested graph.
9. **Placement is decided at commit.** `check` asks in one round for the
   files the pending writes touch: each written node's file, and for a new
   row the table's literal glob or the file its `$file` column names. A
   new row in a wildcard-glob table that names no file, or a `$file` value
   the glob does not match, refuses the commit — for a join table, any
   write at a node its rows join. The check admits only when an encode over
   those files succeeds; an unmapped label or property, a label change, or
   two nodes with one key refuse, and nothing is written.

## Alternatives considered

- **The host matches the mapping's globs.** The host would interpret a
  codec-owned mapping.
- **Wider extension lists, or file names in the handshake.** Every codec
  would receive every such file whatever its mapping names, and a fixed
  list cannot follow the ontology.
- **Offer hidden files to every codec.** A codec that never reads them
  would still see `.env` secrets; least privilege makes it an opt-in.
- **A private mapping language under `extensions.custom`.** A second model
  for one job, without tabular sources or the spec's validation.
- **Per-property extras on the property mappings.** The spec closes those
  shapes; a strict parse refuses them and `db.ontology.set` drops them.
- **Row position as identity.** A sort or an inserted row would move every
  id after it.
- **A CSV library.** None a codec child may link reports byte spans, and
  minimal edits need them.

## Consequences

- One mapping model across CSV, line, JSON and YAML folders, in the spec's
  own vocabulary; examples ship as runnable folders the end-to-end tests
  open.
- Dotfiles become codec input only for a codec that asks; every codec
  answers one more call per open.
- The structured codec ships as its own installable package on top of the
  seam.
