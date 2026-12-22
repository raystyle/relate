# Per-source scores in a `COMBINE`

Run with `cargo run -p relate --example combine_source_scores`.

A hybrid `COMBINE` (ADR-0379, behind the `hybrid-search` preview) exposes one
fused score. ADR-0953 lets each weighted source also name its own score:
`SCORE AS alias`, written after the source and before its optional `WEIGHT`.
The aliases are ordinary result columns (`Value::Float`, or `Value::Null`
when the source did not rank the entity inside its own `SKIP`/`LIMIT`
window); a real `0.0` stays distinct from `null`. The fused list, its order
and its score bits do not depend on the aliases.

The example fuses a vector and a fulltext source over four concepts: `Z` reads
a vector score of `0.0` at `LIMIT 3` and `null` at `LIMIT 2`, `M` (no
embedding) reads `null` for the vector source, and the text score and the
fused columns are read from the same row. Pinned by
`relate/relate/tests/integration/hybrid_search.rs`.
