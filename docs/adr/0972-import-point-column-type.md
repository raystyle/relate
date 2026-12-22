---
type: adr
area: cli
claim: 0942f410f11cf9991cd3b966c63aea3f5e71ebd6
date: 2026-12-21
deciders: Relate maintainers
name: 0972-import-point-column-type
status: accepted
tags:
  - bulk-load
  - import
  - values
title: relate import reads a point column type
REFERENCES:
  - "[[adr/0167-point-accepts-map-like-entities]]"
  - "[[adr/0445-point-crs-key-names-the-srid]]"
  - "[[adr/0724-bulk-import-command]]"
  - "[[adr/0751-import-graph-type]]"
  - "[[adr/0821-bulk-import-vector-header-optional-coordinate-type]]"
---

# ADR-0972: relate import reads a point column type

## Context

[ADR-0724](./0724-bulk-import-command.md) gives `relate import` the
neo4j-admin header grammar with seven scalar types, their `[]` arrays, and
the `vector{...}` type. A point cannot be imported: a `point` header is
rejected with the supported-type list, an untyped column of point text
imports as a string, and the help, the CLI spec and the skill reference tell
the user to `SET` points after the import. That is a full extra pass over
every geospatial dataset, and a `POINT` index cannot be built until it ran.

The engine already fixes what a point is: `point()` takes a map and applies
one construction core ([ADR-0167](./0167-point-accepts-map-like-entities.md),
[ADR-0445](./0445-point-crs-key-names-the-srid.md)) — key family decides
cartesian against geographic, `srid` or `crs` picks one of four CRS codes,
the third axis decides 2D against 3D, and ranges are checked. Its text form
is `point({x: 1.5, y: 2.0, crs: 'wgs-84'})`, whose inner map is itself a
valid `point()` argument. neo4j-admin's `point` type reads that map form,
with an optional `point{crs:...}` header default. This ADR follows that
grammar, checked against neo4j-admin's `database import full`: header,
cell shape, arrays and rejections below behave as it does, except where a
deviation is named.

## Decision

1. **Header spelling: `name:point`, with an optional default CRS —
   `name:point{crs:wgs-84}`** — the brace form the `vector{...}` type
   already uses. The value is written bare or single-quoted
   (`{crs:wgs-84}` and `{crs:'wgs-84'}` are the same). `crs` takes the four
   names of ADR-0445, case-insensitive; an unknown key or name is a typed
   header error naming the grammar. The CRS
   is a default for cells that name none, not a constraint. No dimension
   appears in the spelling: each cell carries its own, and the CRS name
   already encodes it (`wgs-84` against `wgs-84-3d`). `name:point[]` (and
   `point{crs:...}[]`) is an array of points (neo4j-admin accepts it, though its
   documentation does not mention it), elements `;`-separated (the importer's array delimiter, as for every
   array type; the commas inside each map are not delimiters).
2. **Cell grammar: the Cypher map literal** that `point()` accepts —
   `{x: 1.5, y: 2.0}`, `{longitude: 1.5, latitude: 2.0, height: 3.0}`,
   optionally with `crs: 'wgs-84'` or `srid: 4326`. The reader is a small
   parser of that literal subset (identifier keys, numeric values, quoted CRS
   names) feeding the one `point()` construction core, so every rule of
   ADR-0167 and ADR-0445 holds unchanged: key families, srid and dimension
   checks, latitude bounds, longitude wrap, `crs`/`srid` agreement. The
   printer's inner map round-trips, so a pulled or exported value re-imports.
   The cell is CSV-quoted because it contains commas.
3. **CRS resolution:** a cell's `crs` wins; else the header default; else
   the key family's default ([ADR-0167](./0167-point-accepts-map-like-entities.md):
   cartesian 7203 or 9157, geographic 4326 or 4979). A cell `srid` beside a header default
   is an error (neo4j-admin: "Cannot specify both CRS and SRID"): `srid`
   is only read in a column with no default. A header default whose
   dimension disagrees with the cell's coordinates (a 2D default and a
   `z`, or a 3D default and two coordinates) is an error, not a coercion.
   Other map keys are handled as `point()` handles them (an unknown key is
   ignored there, as in neo4j-admin), so the importer adds no stricter
   rule.
4. **Missing cell:** an empty cell is a missing property, like every other
   type. There is no null spelling inside a map; a `null` coordinate is an
   error.
5. **Errors are typed and positioned.** An unparsable cell, a non-finite
   coordinate, or any `point()` rejection fails the row with the column,
   file line and cell text and the construction core's own message, under the
   existing `--on-error fail|skip`. No fallback to a string, to a default CRS
   after a failed read, or to a dropped coordinate.
6. **No inference.** An untyped column of point text stays a string; a point
   is only ever declared.
7. **Indexes and graph type.** Import still creates no index: a `POINT` index
   is a separate statement, as for vectors, and imported values are ordinary
   point values, so it builds and seeks exactly as for `SET`. `--graph-type`
   maps `point` to `POINT` and `point[]` to `LIST<POINT NOT NULL>`.
8. **Duration is out of scope.** It stays a rejected header type with its
   current message; a separate decision covers its text grammar and
   `--graph-type` mapping. Only the point half of the "not importable" notes
   is removed.
9. **Parquet** keeps reading its own column types; a point in a Parquet file
   is not decided here.

## Alternatives considered

- **WKT `POINT(x y)`.** Rejected: axis order and CRS are not expressible
  (WKT carries neither a CRS name nor the engine's four codes), 3D needs
  `POINT Z`, and the engine neither prints nor parses it, so a second
  grammar and a second set of rules would sit beside `point()`.
- **Longitude/latitude as two columns merged into one property.** Rejected
  as the base grammar: it breaks the header model's one-column-one-property
  rule and gives no spelling for 3D, CRS or arrays. A mapping-file feature
  could assemble the map text later without changing this ADR.
- **Dimension or CRS as a required header part (`point{crs:...,dimensions:2}`).**
  Rejected: the vector type needs a fixed dimension to size storage; a point
  does not, and a required CRS would reject legitimate mixed-CRS columns.
- **Infer point from map-looking text.** Rejected: shape-sniffing turns a
  string column into a point on a data coincidence.

## Consequences

- A geospatial CSV loads in one pass and is index-ready; the "SET after the
  import" workaround leaves the docs.
- The point construction core (map to a validated point value: key family,
  CRS, 2D/3D, range rules) moves out of the executor into `relate-core`
  as a public function, the way `relate_core::temporal::parse_iso` already
  serves every temporal. Both `point()` and the importer call it, so neither
  keeps a copy and the importer does not reach into executor internals.
- Later implementation lands together: header parser and coercion with unit
  tests (valid, 3D, mixed, header default, every rejection above, array,
  empty cell, `--on-error skip`); a CSV import integration test with a
  `POINT` index seek on the result; a `--graph-type` test; the point wording
  removed from `relate import --help`, `docs/api/cli/spec.md` and the skill
  reference `import.md` with the new type and an example; and a user-facing
  changelog fragment. The 2D/3D, key-family and CRS rules stay owned by the
  constructor, so they cannot drift from `point()`.
