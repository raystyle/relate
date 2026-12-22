---
type: adr
area: engine
claim: 40f22e9f47085212017e60f1023030514292cfda
date: 2026-12-22
deciders: Relate maintainers
name: 1010-specialisations-are-declared-switchable-and-differentially-tested
status: accepted
tags:
  - perf
  - review
  - testing
title: Specialisations are declared, switchable and differentially tested
REFERENCES:
  - "[[adr/0033-compact-live-records-typed-csr]]"
  - "[[adr/0519-diagnostic-pattern-engine-switch]]"
  - "[[adr/0995-bug-corpus-reinjection]]"
---

# 1010: Specialisations are declared, switchable and differentially tested

## Context

[ADR-0033](./0033-compact-live-records-typed-csr.md) point 3 added a
relationship storage form for one exact property shape — the three
properties of the fraud loadtest's transfer edge — to meet a memory
target. The form never registered those property names in the
property-key dictionary. Once property reads resolved names through that
dictionary, such relationships read back null whenever no other entity
carried the same names. A later test pinned the missing registration as
intended; the loadtest timed the null answers for months; every review
looked at a diff and treated the accepted ADR as settled. Nothing compared
the special form against the general one, nothing could switch it off,
and nothing noticed that engine code named a benchmark's properties. The
format is now removed.

AGENTS.md's "Generalize before specializing" rule already demands a
justification for new executor fast-path rungs. It says nothing about
storage, the planner, constants or thresholds, and nothing about how a
specialisation is checked once it lands.

A **specialisation** is any code path, storage representation, operator
rung, constant or threshold that applies only to a particular data shape,
schema, property, label or relationship-type name, benchmark query or
dataset size, where a general mechanism would also handle that input.

## Decision

1. **Declared.** Every specialisation is named by an accepted ADR that
   states the general path it shortcuts and why the general path is
   insufficient. This extends "Generalize before specializing" from
   executor rungs to storage, planner and all engine code.
2. **Switchable.** Every specialisation can be turned off — a diagnostic
   switch read once at open, a cfg, or a test-only hook — the way
   `RELATE_PATTERN_ENGINE` stands the pattern engines down
   ([ADR-0519](./0519-diagnostic-pattern-engine-switch.md)). Off means
   the general path runs, nothing else changes.
3. **Differentially tested.** A test runs generated data and queries with
   the specialisation on and off and requires identical answers; a
   storage specialisation also requires identical reads after WAL reopen
   and after checkpoint reopen. The generator varies the schema: property
   names unique to one entity, property counts across every
   representation boundary, value types, labels and relationship types,
   and placement on nodes and on relationships.
4. **Benchmark vocabulary never appears in engine code.** A deterministic
   guard in `cargo xtask check-guards` collects every property key, label
   and relationship type the repository's datasets, loadtests and
   benchmark queries use, and fails when one appears as a whole string
   literal in non-test code under the engine crates' sources. Exceptions
   live in a committed allowlist; every entry cites the accepted ADR that
   allows it, and the list only shrinks. An entry is a term, a file and a
   count, never a term alone: a generic name such as `id`, `name` or
   `type` is also engine vocabulary (a function name, a procedure output
   column), so its uses are listed file by file, each citing the ADR that
   defines that surface, and a new use in a file without an entry — the
   store, the planner — is red even though the name is allowed elsewhere.
   The first allowlist is the tree as the guard finds it; from then on an
   entry is never added to make a change pass.
5. **Review.** The stellar review flags code that fires only for one
   shape, schema, name, benchmark query or tuned constant unless an
   accepted ADR names it, its off switch and its differential test. An
   accepted ADR is a claim the review re-checks against the tree, not
   ground truth.
6. **Audit.** A periodic whole-tree overfit audit (weekly or per release)
   by a strong-tier model reads the store, planner and executor with the
   accepted ADRs as claims to challenge, lists every specialisation, and
   checks each against points 1–4. Existing specialisations come under
   this ADR through the audit: it seeds a shrink-only list of undeclared
   ones, and each leaves the list by gaining its ADR, switch and test, or
   by being deleted — not all at once.
7. **Benchmarks check their answers.** Every loadtest and benchmark
   checks its results outside the timed loop — non-empty, non-null
   projected columns, expected aggregates — so a performance gate never
   times wrong answers.

The re-injection corpus ([ADR-0995](./0995-bug-corpus-reinjection.md))
measures points 3 and 4: the removed format re-inserted must turn both
red while today's gates stay green.

## Alternatives considered

- **Status quo: review only.** Rejected: diff-scoped review never saw
  the format again after it landed and deferred to its ADR; it is the
  mechanism that already failed.
- **The vocabulary guard alone.** Rejected: it catches named shapes but
  not size thresholds, tuned constants or shapes matched structurally,
  and it cannot show that a specialisation answers like the general path.
- **A lint on string literals compared with names.** Rejected: too noisy
  — every keyword, column and message would hit. AGENTS.md already bans
  stringly-typed matching; the vocabulary guard is its precise form.
- **Ban specialisations outright.** Rejected: some special forms earn
  their place (memory targets, operator rungs with a class-wide speedup).
  The failure was an unchecked specialisation, not one existing.

## Consequences

- A specialisation costs an ADR, a switch and a differential test before
  it lands; a cheap one-off fast path stops being cheap, by design.
- The off switch gives every specialisation a fallback in the field and a
  bisection tool when answers differ.
- Engine code stops naming benchmark data; a name an engine surface
  genuinely owns carries an ADR citation per file.
- Loadtest and benchmark harnesses grow answer checks, and a perf gate
  green on wrong answers becomes red.
- The review item lands with this ADR; the guard, the answer checks and
  the audit land as separate changes, and until each lands its point is
  enforced by review.
