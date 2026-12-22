---
type: adr
area: cypher
claim: 3509bc138ffa4e2d991824188f73efcb743d8600
name: 0763-java-regex-lookaround-backrefs
status: accepted
tags:
  - dialect
  - executor
  - functions
title: Java regex lookaround and backreferences via a bounded backtracking engine, \R and \Q..\E via dialect translation
REFERENCES:
  - "[[adr/0463-expression-allocation-budget]]"
  - "[[adr/0943-java-regex-unicode-flags-and-syntax]]"
---

# ADR-0763: Java regex lookaround and backreferences via a bounded backtracking engine, \R and \Q..\E via dialect translation

## Context

`=~` documents the Java regular-expression dialect
(`relate-executor/src/eval/regex_dialect.rs` rewrites the few defaults
where the `regex` crate differs from `java.util.regex`), and
`string.regexReplace` compiles through the same seam. The `regex` crate
is closed by design to constructs that need capture state or
non-regular control: lookaround (`(?=a)a`, `a(?!b)`, `(?<=a)b`,
`(?<!a)b`), backreferences (`(a)\1`, `(?<n>a)\k<n>`, forward
references), and the escapes `\R` (any Unicode linebreak) and
`\Q…\E` (literal quoting). The reference engine accepts all of these:
`'a' =~ '(?=a)a'`, `'aa' =~ '(a)\1'` and `'.*' =~ '\Q.*\E'` are true
there, `'a' =~ '\R'` is false, and each of the five is today
`invalid regular expression` here.

Two of the constructs are finite automata with a different spelling, so
the dialect can translate them. The other two cannot be translated onto
the `regex` crate at all — a backreference needs the captured text at
match time, lookaround needs to restart matching at an arbitrary
position — so accepting them means compiling those patterns on a second
engine.

## Decision

1. **`\R` and `\Q…\E` become dialect translations in the one dialect
   home, applied before either engine compiles.** `\R` becomes Java's
   own alternation `(?:\r\n|[\n\x0B\f\r\x{85}\x{2028}\x{2029}])`
   (the `\r\n` arm first, so a line break pair is one unit and
   preference-order matching keeps `\R\R` on `"\r\n"` true, as it is in
   Java). A `\Q` starts literal quoting of every character up to the
   closing `\E` or the end of the pattern (Java quotes an unterminated
   `\Q` to the end; a nested `\Q` is literal text, not a second
   opening); the span is re-emitted with each ASCII punctuation
   character backslash-escaped and each whitespace character as its hex
   escape, so an inline `(?x)` cannot strip it and an inline `(?i)`
   before the quote still case-folds the span's letters, as it does in
   Java. A quoted span inside a character class is escaped as class
   members (`\]`, `\[`, `\\`, `\^`, `\-`, `\&`), which is the reading
   Java gives `[\Q]\E]`. The three escapes Java rejects inside a class —
   `\R`, a digit backreference, `\k<` — are a typed dialect rejection
   that maps to the existing invalid-regex error, so the second engine
   never accepts a class spelling Java refuses.
2. **A pattern that uses lookaround or a backreference compiles on
   `fancy-regex` 0.20, everything else stays on the `regex` crate.**
   The one dialect walk classifies as it rewrites — outside classes
   and quotes, a `(?=`/`(?!`/`(?<=`/`(?<!` group, a `\` + digit 1–9,
   or a `\k` routes the pattern to the second engine — and the cache
   builds the program with the matching engine. `fancy-regex` is a backtracking VM over the same
   `regex-automata` and `regex-syntax` crates the `regex` crate already
   uses (the dependency tree adds `bit-set`/`bit-vec` only, pure Rust,
   no native build — not an R6-class dependency, recorded here because
   it is a new engine, not because it is heavy), and it supports
   Java's variable-length lookbehind. Patterns without those constructs
   are untouched: same engine, same programs, same answers as before.
3. **Backtracking is bounded, and the bound is a typed refusal.** Java
   backtracks without bound — `^(?:(a+)(?=\1))+$` on a 1000-character
   string runs past a hundred million backtracks there — and an
   embedded engine refuses instead of hanging: every `fancy-regex`
   compile, cached or not, sets `backtrack_limit(1_000_000)` (the
   engine's own default, stated as a policy constant here), whose
   worst-case single attempt is roughly 20–80 ms of release work —
   small enough that the per-match cancellation sample bounds a
   statement's overshoot past its deadline to one negligible attempt,
   while a smaller budget would refuse workaday patterns and a larger
   one would hold a worker past the deadline between samples. Every
   `=~` entry polls the statement's cancel token before each match —
   the general evaluator's view carries the handle, and the
   comparison-only entries (the batch/kernel/predicate-spec sites that
   hold no view) are handed the bare token, so no row loop's own
   cadence waits on observing a cancellation; the store's vectorized
   filter declines `=~` entirely, its row loop having no statement
   context to poll with.
   Exceeding the budget — or the engine's backtracking stack guard —
   raises the authored execution error `regex backtracking limit
   exceeded`, never the invalid-regex error: the pattern is valid.
   A pattern whose fancy build fails under the cached program budget
   is retried at the engines' default limits and only then remembered
   over budget (the default build decides first, so a pattern those
   limits refuse never enters the table); a parse failure is never
   cached.
4. **Both engines serve both modes from the same seam.** The
   `=~` whole-string contract keeps its `^(?:…)$` wrapper on the
   second engine (lookahead at position 0 fails exactly as Java's
   `Pattern.matches` does), and `string.regexReplace` runs the same
   dispatch with the same Java replacement grammar
   ([ADR-0463](./0463-expression-allocation-budget.md)'s pre-charge is
   unchanged) — a backreference or lookaround pattern now compiles and
   matches there too, its captures feeding the one expansion routine.

No new executor operator or fast-path rung is involved: `=~` and
`string.regexReplace` stay general-evaluator expression evaluation, and
the engine choice is made once per pattern at the existing compile
cache.

## Alternatives considered

- **Translate everything onto the `regex` crate.** Rejected: a
  backreference needs the captured text at match time and lookaround
  needs to restart matching at an arbitrary position; the crate is
  closed to both by design, and no finite-automaton translation exists.
- **`pcre2`.** Rejected: a native C dependency in a `relate/*` crate —
  the R6 class this ADR exists to avoid — with a different Unicode and
  match-preference profile to reconcile on top.
- **A hand-rolled backtracking VM.** Rejected: a second regex engine to
  own and harden when `fancy-regex` already delegates every non-fancy
  sub-expression to the same `regex-automata` the `regex` crate uses,
  and is bounded where a naive VM is not.
- **Translate `\R` and `\Q…\E` only, keep rejecting lookaround and
  backreferences.** Rejected: the two rejected constructs are the bulk
  of the parity gap and the motivation for the rest.

## Consequences

- `'a' =~ '(?=a)a'`, `'a' =~ 'a(?!b)'`, `'aa' =~ '(a)\1'` are true;
  `'a' =~ '\R'` is false; `'.*' =~ '\Q.*\E'` is true; the lookbehind,
  named-backreference, forward-reference and variable-lookbehind
  variants follow Java, as do `\R`'s eight linebreaks and
  `string.regexReplace` over any of them.
- The workspace gains `fancy-regex` (+ `bit-set`, `bit-vec`) in
  `relate-executor` only.
- Boundaries that remain, each its own future decision against its own
  evidence: atomic groups (`(?>a)` — Java accepts, both engines
  reject) and possessive quantifiers (`a++` — Java's possessive form,
  where the automata engine has always read it as the nested
  repetition `(a+)+`, a pre-existing reading unchanged here); a
  backreference to a group the pattern never defines (`a\1` — Java
  compiles a never-matching pattern, both engines reject); a
  two-digit backreference past the group count (`(a)\12` — Java reads
  it as `\1` then a literal `2`, the second engine rejects it); a
  quantified lookaround (`(?=a)*a` — Java accepts, the second engine
  rejects). And one replace-iteration boundary the first engine
  already carries: Java's `find()` reports an empty match immediately
  after a previous match (`"ab"` with `a|` replaces to `"RRbR"`),
  while both engines' iterators skip that match — pre-existing on the
  `regex`-crate path, now the same on the second engine.
- The 1 000 000-backtrack bound is a policy constant in the cache, not
  an open-time knob; a workload that legitimately needs more is a new
  finding with its own evidence.

## Later references

- [ADR-0943](./0943-java-regex-unicode-flags-and-syntax.md) accepts
  atomic groups (routed to the second engine), retiring that entry from
  the remaining boundaries above, and corrects the walk's `\b`: Java's
  default word boundary is ASCII, not Unicode-aware. It also brings
  Java's ASCII-default case folding and class semantics with `(?u)` and
  `(?U)`, and the remaining Java escapes and property names.
