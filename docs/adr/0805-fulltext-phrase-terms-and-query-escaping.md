---
type: adr
area: engine
claim: 24a1758e78a73dde20d49d9be0160df86cb242ad
date: 2026-12-07
deciders: Relate maintainers
name: 0805-fulltext-phrase-terms-and-query-escaping
status: accepted
tags:
  - dialect
  - errors
  - executor
  - index
  - search
title: "Fulltext: exact phrase terms, positional inverted postings, query escaping, and character-naming syntax errors"
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0578-fulltext-fuzzy-and-boost]]"
  - "[[adr/0583-fulltext-accent-folding-and-wildcards]]"
  - "[[adr/0636-fulltext-index-analyzer-both-sides]]"
  - "[[adr/0672-fulltext-cjk-tokenization-and-strict-query-syntax]]"
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
  - "[[adr/0781-fulltext-corpus-graph-cache]]"
---

# 0805: Fulltext: exact phrase terms, positional inverted postings, query escaping, and character-naming syntax errors

## Context

[ADR-0672](./0672-fulltext-cjk-tokenization-and-strict-query-syntax.md) removed
silent flat-OR fallbacks from the fulltext query parser by rejecting every
Lucene construct the engine did not implement, including any literal (quoted or
escaped) term the analyzer splits into more than one token. That prevented
silent wrong answers, but left two practical gaps for callers — especially
agents passing natural-language titles or user text into
`db.index.fulltext.queryNodes`, `db.index.fulltext.queryRelationships`, and
`SEARCH ... FULLTEXT INDEX`:

1. **Multi-word phrase searches fail.** Quoting a multi-word title such as
   `"alpha beta"` or `"GPT-4: overview"`, or escaping a separator inside a term
   such as `GPT-4\:` or `a\ b`, is rejected as an unsupported phrase.
2. **Escaping and error diagnostics for natural-language punctuation are
   incomplete.** Inputs such as `GPT-4: overview` or `what is (attention)?`
   fail on Lucene syntax characters (`:`, `(`, `)`), while several rejections
   (parentheses, range brackets, regular expressions, leading suffix markers)
   did not name the exact offending character or point to the escape path, and
   the reference syntax documentation did not list the full escape vocabulary.

Meanwhile, [ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md) and
[ADR-0781](./0781-fulltext-corpus-graph-cache.md) moved the fulltext corpus to
a cached per-field inverted posting layout (`Posting { doc, tf }`) without
token positions, so exact adjacency could not be evaluated without extending
the posting layout.

## Decision

1. **Exact phrase terms.** A quoted (`"..."`) query word that the query
   analyzer expands into two or more tokens produces a `Phrase` clause
   matching those tokens in order at their exact relative positions within one
   indexed field. A quoted word expanding to one token remains a single `Term`
   clause; one expanding to zero tokens emits no clause while still counting
   as a term for operator placement. Unquoted backslash-escaped words (such as
   `GPT-4\:`, `a\ b`, `a\:b`) disable syntax/operator interpretation on the
   escaped characters while emitting ordinary OR `Term` clauses when the
   analyzer splits them into multiple tokens, matching Lucene's default
   `autoGeneratePhraseQueries = false` used by Neo4j. Phrases compose with
   `property:` prefixes, `^B` boosts, and `AND`/`OR`/`NOT` operators. Every
   token in a phrase counts toward `MAX_QUERY_CLAUSES` (1024), bounding
   per-query posting lookups. Phrase slop (`"alpha beta"~N`) remains a typed
   syntax error naming `` `~` `` rather than being silently ignored or
   reinterpreted as fuzzy edit distance.
2. **Packed positional inverted postings.** Each field's term entry in
   `FieldStats` becomes `TermPostings { postings: Vec<Posting>, positions:
   Vec<u32> }` where `Posting { doc: u32, pos_end: u32 }` remains 8 bytes:
   `pos_end` is the exclusive end offset into `positions`, the previous
   posting's `pos_end` (or `0`) is the start, and `tf = pos_end - pos_start`.
   Single-term, fuzzy, and wildcard scans iterate `postings` only and never
   touch `positions`, keeping their cache density and scan cost unchanged.
   `FieldStats::heap_bytes` includes `positions` capacity so both the
   per-statement fallback memo and graph-cache accounting remain exact.
3. **Stop-word position increments and list-element position gaps.**
   `Analyzer::analyze_positioned` assigns dense positions (`0, 1, 2, ...`) for
   `standard`, `standard-folding`, and `cjk`, and pre-stop-filter positions for
   `english` (Lucene's `PositionIncrementAttribute` contract, so `"cat in the
   hat"` requires `hat` at `pos(cat) + 3` and does not match `"cat hat"`).
   Multi-valued string-list properties separate non-empty elements by a
   100-position gap (`POSITION_INCREMENT_GAP = 100`) so phrases never match
   across distinct array elements (an intentional Lucene safeguard against
   cross-element phrase matches; Neo4j's `StandardAnalyzer` defaults to gap 0).
   Field lengths (`dl`, `total_len`) continue to count emitted tokens only,
   keeping BM25 scores for single-term, fuzzy, and wildcard queries
   bit-identical.
4. **Exact-phrase BM25 scoring and selective intersection.** A phrase clause
   scores each matching field using Lucene's exact-phrase BM25 formula:
   `phrase_idf = Σ idf(t)` over the phrase's terms and `tf = phrase_freq` (the
   count of exact adjacent occurrences in that field), yielding
   `phrase_idf * tf / (tf + k1 * (1 - b + b * dl / avgdl))`. If any phrase
   term is absent from a field's postings, the field is skipped in `O(1)`.
   Otherwise candidate documents intersect from the shortest posting list first
   with monotonic seek cursors, checking `positions` only for documents that
   carry every phrase term; per-document position matching advances per-term
   cursors monotonically in `O(Σ tf_i)` with zero inner-loop allocation. The
   allocation-budget check
   ([ADR-0463](./0463-expression-allocation-budget.md)) charges the shortest
   posting list's length as the tight upper bound on matching documents.
5. **Strict syntax escaping and character-naming error messages.**
   - Every Lucene syntax character (`+`, `-`, `!`, `(`, `)`, `{`, `}`, `[`,
     `]`, `^`, `"`, `~`, `*`, `?`, `:`, `\`, `/`) and whitespace can be escaped
     with `\` or wrapped in `"..."` quotes; the complete escape vocabulary and
     natural-language examples are documented in
     `docs/reference/cypher-syntax.md`.
   - `/` is preserved escaped (`\/`) inside literal words alongside the other
     syntax characters, so escaping a later character in the same word cannot
     mask an unescaped leading `/`.
   - A second unescaped `:` inside a term (e.g. `a:b:c`) is rejected as a
     syntax error naming `` `:` `` rather than silently tokenized.
   - Every scanner and parser syntax error names the exact offending character
     in backticks (e.g. ``unexpected `(` ``, ``a `/` regular-expression term``,
     ``a `~` phrase slop suffix``, ``a `:` field prefix``) and notes the
     escape/quote path where escaping resolves the error.

## Alternatives considered

- **Store `Vec<u32>` inside every `Posting`.** Adds 24 bytes per posting plus
  one heap allocation per `(doc, term)` pair (millions of small allocations on
  large corpora) and bloats single-term scans. Rejected in favour of the flat
  per-term `positions: Vec<u32>` with 8-byte `Posting { doc, pos_end }`.
- **Re-tokenize surviving documents at query time instead of storing
  positions.** Avoids storing `positions` in the corpus, but requires reading
  property values from the graph and re-running the analyzer for every
  candidate document on every phrase query — turning cached graph-corpus reads
  back into property fetches and text analysis. Rejected: 4 bytes per token
  occurrence in the cached corpus is small and keeps phrase scans self-contained
  inside the inverted index.
- **Implement phrase slop (`"a b"~N`) in the same change.** Sloppy phrase
  matching involves minimum-span transposition accounting, duplicate-term
  handling, and sloppy frequency weighting (`1 / (distance + 1)`), which is a
  distinct feature surface. Rejected here: exact adjacent phrases address the
  reported use case cleanly while keeping `"a b"~N` strictly refused.
- **Accept unescaped `:`, `(`, `)` as plain text instead of rejecting them.**
  Silently reinterprets Lucene grouping and field-prefix syntax, reintroducing
  the silent wrong-answer defect [ADR-0672](./0672-fulltext-cjk-tokenization-and-strict-query-syntax.md)
  removed. Rejected: strict syntax with character-naming errors and clear
  escaping/quoting keeps Lucene compatibility and gives callers a mechanical
  recovery path.

## Consequences

- Multi-word phrases (`"alpha beta"`, `title:"alpha beta"^2`, `"GPT-4:
  overview"`, `"what is (attention)?"`) and backslash-escaped queries (`a\ b`,
  `GPT-4\: overview`, `what is \(attention\)\?`) work identically through
  `SEARCH ... FULLTEXT INDEX`, `db.index.fulltext.queryNodes`, and
  `db.index.fulltext.queryRelationships`.
- Corpus memory increases by one `u32` (4 bytes) per indexed token occurrence;
  `Posting` remains 8 bytes and non-phrase scan performance is unchanged.
- Existing syntax errors for `(`, `)`, `[`, `]`, `{`, `}`, `/`, `~`, `^`, and
  `:` now name the exact offending character and escape path, and `a:b:c`
  (a second unescaped `:`) is now rejected instead of silently split.
- No on-disk store format changes: fulltext corpora are built in memory from
  stored properties.

## Later references

- [ADR-0927](./0927-fulltext-grouping-parentheses-and-clause-modifiers.md) adds
  grouping parentheses (`(...)`, `(a OR b)^B`), field groups (`field:(...)`),
  and `+`/`-`/`!` clause modifiers on top of the strict query scanner and
  streaming k-way merge, keeping ranges, regular expressions, phrase slop, and
  malformed/empty groups refused.
- Stop-word gaps can equal the list-element gap: an `english` phrase with 100 removed stop words spans the same 101 positions as two adjacent list elements. Element boundaries are therefore tracked explicitly per field, and a phrase occurrence that spans one is not counted; the gap constant alone no longer separates elements. The cached corpus carries one `(document, position)` pair per non-first, non-empty list element.
- [ADR-0938](./0938-fulltext-position-overflow-is-a-capacity-refusal.md) replaces the panic on a field past `u32::MAX` token positions with a typed capacity refusal (`CapacityKind::FulltextPositions`).
