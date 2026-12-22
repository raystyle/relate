### Fixed

- A seven-digit compact date such as `date('0001012')` is the compact ordinal
  `YYYYDDD` (January 12th), as in Neo4j; it was read as year, month and a
  one-digit day (January 2nd), in `date`, `localdatetime` and `datetime`.
