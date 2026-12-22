### Added

- The interactive shell and piped stdin gain `.param` / `.params`: `.param {k: expr}`
  and `.param NAME => expr` set typed query parameters (the expression is
  evaluated once by the engine, read-only), bare `.param` lists them as one
  sorted Cypher map, and `.param clear` drops them; launch-time `--param`
  values are the same set.
