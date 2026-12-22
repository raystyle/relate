# PROFILE vector-scan path example

Run with `cargo run -p relate --example profile_vector_scan`.

A vector `SEARCH` is answered by one of two paths (ADR-0424): the binary
companion (on by default for a BINARY-quantized index, and never for a
NONE or SCALAR one), which prunes by estimated score and reranks the
survivors exactly; or the exact `Value` sweep it declines to — on a view
with uncommitted writes, a relationship or multi-label index, or a vector
the companion cannot code. Every returned score is exact; the id set is
approximate (ADR-0801) — the scan reranks the best
`expansion x limit` rows by estimated score and stops, so recall is set by
the index's `vector.default_search_expansion_factor`, floored at 24.
`PROFILE` reports which one served: `ClauseMetrics::vector_scan` is a
`VectorScanCounters { value_scan, companion, filter_first }` counting the
scans the clause ran by serving path, with the filter-first engagements (ADR-0892) counted beside it — the
exact sweep's fused arm or the companion's survivor-mask arm (ADR-0893) —
a `0` there is the score-first decline. (The packed `f32` matrix this group once counted as a third path
was deleted, ADR-0786.)

The example searches a BINARY-quantized index so it shows the companion
(one `companion` scan), then the same statement inside a transaction
holding an unrelated uncommitted write (one `value_scan`, the same rows),
then a `NONE`-quantized index, which always takes the exact `Value` sweep;
`RELATE_VECTOR_COMPANION=off` sends a BINARY index there too. On the
machine-native wire form the group is `VectorScanValue`,
`VectorScanCompanion` and `VectorScanFilterFirst`, presence-only and
emitted together — a zero names the path that did not serve — and a
statement with no vector scan carries none of them (pinned by
`relate/relate/tests/integration/vector_profile_path.rs`). EXPLAIN carries
the static half instead: an eligible filtered search's MATCH operator
details read `filter-first: eligible` (ADR-0894).
