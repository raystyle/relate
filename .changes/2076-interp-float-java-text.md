### Fixed

- String interpolation (`s"{…}"`) now renders a float, and a point's
  coordinates, exactly as `toString()` does: `s"{1.0E7}"` is `"1.0E7"`
  and `s"{1.0E-5}"` is `"1.0E-5"`, matching Neo4j, where it used to
  write `10000000.0` and `0.00001`.
