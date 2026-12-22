---
type: adr
area: engine
claim: d90e74e02eb18b38442b7815619280f5bbd2638b
date: 2026-12-15
deciders: Relate maintainers
name: 0927-fulltext-grouping-parentheses-and-clause-modifiers
status: accepted
tags:
  - dialect
  - errors
  - executor
  - index
  - search
title: "Fulltext: grouping parentheses, field groups, and +/-/! clause modifiers"
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0578-fulltext-fuzzy-and-boost]]"
  - "[[adr/0583-fulltext-accent-folding-and-wildcards]]"
  - "[[adr/0672-fulltext-cjk-tokenization-and-strict-query-syntax]]"
  - "[[adr/0778-fulltext-inverted-corpus-posting-scans]]"
  - "[[adr/0805-fulltext-phrase-terms-and-query-escaping]]"
---

# 0927: Fulltext: grouping parentheses, field groups, and +/-/! clause modifiers

## Context

[ADR-0672](./0672-fulltext-cjk-tokenization-and-strict-query-syntax.md) made the
fulltext query parser fail closed on unimplemented Lucene constructs rather than
silently flattening them into an OR, and
[ADR-0805](./0805-fulltext-phrase-terms-and-query-escaping.md) added exact
quoted phrases and full backslash escaping. Two core Lucene boolean query
constructs remained unsupported and raised syntax errors:

1. **Grouping parentheses and field groups** (`(a OR b) AND c`, `NOT (a OR b)`,
   `(a OR b)^2`, `field:(a OR b)`), leaving callers with no way to override
   Lucene's flat `AND`/`OR` precedence or scope a disjunction to one indexed
   property without repeating the field prefix on every term.
2. **Clause modifiers** (`+term`, `-term`, `!term`, and their group forms
   `+(...)`, `-(...)`, `!(...)`), forcing callers and applications that pass
   standard Lucene required/prohibited query syntax to rewrite or manually
   sanitize queries.

Meanwhile, the fulltext executor ranks every query through one streaming k-way
posting-list merge
([ADR-0778](./0778-fulltext-inverted-corpus-posting-scans.md)) without
per-document token walks or intermediate document-list materialization. Adding
recursive boolean groups must preserve that single-merge selectivity and
bit-identical BM25 addend order.

## Decision

1. **Recursive boolean query tree.** `query::parse` produces a `Group` tree
   (`Group { clauses: Vec<QueryClause>, boost: f64 }`, where each `QueryClause`
   pairs an `Occur::{Must, Should, MustNot}` with either a `Leaf` or a nested
   `Group`). Every `Group` follows Lucene `BooleanQuery` semantics:
   - Any matching `MustNot` child excludes the document from that group.
   - When a group has at least one `Must` child, every `Must` child must match
     and `Should` children act as optional score boosters without filtering.
   - When a group has no `Must` child, at least one `Should` child must match.
   - A pure-negative group (only `MustNot` children) matches nothing.
   - A matching group contributes the sum of its matching `Must` and `Should`
     children's scores in query order, multiplied by `group.boost`; a
     non-matching group contributes nothing to its parent's score.
2. **Grouping parentheses, group boosts, and field groups.**
   - Unescaped `(` and `)` delimit nested boolean groups. An optional `^B`
     boost suffix (attached or whitespace-separated, sharing the numeric boost
     grammar of [ADR-0578](./0578-fulltext-fuzzy-and-boost.md)) scales the
     group's score; a `~` suffix on a group (`(a OR b)~1`) is rejected as a
     syntax error naming `` `~` ``.
   - `field:(...)` (with no whitespace between `:` and `(`) distributes `field`
     as the default property for unqualified leaves inside the group; an inner
     `other:term`, `other:(...)`, `*:term`, or `*:(...)` overrides the
     inherited field for its subtree.
   - Empty groups (`()`, `(   )`), unclosed `(`, and unmatched `)` are typed
     syntax errors naming the offending delimiter and its escape path.
   - Groups whose terms are all removed by the query analyzer (such as
     stop-word-only groups under `english`) are omitted cleanly, matching
     Lucene's `addClause` null-query rule while still validating syntax and
     group boosts.
3. **`+`, `-`, and `!` clause modifiers.**
   - Leading unescaped `+` (`Must`), `-` (`MustNot`), and `!` (`MustNot`) apply
     to any clause atom: plain terms, quoted phrases, wildcards, fuzzy terms,
     `field:term`, `field:"..."`, `(...)`, and `field:(...)`.
   - Internal `+` and `-` inside words (`GPT-4`, `foo-bar`, `C++`) remain part
     of the term rather than clause modifiers, matching Lucene's `_TERM_CHAR`
     rule.
   - Modifiers compose with `AND`/`OR` exactly as in Lucene's `QueryParser.jj`
     (`a AND -b` and `a AND !b` promote `a` to `Must` and make `b` `MustNot`;
     `-a AND b` keeps `a` `MustNot` and makes `b` `Must`).
   - Doubled modifiers (`++a`, `--a`, `+-a`, `NOT -a`, `NOT NOT a`), dangling
     modifiers (`a +`, `(-)`), and modifiers placed after a field prefix
     (`title:+a`) are rejected as typed syntax errors naming the offending
     character.
4. **DoS and memory bounds.**
   - `MAX_QUERY_CLAUSES` (1024) caps total leaf clause cost (including every
     phrase term) across the entire query tree.
   - `MAX_GROUP_DEPTH` (64) caps parenthesis nesting depth, preventing stack
     overflow in both recursive parsing and evaluation.
   - Total opened parenthesized groups across one query are capped at
     `MAX_QUERY_CLAUSES` (1024), preventing group-tree amplification from
     deeply wrapped terms or repeated stop-word-only groups.
5. **Single k-way posting-list merge evaluation.** Every leaf in the `Group`
   tree receives a flat index in query order and opens its posting-list cursors
   into the existing k-way merge (`merge.rs`), still charging cursor table
   growth against [ADR-0463](./0463-expression-allocation-budget.md). Because
   no Lucene `BooleanQuery` tree can match a document that matches zero of its
   leaves, the k-way merge visits only documents appearing in at least one
   leaf's postings, folds per-leaf scores in query/field/alternative order into
   a fixed scratch array bounded by `MAX_QUERY_CLAUSES`, evaluates the compiled
   `EvalGroup` tree with zero per-document allocation, and clears only the
   touched leaf slots before advancing.
6. **Refused constructs remain fail-closed.** Ranges (`[a TO b]`, `{a TO b}`),
   regular expressions (`/re/`), and phrase slop (`"a b"~N`) remain strictly
   rejected with their character-naming syntax errors.

## Alternatives considered

- **Evaluate nested groups by materializing intermediate `Vec<u32>` document
  sets per group.** Duplicates the retired pre-merge materialization path,
  allocates proportional to posting-list lengths on every group node, and
  diverges from the single streaming k-way merge. Rejected in favour of
  evaluating the compiled `EvalGroup` tree directly inside the single k-way
  merge with zero per-document allocation.
- **Flatten groups to Disjunctive Normal Form (DNF) at parse time.** Boolean
  expressions such as `(a1 OR b1) AND (a2 OR b2) AND ...` suffer exponential
  blowup in DNF, breaking `MAX_QUERY_CLAUSES` and changing BM25 score
  aggregation when terms repeat across branches. Rejected: evaluating the
  parsed `Group` tree directly is linear in tree size and preserves exact
  Lucene group-boost and BM25 semantics.
- **Implement ranges (`[a TO b]`, `{a TO b}`) and regex (`/re/`) in the same
  change.** Range queries over term dictionaries and regex-automaton expansion
  have distinct indexing, constant-score, and resource-cap contracts. Rejected
  here so grouping and clause modifiers land cleanly while unimplemented
  constructs stay strictly refused.

## Consequences

- Grouping parentheses (`(a OR b) AND c`, `NOT (a OR b)`, `(a OR b)^2`),
  field groups (`field:(a OR b)`), and `+`/`-`/`!` clause modifiers work
  identically through `SEARCH ... FULLTEXT INDEX`,
  `db.index.fulltext.queryNodes`, and `db.index.fulltext.queryRelationships`.
- Existing flat queries keep identical parsing, posting-list selectivity, and
  bit-identical BM25 scores.
- Ranges (`[a TO b]`, `{a TO b}`), regular expressions (`/re/`), phrase slop
  (`"a b"~N`), empty groups (`()`), unbalanced parentheses, overly nested
  groups (`> 64`), and misplaced/doubled modifiers remain typed syntax errors.
- No on-disk store or cached corpus layout changes are required.
