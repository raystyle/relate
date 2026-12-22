### Changed

- An exact "k nearest" query over a Cartesian-2D POINT index (`MATCH (n:L)
  RETURN n.id AS id, point.distance(n.p, origin) AS d ORDER BY d, id LIMIT k`,
  optional `SKIP`) now walks the index's R-tree in distance order and reads
  the page instead of the whole label: 12 to 73 microseconds against 1.3 to
  3.9 s at one million points for `k` up to 10. Results are unchanged. Queries
  with a `WHERE`, descending or expression order, `DISTINCT`, geographic or 3D
  points keep their plan (ADR-0991).
