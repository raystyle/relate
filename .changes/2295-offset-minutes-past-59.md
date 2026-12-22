### Fixed

- A numeric UTC offset whose minute or second field is above 59 (`+05:60`,
  `-0560`) is rejected as an invalid offset, as in Neo4j; it was carried into
  the hour (`time('12:00+14:60')` answered `+15:00`).
