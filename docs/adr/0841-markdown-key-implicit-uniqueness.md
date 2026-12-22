---
type: adr
area: engine
claim: 7b1bfa8695a7539ad7bd1d25c6fdbc1c7f073d63
date: 2026-12-08
deciders: Relate maintainers
name: 0841-markdown-key-implicit-uniqueness
status: accepted
tags:
  - catalog
  - write-path
  - markdown
title: A markdown store's learned label key is an implicit uniqueness constraint
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0765-uniqueness-checked-at-the-write]]"
---

# ADR-0841: A markdown store's learned label key is an implicit uniqueness constraint

## Context

A markdown store names each node's file by its primary label's key
property ([ADR-0406](./0406-markdown-vault-snapshot-codec.md) §2), and says
the key is non-null and unique. Nothing enforced that at write time: the
key is learned into the sidecar, outside the catalog, so a second
`CREATE (:Person {name: 'Ann'})` committed to the WAL and only the
checkpoint noticed the two nodes share one file name. From then on every
checkpoint failed and no later write reached the vault.

## Decision

1. **A learned key is a uniqueness constraint.** For every label the
   sidecar records a key property for, the open installs one node
   uniqueness constraint over that label and key, with its backing index,
   named `markdown_key_<Label>_<key>`. The existing write-time check
   ([ADR-0765](./0765-uniqueness-checked-at-the-write.md)) then refuses a
   duplicate with `ConstraintValidationFailed` before it commits.
2. **Derived at every open, not stored apart.** The rows are applied
   through the redo path at the open tail, after the committed schema,
   and again on a follow reload. A label whose key a uniqueness or key
   constraint already covers — a committed ontology declares it, or an
   earlier open installed this one — adds nothing, so the application is
   idempotent; a row whose label no longer learns that key is dropped
   with its backing index, so a changed key never collides with the old
   row's name. Other codecs, and a vault without a sidecar yet, install
   nothing.
3. **Visible, ordinary catalog rows.** The constraints list in
   `SHOW CONSTRAINTS` like any other. Dropping one lasts until the next
   open, which derives it again from the learned key.

## Consequences

- The reported sequence — a repeated `CREATE` instead of `MERGE` — fails
  the statement, commits nothing, and later writes still reach the vault.
- The limit: a key is learned at a checkpoint, so a label first created
  in the current session has no constraint until the store is next opened.
  A duplicate created within that same session still reaches the
  checkpoint as before. Closing it needs a label-key resolver in the
  write path and is left to a later decision.
- A store whose WAL already holds a duplicate keeps it; the constraint
  governs later writes to those nodes.
