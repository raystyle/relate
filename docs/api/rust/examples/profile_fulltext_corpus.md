# PROFILE a fulltext corpus build

Run with `cargo run -p relate --example profile_fulltext_corpus`.

A fulltext search reads an inverted corpus of the index. The first search of an
index builds it, later searches find it cached, and a write to an indexed
property outdates it. After a few edits an exact-term search is ranked from the
stale corpus plus the edited documents instead of a rebuild (ADR-0973). `PROFILE` tells these apart in the operator's
`ClauseMetrics::fulltext_scan` (`FulltextScanCounters`, ADR-0930):

| Search | `corpus_warm` | `corpus_cold` | `corpus_delta` | `corpus_rebuilt` | `corpus_statement_built` | `corpus_documents` |
| --- | --- | --- | --- | --- | --- | --- |
| first search of the index | 0 | 1 | 0 | 0 | 0 | documents built over |
| repeat, nothing written | 1 | 0 | 0 | 0 | 0 | 0 |
| exact term after an edit of an indexed property | 0 | 0 | 1 | 0 | 0 | 0 |
| prefix, phrase or fuzzy query after an edit | 0 | 0 | 0 | 1 | 0 | documents built over |
| in a transaction with an uncommitted write | 0 | 0 | 0 | 0 | 1 | documents built over |

A build also reports where its time went: `build_enumerate_ns` (listing the
indexed population), `build_read_tokenize_ns` (reading the indexed properties
and tokenizing them) and `build_assemble_ns` (assembling the corpus). The
times are `0` when no build ran, and a phase that ran reports at least `1`, so
a warm serve is never mistaken for a fast build. A statement that ran no
fulltext scan has no group at all.

The same keys ride a `COMBINE` fulltext source's record, the `relate.plan/v1`
document (`actual.fulltext_scan`, with `build_*_ms` in milliseconds) and the
plan arguments (`FulltextScanCorpusCold`, `FulltextScanBuildReadTokenizeNs`,
and so on). The tests behind the table are
`relate/relate/tests/integration/fulltext_corpus_profile.rs`.
