---
type: adr
area: surface
claim: 0acd42780c58c337bde383fb346e62e8e85ca400
date: 2026-12-11
deciders: Relate maintainers
name: 0888-wasm-speed-default-build-profile
status: accepted
tags:
  - performance
  - wasm
title: The shipped WASM bundle is built for speed; a size build stays for size-bound hosts
REFERENCES:
  - "[[adr/0084-reinstate-wasm-distribution]]"
  - "[[adr/0100-wasm-size-optimized-build]]"
  - "[[adr/0278-npm-distribution]]"
  - "[[adr/0530-playground-moves-to-relate-web]]"
---

# 0888: The shipped WASM bundle is built for speed; a size build stays for size-bound hosts

## Context

[ADR-0100](./0100-wasm-size-optimized-build.md) made the size-optimized
pipeline (`release-wasm` profile, `wasm-opt -Oz`) the default for every
shipped bundle, because the browser pays transfer and decode on each page
load. That was a size-driven choice made without a speed measurement.

A scan-cost investigation measured the trade on one quiet 4-core CI runner
(three interleaved rounds, within about 2%), 100k nodes, bare scan
`MATCH (n) RETURN max(id(n))`:

| Build | µs/row | Raw | Brotli | First statement after open |
| --- | ---: | ---: | ---: | ---: |
| `-Oz` (shipped) | 1.06 | 9.5 MB | 2.4 MB | 33 ms |
| `-Os` | 0.70 | 10.6 MB | 2.7 MB | 40 ms |
| `-O2` (the dev pipeline) | 0.52 | 15.2 MB | 3.3 MB | 74 ms |

In Chromium (five cold launches) the same order holds: bare scan 0.74 /
0.62 / 0.51, top-k 1.34 / 1.05 / 0.87, full sort 2.35 / 2.10 / 1.64.
Compile plus instantiate is 21 / 23 / 27 ms. `-O2` matches single-threaded
native (0.51 µs/row); `opt-level = 3` with `-O3` is no faster than `-O2`.
The shipped `-Oz` bundle is about twice as slow on scans as it needs to
be, for a 0.9 MB brotli saving.

Consumers differ. The npm package (`@relate/relate-wasm`,
[ADR-0278](./0278-npm-distribution.md)) is embedded by applications that
cache the bundle and run real queries; the playground and demo pages are
cold-load and size-bound, and run small statements.

## Decision

1. **`scripts/build-wasm.sh --mode release` builds for speed.** It uses
   the workspace `release` profile and `wasm-opt -O2` — the pipeline
   measured above. The npm package, `make build-wasm`, the release lane
   and the background cadences take it unchanged, because they call
   `--mode release`.
2. **`--mode size` keeps the ADR-0100 pipeline exactly** (`release-wasm`
   profile, `wasm-opt -Oz`). Hosts bound by transfer size — the
   playground and demo bundles built in the relate-web repository
   ([ADR-0530](./0530-playground-moves-to-relate-web.md)) — select it.
3. **`--mode dev` stays as an accepted spelling of `release`.** The two
   now run one pipeline; keeping the word avoids breaking callers
   (`scripts/npm-smoke-test.sh`, local habits) and carries no second
   code path.
4. **No size gate moves.** A bundle-size budget, where one exists, is
   checked against the mode that ships to that consumer.

## Alternatives considered

- **`-Os` as the single default.** Rejected: it recovers about a third of
  the scan gap for 0.3 MB brotli, but leaves the package slower than a
  build that costs 0.9 MB more, and the npm consumer, which caches the
  bundle, does not pay for size on every load.
- **Keep `-Oz` everywhere.** Rejected: it prices every embedded query to
  save bytes the package consumer does not re-download.
- **`opt-level = 3` with `-O3`.** Rejected: measured no faster than
  `-O2`, larger.
- **Pick the level per call site with flags.** Rejected: two named modes
  carry the two consumers; a free-form level is a fourth spelling of the
  same fact.

## Consequences

- The npm bundle grows from about 9.5 MB to about 15.2 MB raw (2.4 MB to
  3.3 MB brotli) and the first statement after open takes about 74 ms
  instead of 33 ms; scans run about twice as fast.
- relate-web selects `--mode size` for the playground and demos in its own
  change; until it does, those bundles are built `-O2` and are larger.
- ADR-0100's size figures describe `--mode size`; its default-mode clause
  is superseded here for `release` only.

## Later references

- [ADR-0100](./0100-wasm-size-optimized-build.md) gains a Later-references
  note pointing here.
