---
type: adr
area: cypher
claim: 26c8741b1f33a1354410a1cd48af097917f62c75
name: 0943-java-regex-unicode-flags-and-syntax
status: accepted
tags:
  - dialect
  - executor
  - functions
title: Java regex ASCII-default Unicode semantics with (?u)/(?U), and the remaining Java syntax, via dialect translation
REFERENCES:
  - "[[adr/0763-java-regex-lookaround-backrefs]]"
---

# ADR-0943: Java regex ASCII-default Unicode semantics with (?u)/(?U), and the remaining Java syntax, via dialect translation

## Context

`=~` and `string.regexReplace` document the Java regular-expression
dialect and compile through one dialect walk feeding two engines
([ADR-0763](./0763-java-regex-lookaround-backrefs.md)): the `regex`
crate's automata, and `fancy-regex` for the constructs the automata
cannot express. Two gaps remained against `java.util.regex.Pattern`.

**Unicode semantics, silent wrong answers.** With no flags Java is
ASCII-first: `(?i)` folds ASCII letters only, and `\w \d \s \b`, the
POSIX names (`\p{Alpha}`, `\p{Lower}`, …) are ASCII sets. `(?u)` turns
on Unicode case folding; `(?U)` turns on Unicode character classes (and
implies `(?u)`). The engines read `u` as their own Unicode mode and `U`
as swapped greediness, and are Unicode everywhere by default. So
`'Å' =~ '(?i)å'`, `'é' =~ '\p{Alpha}'` and `'é' =~ '\p{Lower}'` were true
here and false in the reference; `'å' =~ '(?U)\w'` was false here and
true there; `'aéb' =~ '.*a\b.*'` was false here and true there — the
walk left `\b` Unicode on the mistaken premise that Java's is.

**Java syntax refused.** Atomic groups `(?>…)`, `\h \H \v \V`, `\X`,
`\Z`, `\G`, octal `\0nnn`, control `\cX`, `(?x)` comments, block
properties `\p{InGreek}` / `\p{blk=…}`, and the `\p{java…}` classes
were `invalid regular expression` here, or worse, read under another
meaning (`fancy-regex` reads `\h` as a hex digit, and its `\Z` ignores
any number of trailing newlines).

## Decision

1. **Java's inline flags are the walk's own.** The walk tracks `i`,
   `u`, `U`, `x` and `s` through bare settings and scoped groups, each
   group's `)` restoring the enclosing state as Java does. `u`, `U` and
   `x` never reach an engine: a flag group is re-spelled with the
   engine letters Java shares (`m`, `s`, …) and an explicit engine `i`
   that is on only where Java folds by Unicode rules (`i` with `u`).
   Java's ASCII-only folding is the rewrite's: a literal ASCII letter
   becomes its two-case class, a class member or range gains its ASCII
   folds, an escape naming a letter folds like the letter, and a
   backreference takes a case-insensitive group of its own.
2. **The sets follow `U`.** Without `U` the class escapes are their
   ASCII sets and `\b`/`\B` the ASCII word boundary (the automata
   engine's ASCII boundary, or lookaround on the backtracking engine,
   which refuses inline ASCII mode); with `U` they pass through as the
   engines' Unicode ones. `\p{…}` names resolve in Java's own order —
   `name=value` (script, block, category), `In` (block), `Is` (Unicode
   property, then category or ASCII POSIX, then script), and bare names
   (Unicode POSIX under `U`, else categories, ASCII POSIX, `L1`, `LD`,
   `all`, `java…`) — with the case properties widening under `(?i)` as
   in the JDK 21 reference. Each resolution is spelled as one class
   atom so it splices the same way inside a character class. Blocks are
   code-point ranges from Java's own block table (the engines carry no
   block property). A name Java does not know is a typed rejection.
3. **The remaining syntax is translated or routed.** `\h \H \v \V`
   become Java's sets (`\v` in a range end is VT, as in Java); `\0nnn`,
   `\cX` and `\e` become the character's hex escape; `(?x)` whitespace
   and `#` comments are stripped by the walk itself, inside character
   classes too (Java's reading, where the engines disagree with it and
   with each other). `\Z` becomes a lookahead for the end or a single
   final line terminator, `\X` an atomic grapheme-cluster alternation
   over the engines' grapheme-break properties, and `(?>…)` and `\G`
   pass through — all four route the pattern to the backtracking
   engine, which supports them natively. Java's in-class refusals of
   `\b \B \A \z \Z \G \X`, and its malformed octal and control escapes,
   are typed rejections.
4. **The engine choice stays a pure function of the pattern text.** The
   one per-engine spelling (the ASCII `\b`/`\B`) is collected during the
   single walk and finalized once the walk's engine choice is known.

## Alternatives considered

- **Leave the engines' Unicode defaults and document the gap.**
  Rejected: the differences change answers without an error, the worst
  class of parity gap.
- **Pass `(?-u)` through to the engines for ASCII mode.** Rejected: the
  backtracking engine refuses inline Unicode-mode changes, and the
  automata engine's ASCII mode also changes what a literal non-ASCII
  character means.
- **A grapheme engine or block property in the engines.** Rejected: both
  engines already carry the grapheme-break properties, and a block is a
  contiguous range — translation is exact enough without a new
  dependency.

## Consequences

- `'Å' =~ '(?i)å'`, `'é' =~ '\p{Alpha}'` and `'é' =~ '\p{Lower}'` are
  false; `'Å' =~ '(?iu)å'`, `'å' =~ '(?U)\w'` and `'aéb' =~ '.*a\b.*'`
  are true; every construct in Decision 3 answers as Java does on both
  `=~` and `string.regexReplace`.
- Atomic groups leave [ADR-0763](./0763-java-regex-lookaround-backrefs.md)'s
  list of remaining boundaries; possessive quantifiers and the other
  listed boundaries stay.
- Remaining approximations, each narrow: inside a character class under
  `(?iu)` a class escape or property cannot be spelled case-sensitively,
  so the two non-ASCII letters that fold into ASCII (the long s and the
  Kelvin sign) can match an ASCII set there; the ASCII `\b` does not
  count a non-spacing mark resting on a letter as a word character, as
  Java's does; `\X` follows the engines' Unicode version of the
  grapheme rules, not the JDK's; `\b{g}` and `\N{…}` stay refused.
