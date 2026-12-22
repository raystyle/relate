---
type: adr
claim: 25e37d80a19ff6566c54565a038dfd389be5df7c
area: surface
date: 2026-12-21
deciders: Relate maintainers
name: 1002-names-and-values-are-stored-as-written-every-output-mode-renders-unsafe-characters-escaped
status: proposed
tags:
  - security
  - output
title: Names and values are stored as written; every output mode renders unsafe characters escaped
REFERENCES:
  - "[[adr/0182-unicode-identifiers]]"
  - "[[adr/0619-source-level-unicode-escapes]]"
  - "[[adr/0477-safe-mode]]"
---

# 1002: Names and values are stored as written; every output mode renders unsafe characters escaped

## Context

A label, relationship type, property key or string value can hold any
Unicode scalar, including ESC, CR, NUL, bidirectional overrides (U+202E),
zero-width marks (U+200B) and text that is not in a normalised form. Three
questions are open: what a name may contain, whether names are normalised,
and what each output mode does with the unsafe characters. Measured on the
current CLI with a hostile store (labels, types, keys and values holding
each character):

| Output | ESC, BEL, CR | Bidi override, zero-width |
| --- | --- | --- |
| table, markdown | escaped `\u{1B}` | escaped `\u{202E}` |
| CSV | escaped (LF and CR stay raw, quoted) | escaped |
| `cypher` mode | escaped `\uXXXX` | escaped |
| JSON, JSONL, envelope, TOON | escaped by the JSON encoder | **raw bytes** |
| recording names (labels, types, keys) | **raw** | **raw** |
| stderr, error text, `relate info` | stripped | stripped |

Names are not normalised: `café` written precomposed and as `e` plus U+0301
are two labels and two property keys, and `a`+U+200B+`b` is a third label
that prints like `ab` wherever zero-width marks are raw. `NUL` is accepted
in names and values. The unsafe-character policy itself is one function
(`is_unsafe_output_char`: Cc controls and Cf format characters); the gaps
are modes that do not apply it.

The reader of machine output is increasingly a model: piped output defaults
to TOON in agent mode, so a raw bidi override or zero-width mark lets a
stored name look like another name to the reader that is least able to tell.

## Decision

1. **Storage is exact.** Names and values are stored as written, with no
   normalisation and no rejection of any Unicode scalar except what the
   lexer already refuses in unquoted identifiers (ADR-0182). Two spellings
   that differ in bytes are two names, as Neo4j treats them.
   Normalisation happens only where the user asks for it (`normalize()`).
2. **Rendering is the boundary.** The rule is: *a character that
   `is_unsafe_output_char` marks is never written raw by a mode whose
   reader can be a person or a model.* Escape, never refuse, so no store is
   unprintable and every name stays distinguishable.
3. **Per mode:**
   - Human and text modes (table, markdown, CSV, `cypher`, recordings,
     stderr): escaped with the one shared escape table. Recording names
     join the rule; today they are the exception.
   - JSON-family modes (JSON, JSONL, envelope, TOON): the encoder's own
     escapes already cover controls; U+0080 to U+009F, bidi controls,
     zero-width and other Cf characters are escaped as `\uXXXX` too. JSON
     stays byte-exact for round-trips, because `\uXXXX` decodes to the same
     string.
   - Diagnostics (stderr, errors, `info`): stripped today. Stripping hides
     that a name differs; the decision is to escape there as well, with
     whitespace controls still folded to a space for one-line messages.
4. **Lookalikes are visible, not rejected.** A mixed-script or confusable
   name is not refused. A later option (a `names` check in `relate info` or
   a notification on creation) may flag them; this ADR does not add it.
5. **Reversibility.** Every escape is `\u{HEX}` or `\uXXXX`, never lossy.
   An unquoted backslash in a value is doubled in the text modes so an
   escape cannot be forged by a stored literal `\u{1B}`.

## Options considered

- **A. Escape everywhere (recommended).** Above. Cost: JSON consumers that
  compared raw bytes of Cf characters see `\u200b`; a conforming JSON
  parser returns the same string, so no data changes.
- **B. Leave JSON raw (today).** Keeps output shortest. Leaves the
  lookalike path open for agent mode. Rejected.
- **C. Normalise names to NFC on write.** Removes one class of lookalike,
  but changes stored identity, breaks Neo4j parity for imported data and
  makes `MATCH` on an NFD name fail. Rejected; offered only as an opt-in
  open option if a user asks.
- **D. Refuse unsafe characters in names.** Makes some stores unopenable
  and breaks round-trips with Neo4j. Rejected.

## Consequences

- **Not breaking for parsers; visible in raw bytes.** JSON output changes
  only for characters that were raw before. Shape, keys and types are
  unchanged. Documented under the output spec.
- Recording output changes for names holding controls, which renders them
  as `\u{HEX}` inside the backticked name.
- Tests: one table-driven test per mode over a fixed hostile string list
  (ESC, CR, NUL, U+0085, U+202E, U+200B, U+2066, a lone NFD sequence), and
  a test that every mode's output contains none of the unsafe characters.
  A new output mode ships with its row.
- The label listing that shows a NUL as literal `\u0000` text is fixed by
  the same escape table: one spelling, no conflation with a literal.
- A later ADR may add normalisation or confusable detection as options; the
  storage rule here does not block either.
