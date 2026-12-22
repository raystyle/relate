---
type: adr
area: engine
claim: 1ff5b592ff434beeef9523c32707851310214136
date: 2026-12-09
deciders: Relate maintainers
name: 0852-markdown-key-is-a-node-key
status: accepted
tags:
  - catalog
  - write-path
  - markdown
title: A markdown store's learned label key is a node key, not only unique
REFERENCES:
  - "[[adr/0841-markdown-key-implicit-uniqueness]]"
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
---

# ADR-0852: A markdown store's learned label key is a node key, not only unique

## Context

[ADR-0841](./0841-markdown-key-implicit-uniqueness.md) installs the learned
key of each label as an implicit uniqueness constraint, so a duplicate key
fails the statement instead of failing every later checkpoint. It covers half
of the codec's rule: the vault requires the key to be **non-null and unique**
([ADR-0406](./0406-markdown-vault-snapshot-codec.md) §2). A uniqueness
constraint allows an absent property, so `CREATE (:Note {title: 'x'})` on a
vault whose `Note` key is `body` commits to the WAL, and the checkpoint then
refuses the node ("has no 'body' property"). Every later writable run fails
the same way until the key is set, and the guide's promise that Cypher
refuses a node without its key does not hold.

## Decision

1. **The implicit constraint is a node key.** The row the open installs for a
   learned key is a node key constraint (the `key` kind: unique and
   non-null) named `markdown_key_<Label>_<key>`, instead of a uniqueness
   constraint. The existing write-time check refuses a node that lacks the
   property with the constraint's own error, before the statement commits.
2. **A held row of the old kind is replaced.** A store opened after this
   change holds `unique` rows from ADR-0841. An implicit row whose kind is
   not `key` is dropped with its backing index and re-installed as a node
   key, the way a changed key already is; a row any other constraint covers
   still adds nothing.
3. **Nothing else changes.** Naming, derivation at every open, visibility in
   `SHOW CONSTRAINTS`, and the learned-at-checkpoint limit of ADR-0841 stand.

## Consequences

- A write that would leave a node without its label's key is refused at the
  statement that creates or clears it (`CREATE`, `SET n.key = null`,
  `REMOVE n.key`, adding the label), and later writes still reach the vault.
- A store whose WAL already holds a keyless node keeps it; the checkpoint
  still refuses it until the property is set.
- The limit of ADR-0841 holds: a label first created in the current session
  has no constraint until the store is next opened.

## Alternatives considered

- **A separate existence constraint beside the uniqueness one.** Two rows to
  keep in step per label for the effect one node key row has.
- **Refuse at the checkpoint only (today).** The write is already durable, so
  the store is unusable until the user finds the cause.
