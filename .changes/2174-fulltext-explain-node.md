### Added

- `db.index.fulltext.explainNode(indexName, query, node)` explains the BM25
  score a fulltext `SEARCH` returns for one node: one row per matching
  clause and field with `term`, `tf`, `df`, `boost`, `fieldScore`,
  `contribution`, and the node's `score`, bit-identical to the ranking's.
  Supports flat OR lists of exact terms with field qualifiers and boosts;
  other query shapes are an argument error (ADR-0949).
