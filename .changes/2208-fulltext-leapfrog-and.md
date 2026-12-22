### Changed

- A fulltext `AND` now drives from its rarest required term and seeks the
  other required lists instead of reading every list through (ADR-0951):
  `common AND needle` over 24,000 documents, `common` in all and `needle` in
  one, reads 2 postings instead of 24,001. Results, order and score bits are
  unchanged. PROFILE `postings_read` now counts the entries a scan yields, so
  it reads lower for the queries that seek; queries without a required term
  and dense, heavily overlapping pairs read as before.
