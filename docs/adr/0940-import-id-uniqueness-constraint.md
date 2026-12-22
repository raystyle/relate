---
type: adr
area: cli
claim: 9de51b88bbc2ade26176bb8d888b7e7aa06698e6
date: 2026-12-17
deciders: Relate maintainers
name: 0940-import-id-uniqueness-constraint
status: accepted
tags:
  - bulk-load
  - constraints
  - import
title: relate import declares each id column's index as the owned index of a uniqueness constraint
REFERENCES:
  - "[[adr/0724-bulk-import-command]]"
  - "[[adr/0751-import-graph-type]]"
---

# ADR-0940: relate import declares each id column's index as the owned index of a uniqueness constraint

## Context

[ADR-0724](./0724-bulk-import-command.md) creates a range index on each
named id property and nothing else. The import itself relies on the ids
being unique per id group: a duplicate id is a rejected row, because
relationship endpoints resolve through it. The finished store does not
keep that promise. A later `CREATE (:User {ID: 1})` on an imported id is
accepted, an endpoint `MATCH (a:User {ID: 1})` can then bind two nodes,
and `MERGE` on the id is not backed by a key. The only way to get the
constraint was `--graph-type` ([ADR-0751](./0751-import-graph-type.md)),
which also types every other property.

## Decision

1. **A uniqueness constraint by default.** For each label of a node group
   with a named id column, the import installs a uniqueness constraint on
   `(label, id property)` and the existing range index becomes its owned
   index: one entry, named `import_<label>_<property>`, naming both. There
   is no second index and no new flag.
2. **Rows are not checked again.** The constraint is installed as a
   catalog entry beside the built index, as the graph type is
   ([ADR-0751](./0751-import-graph-type.md)): the run already rejected
   every duplicate id in a group, so the cost is the same as the index
   alone. A row skipped under `--on-error skip` is not stored, so it never
   reaches the constraint.
3. **Unique, not key.** The constraint is `IS UNIQUE`, the weakest form
   that makes the id a safe `MERGE` key and refuses a duplicate. A null id
   is already a rejected row, so a `NOT NULL` clause would add no
   guarantee the import does not already give, and a key would imply a
   type declaration the import does not make without `--graph-type`.
4. **Only where the id is unique by construction.** Ids are unique per id
   group, not across groups. The constraint is installed only when every
   node carrying the label came from the one group that declared the id
   index, which the run knows from its own counts: the label's node count
   equals the group's accepted nodes. A label another group shares, by its
   tag or by a per-row `:LABEL`, may hold the same value or an ordinary
   property of that name, so it keeps the plain range index and gets no
   constraint. The report lists the constrained pairs under `constraints`,
   and every id index under `indexes`.
5. **With `--graph-type`.** The first label of a group keeps its key
   constraint and its backing index ([ADR-0751](./0751-import-graph-type.md));
   the other labels of an `A:B` tag get the uniqueness constraint.
6. **`--check`** reports the constraints the import would install, as it
   reports the indexes.

## Consequences

- An imported store enforces its ids: a duplicate create is refused with
  the engine's constraint error, and `MERGE` on the id finds the node.
- Opening the store backfills the constraint's key entries from the
  nodes, as it does for any other uniqueness constraint; the import
  itself builds no extra structure. On a 1.6 million node, 30 million
  relationship store this added about 2.5 s to the first open (13.3 s to
  15.8 s), while import wall time, peak memory and store size were
  unchanged.
- A store imported before this change has the plain index and no
  constraint. It is upgraded by dropping the `import_<label>_<property>`
  index and running `CREATE CONSTRAINT ... IS UNIQUE` on the property,
  which rebuilds the index as the constraint's owned index.
