### Fixed

- A store whose process was killed while a checkpoint wrote its schema mirror (a leftover `.relate/schema/<file>.tmp-<hex>`) opens again, read-only and writable, on directory and single-file `.rl` stores. The open used to refuse it as schema-mirror drift with advice a `.rl` store could not follow; it now opens the last committed state, and a writable open removes the leftover.
