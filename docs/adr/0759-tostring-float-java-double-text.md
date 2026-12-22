---
type: adr
area: cypher
claim: 83acbb56e591677291ed1a2aff8aa499a594b72e
name: 0759-tostring-float-java-double-text
status: accepted
tags:
  - functions
  - values
title: toString() of a float renders the Java Double.toString form
REFERENCES:
  - "[[adr/0743-one-typed-value-decoder]]"
---

# ADR-0759: toString() of a float renders the Java Double.toString form

## Context

[ADR-0743](./0743-one-typed-value-decoder.md) item 5 names `float_text`
(`relate-model/src/value/float_text.rs`) the engine's one float-text
vocabulary: `NaN`/`Infinity`/`-Infinity`, otherwise Rust's shortest
round-tripping decimal with a `.0` kept on an integral value — never
scientific notation. Every text form of a float reads it: the `Value`
display and literal forms, the Query API v2 `Float` encoding, EWKT point
text and the tagged JSON codec.

`toString()` reads it too, through the display form, and there it
disagrees with Neo4j. Neo4j's `toString(float)` is Java's
`Double.toString`: plain decimal only for `10^-3 <= |d| < 10^7`, the
computerized scientific form outside that range —
`toString(1.0E10)` is `"1.0E10"`, `toString(1.0E-4)` is `"1.0E-4"`,
`toString(12345678.5)` is `"1.23456785E7"`, where Relate answers
`"10000000000.0"`, `"0.0001"` and `"12345678.5"`. The coordinates of
`toString(point(...))` carry the same difference
(`point({x: 1.0E10, y: 3.0, crs: 'cartesian'})`). Inside the plain range
the two forms already agree (`1000000.0`, `0.001`, `3.25`).

## Decision

1. **A second renderer, `java_double_text`, lives beside `float_text`
   in `float_text.rs`** — the one vocabulary home, so the non-finite
   spellings stay one table. Its stated reason for existing beside
   `float_text` is the parity contract below, which only `toString()`
   carries. The rule is Java's `Double.toString` (JDK 19+):
   - non-finite: the same three spellings `float_text` writes;
   - `0.0` → `"0.0"`, `-0.0` → `"-0.0"`;
   - `10^-3 <= |d| < 10^7`: plain decimal, exactly `float_text`'s form;
   - otherwise `d.dddEn`: one digit before the point, at least one
     after, the sign on the mantissa, no `+` and no zero padding on the
     exponent (`1.0E10`, `1.0E-4`, `-1.23456785E7`);
   - digits are the shortest that round-trip; when the shortest is a
     single digit, the closest two-digit decimal that still round-trips
     is taken instead, as Java does (`Double.MIN_VALUE` →
     `"4.9E-324"`).
2. **`toString()` reads it for a FLOAT and for a POINT's coordinates.**
   The builtin's scalar routing gives FLOAT and POINT their own arms;
   the point text keeps its one shape (`point({x: …, y: …, crs: …})`)
   with the coordinate renderer as a parameter, so the display form and
   `toString()` share the shape and differ only in coordinate text.
   `toStringOrNull()` and `toStringList()` elements follow, being the
   same scalar policy.
3. **Every other float text form keeps `float_text` unchanged**: the
   `Value` display and literal forms (bare `RETURN 1.0E10`, string
   concatenation, a float nested in a `toString()`ed container), the
   Query API v2 `Float` encoding, EWKT, the tagged JSON codec. The
   finding pins `toString()` of a float and of a point; widening the
   Java form to those surfaces is a separate decision, made against its
   own evidence.

## Alternatives considered

- **Switch `float_text` itself to the Java form.** Rejected: it changes
  every wire encoding and display surface at once — the Query API
  `Float` strings, EWKT, the CLI's displayed values — on evidence that
  covers `toString()` only.
- **Render the Java form in the executor.** Rejected: a second float
  vocabulary home outside `float_text.rs` is the drift the one-module
  rule exists to stop; the non-finite spellings would need a second
  copy or a cross-reference.
- **Shortest digits without the two-digit rule.** Rejected: it differs
  from Java on subnormals whose shortest form is one digit
  (`5.0E-324` against Java's `4.9E-324`); the rule is a few lines and
  makes the renderer Java's exactly.

## Consequences

- `toString(1.0E10)` is `"1.0E10"`, `toString(1.0E-4)` is `"1.0E-4"`,
  `toString(12345678.5)` is `"1.23456785E7"`,
  `toString(point({x: 1.0E10, y: 3.0}))` is
  `"point({x: 1.0E10, y: 3.0, crs: 'cartesian'})"`; values inside the
  plain range render as before.
- A `toString()`ed float outside the plain range no longer reads as the
  bare value's display text; a query comparing the two strings for such
  a value sees them differ.
- [ADR-0743](./0743-one-typed-value-decoder.md) item 5's "never
  scientific notation" stays true of `float_text` and every surface
  reading it; its Later references note points here.

## Later references

[ADR-0936](./0936-string-interpolation-java-double-text.md) brings string
interpolation (`s"{…}"`) onto the same scalar renderer, so an
interpolated float or point reads the Java form too.
