### Fixed

- A lookup that covers every key of a composite index now probes the smallest key's postings and checks the other keys' postings for each id, in the map form (`{x: …, y: …}`), in the `WHERE` form (`r.x = … AND r.y = …`), and in `MERGE`. On a 200 x 200 grid, 40,000 two-key lookups drop from about 0.53 s to 0.19 s in the map form and from about 3.1 s to 0.21 s in the `WHERE` form. `EXPLAIN` and `PROFILE` name every indexed property in the seek's details line.
