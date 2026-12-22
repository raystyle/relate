### Fixed

- Explicit `GROUP BY` now accepts `*` projections when every surviving variable
  carried by `*` is covered by a grouping key (including zero-aggregate
  `RETURN * GROUP BY a, b` and shadowing aliases like
  `RETURN *, 10 AS x, count(*) AS cnt GROUP BY x, y`), and `ORDER BY`/`WHERE`
  subclauses now accept verbatim complex explicit `GROUP BY` keys such as
  `ORDER BY a.x + 1` under `GROUP BY p, a.x + 1`.
