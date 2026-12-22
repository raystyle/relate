---
type: adr
area: cli
claim: 061f3d97083cf8d85c8fd8487fe9e7a8b76f9419
date: 2026-11-28
deciders: Relate maintainers
name: 0724-bulk-import-command
status: proposed
tags:
  - bulk-load
  - checkpoint
  - import
title: relate import builds a store from CSV and Parquet in one streaming pass
REFERENCES:
  - "[[adr/0069-cli-lifecycle-commands]]"
  - "[[adr/0194-cli-error-envelope-and-exit-codes]]"
  - "[[adr/0200-query-command-and-database-flag]]"
  - "[[adr/0555-operators-stream-rows-never-accumulate]]"
---

# ADR-0724: relate import builds a store from CSV and Parquet in one streaming pass

## Context

External datasets (benchmark suites, migrations, CSV/Parquet exports)
reach a store today only through `LOAD CSV` scripts and per-suite
preparation helpers. Each row is a Cypher write through the query path.
There is no first-class path from files to a checkpoint, and loading
dominates the setup time of performance-test datasets.

## Decision

1. **A lifecycle verb, `relate import`** (ADR-0069 shape: first argument
   only, exits after the run). It lives in a new surface crate
   `surfaces/relate-import` (file readers, header model, id resolution,
   report) and is wired into the CLI under its own Cargo feature in the
   `full` bundle.
2. **Input dialect follows `neo4j-admin database import full`**:
   - nodes: `--nodes LABEL[:LABEL2]=FILE[,FILE...]`
   - relationships: `--relationships TYPE=FILE[,FILE...]`
   - headers inline (first row) or in a leading header-only file;
     columns `:ID(group)`, `:START_ID(group)`, `:END_ID(group)`,
     `:LABEL`, `:TYPE`, and typed properties (`name:string`, `age:int`,
     `tags:string[]`); globs expand to sorted file lists.
   - Parquet files use the same column names; the file format is taken
     from the extension, never a flag. Their column types are used as
     they are. Plain column names are mapped with a name-mapping header
     (neo4j-admin's Parquet extension): two rows, the header cells and
     the Parquet column each reads, as a leading `.csv` file or inline,
     `--nodes 'Tag={tagId:ID(Tag)=Id; name=TagName},f.parquet'`
     (`header=COLUMN` entries split on `;`, either side double-quoted).
     Only mapped columns are imported; a header type overrides the
     file's.
   - Vector columns follow neo4j-admin's `vector` header type:
     `"emb:vector{coordinateType:float,dimensions:768}"` with
     `coordinateType` one of `byte`, `short`, `int`, `long`, `float`
     (32-bit), `double` and `dimensions` within the engine's 1 to 4096
     domain. A CSV cell holds the coordinates `;`-separated; a Parquet
     list, large-list or fixed-size-list column of numbers is read
     directly, and an undeclared list column is refused. The value is
     built through the engine's coordinate rules (integers within the
     width, floats rounded to the type's precision, non-finite refused),
     so an imported vector is the value `vector()` would build. No
     vector index is created: it stays a separate statement. Not
     admitted yet: the reduced-float kinds (behind their preview gate)
     and a flag for another coordinate delimiter.
3. **Infer first, flag only the rest.** CSV delimiter, quote and array
   delimiter are sniffed from the header and a sample; untyped columns
   take a type from the sampled values. Kept flags: `-d/--database`,
   `--nodes`, `--relationships`, `--on-error fail|skip` (one policy for
   bad relationships, duplicate ids and bad rows), `--check`, plus the
   existing `--mode`/`--json`/`--pretty` output vocabulary (ADR-0107,
   ADR-0240).
4. **Direct checkpoint build.** Rows stream into a builder that emits the
   checkpoint through the codec without replaying the WAL. Property bytes
   live in append-only spill files, not in memory (ADR-0555). Declared
   breakers: the id map (one entry per node, resolving relationship
   endpoints) and the id list the codec takes (8 bytes per row).
5. **Never half-writes.** The store is created exclusively; if the run
   fails, what it created is removed. An existing target is a `conflict`
   (exit 5). A relationship header naming an id group that no node file
   declares is one structural validation error, not a per-row rejection.
6. **Agent contract reused, nothing invented.** Result is one JSON object
   (counts per label/type, rejected rows with file/line/reason, elapsed,
   peak memory, store path); errors use the ADR-0194 envelope and exit
   codes; rejected-row lists are capped under an agent harness with
   `truncated: true`. Progress is JSONL on stderr. `--check` validates
   and prints the resolved schema and planned counts without writing.
   The command appears in `agent-context` and scoped `--help` with tested
   examples.

## Real-dataset constraints (benchmark suites)

- **Id groups map to labels.** `:ID(City)` names a group, ids are unique
  per group only, and a relationship file's `:START_ID(City)` /
  `:END_ID(Country)` resolve against those groups. A node file declared
  `--nodes City=City.csv` binds group `City` to label `City`.
- **Relationship type comes from the flag, not the file name.**
  `--relationships hasTag=Comment_hasTag_Tag.csv`; endpoint labels come
  from the header groups.
- **Delimiter is sniffed** (`|`, tab, `,`), so `|`-delimited LSQB files
  and tab-delimited SNAP files need no flag.
- **Headerless inputs** (SNAP CSV and Parquet: `id`; `id1`,`id2`, no
  roles marked): a node file with one column takes it as the id; a
  relationship file with exactly two columns takes them as start and end
  by position. Anything else headerless is a usage error naming the
  inline-header fix. No `--id-column` family of flags unless a later
  dataset needs it.

## Remote inputs

A `--nodes` / `--relationships` file may be an `http://` or `https://`
URL. CSV streams from the response body through the same reader as a
local file (bounded memory). Parquet needs random access, so it is
spooled to a temp file before reading (refused past 64 GiB). The importer fetches with `ureq`,
the HTTP dependency the CLI already carries (no new dependency); an
`https://` URL refuses a redirect to plaintext, and a URL is never a glob.
Object stores are reached through their `https` URLs: public objects
and presigned URLs (the signature rides in the query string, which is
kept verbatim and ignored for format detection); native `s3://` is not
read.

## Seam below the CLI

The checkpoint codecs read from a graph through `GraphExport` (per-id
`node_at`/`rel_at`). The importer implements that public trait over
spill files instead of an in-memory graph: nodes get dense ids in input
order, fixed-width index records point at property bytes in an append-only
file, so a row read is one seek. The store is then created exclusively
(`parse_uri_creating`, the clone path of ADR-0161), checkpointed with
`checkpoint_at`, and given an empty WAL with `init_empty_wal`; a failure
removes what the run created. No change to `relate-storage` is needed.
Memory is bounded except the id map (one entry per node) and the id list
the codec takes (8 bytes per row); both are declared breakers.

## Consequences

- One new surface crate, one new CLI verb and
  `docs/api/cli/` section; no engine-crate dependency on the surface.
- Dropped neo4j-admin flags (`--delimiter`, `--quote`,
  `--array-delimiter`, `--multiline-fields`, `--trim-strings`,
  `--input-encoding`, `--ignore-extra-columns`,
  `--auto-skip-subsequent-headers`, `--report-file`, `--id-type`) are
  recoverable as additive overrides if sniffing proves insufficient;
  `--null TEXT` (a cell equal to `TEXT` is a null, as in real datasets that
  spell null as a literal) is the first one added.
- Acceptance: LSQB SF0.1 and LDBC SNB SF0.1 import with published
  counts; the pokec load beats the `LOAD CSV` path on time and peak RSS.

## Rulings

- The write path is the push-side image source in `relate-storage`
  (option A); the importer does not drive the write engine.
- The output is always a clean checkpoint plus an empty WAL positioned at
  the checkpoint LSN (`init_empty_wal`), so the store opens with nothing
  to replay. There is no durability-mode flag.
- Labels, relationship types and id-group indexes declared by the headers
  also create schema entries in the checkpoint's catalog image, not data
  only.

## Later references

- [ADR-0751](./0751-import-graph-type.md) adds `--graph-type`: a graph type
  derived from the headers and installed without re-validating rows.
- [ADR-0821](./0821-bulk-import-vector-header-optional-coordinate-type.md)
  makes the vector header's `coordinateType` optional: omitted, the vector
  imports under FLOAT16 (ADR-0772). `dimensions` stays required and a
  declared kind is unchanged.
- [ADR-0940](./0940-import-id-uniqueness-constraint.md) makes each id
  column's index the owned index of a uniqueness constraint by default,
  where the id is unique by construction.
