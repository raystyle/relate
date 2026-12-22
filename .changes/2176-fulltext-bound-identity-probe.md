### Changed

- A fulltext `SEARCH` restricted to known ids — a node the statement already
  bound (`MATCH (n:Doc {i: 4096}) WITH n MATCH (n:Doc) SEARCH n IN (...)`),
  an inner `WHERE id(n) IN $ids`, or `n IN $nodes` — now reads only those
  nodes' postings instead of every posting of the query's terms, and a
  pre-bound node no longer re-scans the posting list once per widening pass
  (4096 tied documents: 57,344 postings read before, 1 now). Answers, order
  and scores are unchanged.
