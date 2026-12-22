---
type: adr
area: cypher
claim: 8f582e45c1e17e9fe046498ad4cdbe6168360265
date: 2026-12-09
deciders: Relate maintainers
name: 0856-tz-database-single-word-names-are-named-zones
status: accepted
tags:
  - temporal
  - zones
  - bolt
title: The tz database's single-word names are named zones; a spelling that is no zone is a typed error
REFERENCES:
  - "[[adr/0325-bolt-temporal-results-as-packstream-structs]]"
---

# 0856: The tz database's single-word names are named zones; a spelling that is no zone is a typed error

## Context

A zone string classifies three ways inside the temporal module: an
IANA-style name with a `/`, an offset-completable spelling (`Z`, a
numeric offset, a `GMT`/`UTC`-prefixed offset), and "anything else".
The last class mixed two different things: the tz database's
single-word names (`Japan`, `CET`, `Iran`, `Cuba`) and a spelling that
names no zone at all.

The two consumers of the classification disagreed about the first group.
Arithmetic re-resolved a single-word name's DST calendar (the
*resolution set*), while the transport set (the Bolt DateTime versus
DateTimeZoneId struct choice, the bracket in the ISO rendering, the `=`
zone identity, the `timezone` accessor) treated it as offset-only, as
[ADR-0325](./0325-bolt-temporal-results-as-packstream-structs.md)
decision 1 records. A zoned value keeping `Japan` therefore lost its
zone name on a Bolt or checkpoint round trip while keeping the calendar
semantics in memory, and `duration.between` classified the same value
two ways.

The reference engine, probed against Neo4j 2026.10.2 community, treats
the single-word names as named zones: `datetime('2024-03-10T12:00[Japan]')`
is `2024-03-10T12:00+09:00[Japan]`, its `.timezone` is `Japan`, a map
`timezone: 'Japan'` works, and `duration.inDays` across `Japan` and
`Europe/Berlin` works. `UTC`, `GMT` and `CET` are accepted. A short id
that the Java zone database does not list as a region, such as `EST`,
is rejected (`cannot process EST`).

## Decision

1. **One named-zone set.** The transport set equals the resolution set:
   a single-word tz-database name is a named zone, exactly like an
   IANA name with a `/`. It brackets its id in the ISO rendering,
   travels as the DateTimeZoneId struct's `tz_id`, keys the `=` zone
   identity, is the `.timezone` answer, and re-resolves its calendar in
   arithmetic and `duration.between`. The classifier splits the former
   "other" class into a *bare region name* (named) and an *invalid
   spelling*.
2. **Region membership is the database's, minus the short ids.** A
   single word is a bare region name when the tz database lists it and
   it is not one of the three short ids the reference engine keeps out
   of its region set (`EST`, `MST`, `HST`).
3. **An invalid spelling is a typed error, never silently classified.**
   It is `None` from the named-zone view (it is no zone id), and every
   seam that must name a zone refuses it with the existing typed
   unknown-zone error: the literal and map constructors, the Bolt and C
   ABI decoders, and the canonical-id reader, which now answers a
   `Result` (`Err` for an invalid spelling, `Ok(None)` for an
   offset-only one, `Ok(Some(id))` for a named zone). `EST` therefore
   no longer resolves where it did before.
4. **Stored values replay leniently.** A persisted value whose zone
   string is no longer a zone (an older engine accepted `EST`) replays
   as an offset-only value carrying its stored offset; the decode of a
   persisted value never fails on it.

## Consequences

- A value built from a bare region name now renders `+09:00[Japan]`,
  encodes as DateTimeZoneId, and round-trips with its name through
  Bolt, the C ABI, the Python and push surfaces and checkpoints.
- `datetime(..., timezone: 'EST')` and `[EST]` literals are rejected;
  `CET`, `Japan`, `UTC`, `GMT`, `Iran` keep working.
- ADR-0325 decision 1's statement that the single-word set stays
  offset-only no longer holds; the note there points here.
