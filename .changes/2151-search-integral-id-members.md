### Fixed

- An inner `WHERE id(n) IN [0.0]` of a FULLTEXT or VECTOR `SEARCH` source
  now matches node 0, like the same predicate in an ordinary `WHERE` and in
  the outer `SEARCH ... WHERE`: an exactly integral float member is the id
  it equals. Non-integral and non-finite members still match nothing.
