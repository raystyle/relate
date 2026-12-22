### Fixed

- A directory store whose root-layout evidence object (`graph.json`, a Parquet `nodes/` or `relationships/` directory, …) exists but cannot be inspected (permissions, an I/O fault) now fails the open with a storage error naming the path. It used to read as "no classic store", so a read-only open or an explicit markdown request could proceed as if the directory held no snapshot files.
