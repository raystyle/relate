### Fixed

- A statement with deeply nested `EXISTS { … }`, `COUNT { … }` or `COLLECT { … }` subqueries no longer takes time that doubles per nesting level: depth 100 now plans in milliseconds where depth 28 ran past 100 seconds.
