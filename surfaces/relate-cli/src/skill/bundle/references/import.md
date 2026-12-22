# Bulk import from CSV / Parquet

```bash
relate import -d ./store --nodes Person=people.csv --relationships KNOWS=knows.csv
```

Builds a **new** store in one streaming pass (neo4j-admin-style headers) and
exits; the store opens with a clean WAL. Use it for large datasets instead of
`LOAD CSV` or per-row `CREATE`.

- `-d, --database PATH` — must not exist (exit 5 `conflict` if it does). A
  failed run removes what it created.
- `--nodes TAG=FILE[,FILE...]` / `--relationships TYPE=FILE[,FILE...]` —
  repeatable. `FILE` is a path (`*`/`?` glob in the file name) or an
  `http(s)` URL (never a glob; presigned S3 URLs work — quote them, they hold `?`/`&` — `s3://` is not read); CSV
  streams, Parquet (`.parquet` or `PAR1` magic) is spooled.
- Parquet keeps its own column types. Plain column names need a mapping, inline
  `--nodes 'Tag={tagId:ID(Tag)=Id; name=TagName; uses=Count},tags.parquet'`
  or a two-row file first (`--nodes Tag=map.csv,tags.parquet`: header cells,
  then the Parquet columns). Only mapped columns import; a bare `name` reads
  the same-named column; quote `"a;b"` names (`""` = a quote).
- Headers: `id:ID(Group)`, `:START_ID(Group)`, `:END_ID(Group)`, `:LABEL`,
  `:TYPE`, `:IGNORE`, `name:type` (`string|int|float|boolean|date|localdatetime|datetime`; `duration` is not a header type, `SET` it after the import;
  `"loc:point"` declares a point (cell = a Cypher map, `{x: 1.5, y: 2.0}` or `{longitude: 12.5, latitude: 55.5, crs: 'wgs-84'}`, CSV-quoted), `point{crs:wgs-84}` a default CRS for cells naming none (`wgs-84`, `wgs-84-3d`, `cartesian`, `cartesian-3d`; a cell `srid` beside it is an error), `point[]` `;`-separated maps; no point index is created;
  `[]` arrays split on `;`; Parquet dates and timestamps import as temporals;
  `"emb:vector{dimensions:768}"` declares a vector, coordinates `;`-separated in CSV or a Parquet
  numeric list; `coordinateType` (`byte|short|int|long|float|double`) is optional and
  **omitted stores FLOAT16** (2 B/coord, rounded; declare `float`/`double` for exact storage);
  no vector index is created). Delimiter (`,` `|` tab `;`) and untyped column types are detected;
  headerless one-column node files are ids, two-column relationship files are
  start,end. Each named id property gets a uniqueness constraint per label (its range index is the owned
  index; an id shared by several id groups keeps a plain range index).
- `--null TEXT` (a CSV cell equal to TEXT is null, e.g. pokec's `null`), `--on-error fail|skip`, `--graph-type` (install a graph type from the headers: id = key, other properties typed and optional, one pattern per relationship type; rows are not re-checked), `--check` (validate, write nothing), `--json`,
  `--pretty`, `--max-rows N` (rejected rows listed; agent default 100).
- Result is one JSON report (counts, `schema`, `rejected`, `elapsed_ms`,
  `peak_rss_bytes`). Errors use the standard envelope; exit 2 usage, 5 target
  exists, 6 rejected input (`file:line` in the message), 1 runtime.

Gotchas: a relationship header whose `(Group)` no node file declares fails once
(exit 6) — fix the header typo rather than skipping rows. Run `--check` first on
unfamiliar data. Spec: `docs/api/cli/spec.md` ("`import` command").
