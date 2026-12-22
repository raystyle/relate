### Added

- `relate import` reads a `point` column type: `name:point`, a default CRS with
  `name:point{crs:wgs-84}` and arrays with `name:point[]`. Each cell is a Cypher
  map such as `{longitude: 12.5, latitude: 55.5}`, built by the same rules as
  `point()`, so a geospatial CSV loads in one pass and is ready for a `POINT`
  index. `--graph-type` maps the column to `POINT`.
