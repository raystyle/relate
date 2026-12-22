# PROFILE a `COMBINE`

Run with `cargo run -p relate --example profile_combine`.

A hybrid `COMBINE` (ADR-0379, behind the `hybrid-search` preview) fuses the
ranked lists of two or more sources. The plan shows what each source did.

`EXPLAIN` renders the sources inside the `COMBINE (…)` details text and marks
each vector source the filter-first pre-filter may serve
`(filter-first: eligible)` — the static gate of ADR-0894, per source (a
fulltext source never carries it; the parser rejects a property filter on
one). `PROFILE` adds `ClauseMetrics::combine`, a `CombineProfile`: one
`CombineSourceRecord` per source in first-seen order — `path` (the 0-based
ordinal, prefixed by every enclosing source's ordinal for a nested
`COMBINE`), `index`, `candidates` (the fetched list's length), and `scan`,
the scan facts typed by the source's kind (`CombineSourceScan::Vector` with a
`VectorScanCounters` naming the path that served that source,
`CombineSourceScan::Fulltext` with a `FulltextScanCounters`, or `Combine`) —
beside
`fused_entries` and `fused_bytes`, the fused stage's set size and workspace
charge. `ClauseMetrics::fulltext_scan` carries the same fulltext facts for a
plain fulltext `SEARCH`.

The example fuses a filtered vector source with a fulltext source: EXPLAIN
marks only the vector source, and PROFILE shows `filter_first: 1` on the
vector record and `docs_scored: 4` on the fulltext one. On the machine-native
wire form the records are the `CombineSources` list (each entry's `Source`,
`Kind`, `Index`, `Candidates` and the `VectorScan*` or `FulltextScan*` keys of
its kind) beside `CombineFusedEntries` and `CombineFusedBytes` (pinned by
`relate/relate/tests/integration/combine_plan_profile.rs`).
