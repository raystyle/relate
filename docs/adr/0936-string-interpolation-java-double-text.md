---
type: adr
area: cypher
claim: f81986a305de2b9d7cba2452cca7d2c88bc25c64
date: 2026-12-16
deciders: the maintainers
name: 0936-string-interpolation-java-double-text
status: accepted
tags:
  - functions
  - values
title: String interpolation renders a float as toString() does
REFERENCES:
  - "[[adr/0759-tostring-float-java-double-text]]"
  - "[[adr/0743-one-typed-value-decoder]]"
---

# ADR-0936: String interpolation renders a float as toString() does

## Context

[ADR-0759](./0759-tostring-float-java-double-text.md) gave `toString()`
of a float, and of a point's coordinates, Java's `Double.toString` form
(`1.0E7`, `1.0E-5`). The interpolated string literal `s"{…}"` lowers to
the internal `string.interp` builtin, which rendered each part through
the display form (`float_text`), so `s"{1.0E7}"` answered `"10000000.0"`
and `s"{point({x: 1.0, y: 1.0E20})}"` carried `100000000000000000000.0`.
Neo4j interpolates a float exactly as `toString()` does. The two
spellings reached the same accepted-scalar renderer only for the
non-float, non-point scalars.

## Decision

1. **`toString()`, `toStringOrNull()`, `toStringList()` elements and
   `string.interp` parts share one classification**,
   `classify_value_text`, the one exhaustive match over `Value`. It
   returns a `ValueText`: a scalar with its text (a STRING passes
   through shared, a FLOAT renders through `java_double_text`, a POINT
   through `point_to_string_text`, every other accepted scalar through
   the display form), or one of `Container`, `Null`, `Bytes`. Each
   caller matches all four outcomes by name: `toString()` renders a
   container in display form, answers NULL for NULL and rejects BYTES;
   interpolation nulls on NULL and rejects a container and BYTES.
2. **Every other float text form keeps `float_text` unchanged**, as
   ADR-0759 item 3 states: the `Value` display and literal forms, string
   concatenation with `+`, a float nested in a container, the Query API
   v2 `Float` encoding, EWKT and the tagged JSON codec.

## Consequences

- `s"{1.0E7}"` is `"1.0E7"`, `s"{1.0E-5}"` is `"1.0E-5"`,
  `s"{point({x: 1.0, y: 1.0E20})}"` is
  `"point({x: 1.0, y: 1.0E20, crs: 'cartesian'})"`; values inside
  `10^-3 <= |d| < 10^7` render as before (`s"{9999999.0}"`).
- An interpolated float and the same float concatenated with `+` differ
  outside the plain range, as `toString()` and `+` already do.
