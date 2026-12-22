---
type: adr
area: cypher
claim: f9de9f9264388b2fe867cf750c007e11e19321fb
date: 2026-12-05
deciders: Relate maintainers
name: 0790-duration-overflow-names-its-lanes-and-integer-scaling-is-exact
status: accepted
tags:
  - conformance
  - dialect
  - semantics
title: Duration overflows name what failed and report as ArgumentError; an integer factor scales exactly
REFERENCES:
  - "[[adr/0779-number-literal-chain-regroup]]"
  - "[[adr/0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere]]"
---

# ADR-0790: Duration overflows name what failed and report as ArgumentError; an integer factor scales exactly

## Context

[ADR-0788](./0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere.md)
recorded two residuals against the reference engine: the duration
constructor's own overflow answered the generic `temporal value out of
range`, and an integer factor scaled as a `double` where the reference
multiplies on the `long` path. It also adopted a multiply/divide overflow
sentence for float factors and divisors that the 2026.10.1 reference
printed. The reference's 2026.11 release — the target — reports a
different, smaller vocabulary, probed over about 700 constructor,
scaling and arithmetic shapes and read against its duration code. Every
failure is an `InvalidArgumentException`, an `ArgumentError` under
22N28 — Relate reported the type error class:

| Failure | Reference text |
| --- | --- |
| The four lanes cannot be stored (average length past `long`, a lane term past `long`) | `Invalid value for duration, will cause overflow. Value was months=<m>, days=<d>, seconds=<s>, nanos=<n>` |
| A lane cast of a `double` past `long` or NaN — float map fields, a fractional numeral, `duration * float`, every `duration / n` | `Invalid value for duration, will cause overflow. Value was <d>` naming the double as Java renders it (`NaN`, `Infinity`, `-Infinity`, `1.0E20`) |
| The integer map builder's lane sum past `long` | `… Value was years=<y>, months=<m>` / `weeks=<w>, days=<d>` / `hours=<h>, minutes=<m>, seconds=<s>` / `milliseconds=<ms>, microseconds=<us>, nanoseconds=<ns>` |
| The numeral spelling (`P…`) | per path: `Value was <numeral>` for a numeral past `long`, `years=<y>`, `years=<y>, months=<m>`, `weeks=<w>`, `weeks=<w>, days=<d>`, `hours=<h>`, the six-field `months=…, days=…, hours=…, minutes=…, seconds=…, nanos=…` for the time lanes, then the four-lane constructor guard with the leading sign applied |
| `duration ± duration` lane past `long` | `Can not add\|subtract duration <a> and <b> without causing overflow.` |
| `duration * integer` lane past `long` | `Can not multiply duration <d> with Long(<n>) without causing overflow.` |

The constructor guard evaluates the day term, the month term and their
sum each in a `long`, so a month term past `long` fails even when a
negative day term would bring the total back. The `double` lanes are cast
months first, so a zero lane times infinity (NaN) fails before a later
infinite lane. An integer factor multiplies each stored lane (months,
days, seconds and the sub-second count) with an exact `long` multiply and
then constructs; division always takes a `double`, an integer zero
divisor being the division by zero.

## Decision

1. **One class.** Every rejection above is an `ArgumentError` under
   22N28: a typed overflow fault of the run-time argument rejection
   (`NumberOutOfRange`), not the type family. The NaN-lane rejection of
   [ADR-0779](./0779-number-literal-chain-regroup.md) moves with it, its
   text unchanged.
2. **One assembly names the lanes.** Every checked duration producer
   assembles through one seam that takes the four lanes as the producer
   holds them; a value past the stored bound is the first sentence.
   Producers that hold only the stored triple (the pattern parser, avg,
   between) name the normalized split of their total. The guard checks
   each average-length term on its own.
3. **A lane double is named.** A NaN or out-of-range lane double is the
   second sentence, naming the double as Java renders it. This replaces
   [ADR-0788](./0788-duration-scaling-divides-lanes-and-arithmetic-typed-everywhere.md)'s
   `Can not multiply|divide … Double(…)` text for a float factor or a
   divisor; the integer-factor sentence stays. A float map is built from
   the reference's `double` lanes (`years * 12 + months`, `hours * 3600 +
   minutes * 60 + seconds`, …) through the one approximate cascade, so
   its fractions fold the way the reference's do
   (`duration({seconds: 2.3})` is `PT2.299999999S`).
4. **The integer map and the numeral spelling follow the reference's
   integer path.** Lane sums are exact; a lane past `long` names its own
   fields (third and fourth rows), where earlier releases wrapped.
5. **Addition and subtraction combine lane by lane.** Months, days and
   seconds each combine in a `long`; a lane past it is the add/subtract
   sentence naming both operands as written (the subtracted operand is
   not negated first). The combined lanes then go through the one
   assembly.
6. **An integer factor scales each lane exactly,** a lane past `long`
   being the multiply sentence with `Long(<n>)`; the products are the
   constructor's lanes.

## Consequences

- `duration({months: 9200000000000000000})`, `duration('P1D') * 1e17` and
  `duration('P106751991167300D') + duration('P1D')` answer the
  constructor sentence; `duration('P1M') * (1.0 / 0.0)` and
  `duration('P1M') / 0.0` answer `Value was Infinity`;
  `duration('PT0.000000001S') * 9007199254740993` keeps its last
  nanosecond.
- A duration string literal that overflows is no longer rejected at
  compile time: the reference constructs it per row, so the overflow is
  the run-time `ArgumentError` and a statement that never evaluates it
  never fails (other literal faults stay compile-time syntax errors).
- `duration('P1D') / 0.0` is a zero lane over a float zero: NaN, rejected
  — consistent with the reference, as is `duration('PT0S') * 1.0E308 *
  10`.
- Residuals this decision does not touch: the datetime-style spelling
  (`P0001-02-03T…`) and the duration-pattern parser name the normalized
  four-lane split; a numeral past `i128` and a signed oversized numeral
  render without their sign; the leading-sign wrap of `i64::MIN` follows
  Java's wrapping product.
