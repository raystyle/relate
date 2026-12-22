---
type: adr
area: surface
claim: b5196294892eeedc1608edede9e25e358929bc54
name: 0325-bolt-temporal-results-as-packstream-structs
status: proposed
tags:
  - bolt
  - values
title: Bolt temporal results encode as PackStream temporal structures
REFERENCES:
  - "[[adr/0021-opencypher-temporal-values]]"
  - "[[adr/0057-embedded-c-abi-and-bolt]]"
  - "[[adr/0177-bolt-parameter-conversion]]"
  - "[[adr/0272-bolt-path-struct]]"
  - "[[adr/0303-bolt-version-negotiation-from-client-proposals]]"
  - "[[adr/0326-bolt-point-results-as-packstream-structs]]"
  - "[[adr/0329-bolt-patch-bolt-utc]]"
SUPERSEDES:
  - "[[adr/0177-bolt-parameter-conversion]]"
  - "[[adr/0272-bolt-path-struct]]"
---

# ADR-0325: Bolt temporal results encode as PackStream temporal structures

## Context

The Bolt server speaks Bolt 4.4 only ([ADR-0057](./0057-embedded-c-abi-and-bolt.md), [ADR-0303](./0303-bolt-version-negotiation-from-client-proposals.md)). [ADR-0272](./0272-bolt-path-struct.md) made
Path a PackStream structure but kept "Temporal arms remain string
encodings", and [ADR-0177](./0177-bolt-parameter-conversion.md) item 7 kept that for results while it taught the
parameter direction to decode the seven temporal structures. So a driver
that sends `date('2024-01-02')` as a parameter gets the string
`"2024-01-02"` back.

The Bolt compatibility probes against Neo4j 2026.09.0 at Bolt 4.4 show the
gap (LABS-323). Neo4j answers every temporal value as a structure: F-51
`date('2024-01-02')` is `0x44(19724)`, F-52 a time is `0x54`, F-53 a
localtime `0x74`, F-54 an offset datetime `0x46`, F-55 a zoned datetime
`0x66`, F-56 a localdatetime `0x64` and F-58 a duration `0x45`. CypherLite
sends strings. The one-time neo4rs 0.9.0-rc.10 driver probe shows the
consequence: neo4rs yields `BoltType::String` instead of the temporal
type (D-09..D-15), and a typed `row.get` of time, zoned datetime and
duration fails with `DeserializationError InvalidType`. The parameter
echoes D-26..D-32 decode correctly and come back as strings for the
same reason.

The engine's `Temporal` ([ADR-0021](./0021-opencypher-temporal-values.md)) has `Date`, `CivilDate` (out-of-range
proleptic dates), `LocalTime`, `Time`, `LocalDateTime`, `CivilDateTime`,
`DateTime { utc, offset, zone }` and `Duration { months, days, nanos }`.
[ADR-0177](./0177-bolt-parameter-conversion.md)'s decoders already define the wire layout of every structure, so
the encoding is their inverse.

## Decision

Without the `utc` patch ([ADR-0329](./0329-bolt-patch-bolt-utc.md)), `Value::Temporal` results encode as the
Bolt 4.4 PackStream structures, at any nesting depth, never as strings:

| Engine value | Tag | Fields |
| --- | --- | --- |
| `Date` | `0x44` Date | `[days]`: days since 1970-01-01 |
| `CivilDate { year, month, day }` | `0x44` Date | `[days]`, computed exactly in the proleptic Gregorian calendar |
| `Time { time, offset }` | `0x54` Time | `[nanoseconds since midnight of the local time, offset seconds]` |
| `LocalTime` | `0x74` LocalTime | `[nanoseconds since midnight]` |
| `LocalDateTime` / `CivilDateTime` | `0x64` LocalDateTime | `[epoch seconds of the wall clock read as UTC, nanoseconds]` |
| `DateTime` with an offset only | `0x46` DateTime | `[UTC epoch seconds + offset, nanoseconds, offset seconds]` |
| `DateTime` with an IANA region | `0x66` DateTimeZoneId | `[UTC epoch seconds + offset, nanoseconds, zone id]` |
| `Duration { months, days, nanos }` | `0x45` Duration | `[months, days, nanos div_euclid 10^9, nanos rem_euclid 10^9]` |

1. **Offset or region.** A `DateTime` is a region datetime when its zone
   names an IANA region; every other zone (none, `Z`, a numeric offset,
   any other spelling) is offset only. The engine helper
   `cypherlite_core::temporal::zone_region` makes the call on the same
   `zone_kind` classification the ISO formatter uses, so the Bolt surface
   compares no strings.
2. **Exact inverses.** The fields are exactly what [ADR-0177](./0177-bolt-parameter-conversion.md)'s decoders
   read, so a temporal parameter echoes back as the same structure.
   Examples: `date('2024-01-02')` is `0x44(19724)`,
   `time('03:04:05.123456789+01:00')` is `0x54(11045123456789, 3600)`,
   `datetime('2024-01-02T03:04:05.123456789+01:00')` is
   `0x46(1704164645, 123456789, 3600)`,
   `datetime('2024-01-02T03:04:05[Europe/Stockholm]')` is
   `0x66(1704164645, 0, "Europe/Stockholm")`, and
   `duration('P1Y2M3DT4H5M6.5S')` is `0x45(14, 3, 14706, 500000000)`.
3. **Civil days.** `CivilDate` and `CivilDateTime` reuse the engine's one
   days-from-civil count, `cypherlite_core::temporal::civil_epoch_days`
   (the count civil-date arithmetic already used).
4. **Range.** A component that does not fit a PackStream Int (i64), for
   example a duration whose seconds exceed i64, fails the encode with an
   error naming the structure. It never falls back to a string or a
   clamped value.
5. Vector and UUID results are unchanged: they stay strings ([ADR-0272](./0272-bolt-path-struct.md)).
 Point results are [ADR-0326](./0326-bolt-point-results-as-packstream-structs.md).

## Alternatives considered

- **Keep strings ([ADR-0272](./0272-bolt-path-struct.md), [ADR-0177](./0177-bolt-parameter-conversion.md) item 7).** No change for clients that
  parse strings. Rejected: every driver that hydrates temporal types gets
  a string. neo4rs then fails typed reads, and a parameter does not round
  trip as its own type. This is the divergence the probes found.
- **Encode a region datetime as `0x46` with its resolved offset.** One
  structure fewer. Rejected: the zone id is lost, and Neo4j sends `0x66`,
  so a driver could not rebuild the zoned value.
- **Classify the zone by looking for a `/` in the Bolt surface.** Simple.
  Rejected: it re-splits a fact the engine already owns (`zone_kind`) and
  is the string sniffing the code-shape rules forbid.
- **Clamp or stringify an out-of-range component.** Never fails a PULL.
  Rejected: a silently wrong value is worse than a loud failure, and the
  engine produces such values only at its range edges.

## Consequences

- Drivers hydrate temporal results as their native types
  (`neo4j.time.*` in Python, `BoltType::Date` and friends in neo4rs).
  Clients that parsed the old strings must read the native type instead.
- `docs/api/bolt/spec.md`'s result structure table lists the seven
  temporal structures, and the parameter section's "results stay strings"
  sentence is gone.
- [ADR-0272](./0272-bolt-path-struct.md)'s "Temporal arms remain string encodings" and [ADR-0177](./0177-bolt-parameter-conversion.md) item 7
  are superseded for temporals; both get a Later references note.
- The compat script `tests/compat/scripts/values/temporal-structs.bolt`
  and unit tests in `value_structs_tests.rs` pin every row above.

## Later references

- **2026-12-03 — a `UTC`/`GMT`-prefixed zone id is a region id on the wire
 .** Decision 1's region set — "every other zone … is offset
  only" — was written under the engine's old rendering, which dropped the
  `UTC` family's zone id from the ISO form; the reference engine's own
  writer does not drop it. `ZoneId.of("UTC")` (and `GMT`,
  `UTC+03:00`, …) is a zone *region* with fixed rules there, never a
  `ZoneOffset`, so Neo4j encodes such a value as DateTimeZoneId `0x66`
  with tz id `"UTC"` and renders `datetime('2024-02-29T10:15[UTC]')` as
  `2024-02-29T10:15:00Z[UTC]` (live Neo4j). `zone_region` — the one
  classifier this ADR names — now answers `Some` for that family: the id
  brackets in the ISO rendering, keys the `=` zone identity (a `[UTC]`
  value never equals the `Z` it prints beside, and orders after it) and
  travels as `0x66`'s `tz_id`; the decoder resolves the family's constant
  offset, so a `tz_id` of `"UTC"` or `"GMT+03:00"` round-trips. A
  mixed-case spelling canonicalizes to the reference engine's
  `ZoneId.ofOffset` form (`utc` keeps `UTC`, `gmt+3` keeps
  `GMT+03:00`), so the id that renders and travels is the id a peer
  decodes; the bare written spellings (`Z`, a numeric offset) stay
  non-ids on the wire, as ADR-0177 item 4 records. This is
  the rejected "encode a region datetime as `0x46`" alternative's
  reasoning applied to the family: the id would be lost exactly where the
  reference engine sends it. The database's single-word names (`Iran`)
  stay offset-only on the wire, as decision 1 already records.

## Later references

- [ADR-0856](./0856-tz-database-single-word-names-are-named-zones.md)
  makes the tz database's single-word names (`Iran`, `Japan`, `CET`)
  named zones: they bracket their id, travel as DateTimeZoneId and key
  the zone identity, so decision 1's offset-only statement for that set
  and the 2026-12-03 note's closing sentence no longer hold.

