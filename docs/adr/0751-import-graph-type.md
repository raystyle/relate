---
type: adr
area: cli
claim: e9a5db46298da865402e511a43770c2ec8cf4fc8
date: 2026-12-01
deciders: Relate maintainers
name: 0751-import-graph-type
status: accepted
tags:
  - bulk-load
  - graph-type
  - import
title: relate import --graph-type derives the store's graph type from the import headers and installs it without re-validating rows
REFERENCES:
  - "[[adr/0388-graph-type-trio-optional-properties-default-values-implied-labels]]"
  - "[[adr/0724-bulk-import-command]]"
---

# ADR-0751: relate import --graph-type derives the store's graph type from the import headers and installs it without re-validating rows

## Context

[ADR-0724](./0724-bulk-import-command.md) builds a store from files and
creates a range index per named id property, and nothing else. A store
built by `LOAD CSV` or a notebook declares a graph type (keys, typed
properties, relationship patterns); a bulk-imported store of the same
data declares none, so the two diverge even when labels and property
names agree. Installing a type after the load through `ALTER CURRENT
GRAPH TYPE` would validate every node and relationship again, which is
the cost the importer exists to avoid.

## Decision

1. **Opt-in `--graph-type`.** Without the flag nothing changes. With it,
   the import installs a graph type derived from what it already knows:
   the group headers and the types they resolved (declared, Parquet, or
   inferred). Derivation reads headers only; it costs nothing per row.
2. **Node types.** One element type per node group, identified by the
   group's first label. Extra labels (`A:B`) stay on the nodes but are
   not part of the type: expressing them needs implied labels, which is
   preview-gated and out of scope. A named `ID(group)` column is the
   key (`NOT NULL`, `IS KEY`); an unnamed one declares no key.
3. **Every other property is optional.** It is declared with its plain
   type and no `NOT NULL`: a value that is present must have the type, an
   absent one is allowed. This is what an import means by an empty or
   null cell (an absent property), so imported nulls never invalidate the
   type. The bare `ANY` optional-property form
   ([ADR-0388](./0388-graph-type-trio-optional-properties-default-values-implied-labels.md))
   is not used and the import does not depend on its preview gate. A null
   id is still a rejected row, never a relaxed key.
4. **Types.** `int`, `float`, `string`, `boolean`, `date`,
   `localdatetime`, `datetime` map to `INTEGER`, `FLOAT`, `STRING`,
   `BOOLEAN`, `DATE`, `LOCAL DATETIME`, `ZONED DATETIME`; an array column
   to `LIST<T NOT NULL>`; a vector column to `VECTOR<T>(N)` with the
   declared coordinate type and dimension.
5. **Relationship patterns.** A graph type holds one pattern per
   relationship type, so the import derives one per type (every
   `:TYPE` value seen, for a type column) from the groups that produced
   it. An endpoint carries a label when every group using the type has
   exactly one node label for that end's id group; where they differ, or
   an id group is shared by files of different labels, the endpoint is
   left unlabeled, which is always valid and never narrower than the
   data. Relationship property columns are optional typed properties of
   the pattern.
6. **Conflicts are errors, not widening.** A label declared by two node
   groups must share one id group (ids are unique per group, so the key
   holds) and agree on every property type; otherwise the run fails with
   a validation error (exit 6) naming both files and the property. The
   same holds for the property types of a relationship type declared by
   two groups. A label that the data carries beyond its own group (an
   extra label of another group, or a `:LABEL` column value) is also an
   error: the type's key and properties would not hold for those nodes.
   The importer checks this from the per-label counts it already keeps.
7. **Trusted install.** The importer has already coerced every value to
   its declared type, resolved every endpoint and refused every duplicate
   or null id, so the type holds by construction. The engine gains one
   inherent method on its in-memory graph, `Graph::install_graph_type`,
   taking the canonical graph-type specification text. Like WAL replay and
   the persisted-spec restore it parses and installs without validating
   rows and without the preview check; unlike the restore it also writes
   the derived constraint rows into the catalog, which the checkpoint's
   identity checks require. The importer installs on its catalog graph
   before the checkpoint, so the store opens with the type and its
   enforcing constraints and refuses a mistyped value or a duplicate key
   afterwards. Where a key's unique index would duplicate the id range
   index the importer creates, only the key's is kept.
8. **Reporting.** The JSON report names the installed type
   (`graph_type`: the canonical specification text); `--check` prints the
   type that would be installed and writes nothing.
9. **Named types are not part of this change.** The flag takes no name;
   the type becomes the store's current graph type.

## Consequences

- A bulk-imported store and a notebook-built one can declare the same
  model; `SHOW CURRENT GRAPH TYPE` lists the types, keys, optional
  properties and patterns.
- Wall time and peak memory with the flag stay within noise of the run
  without it: no row is read again.
- The trusted path is only as correct as the importer's coercion. A
  later change that lets a value reach the spill unchecked would break
  the type silently, so the import tests assert the enforced behavior on
  the opened store (mistyped value and duplicate key refused).
- An unlabeled endpoint for a shared id group is looser than a
  per-row-label pattern; a row-routing follow-up can narrow it.
