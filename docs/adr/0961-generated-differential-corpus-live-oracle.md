---
type: adr
area: infra
claim: 8558eaf62e475b712a6110e102ce9c2a01cade17
date: 2026-12-20
name: 0961-generated-differential-corpus-live-oracle
status: accepted
tags:
  - ci
  - conformance
  - testing
title: A generated differential corpus - nightly live oracle, recorded replay under the regression gate
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0176-graph-examples-report-only-nightly]]"
  - "[[adr/0482-spec-harness-coverage-lane]]"
  - "[[adr/0520-move-cypher-tests-to-spec-harness]]"
  - "[[adr/0661-spec-harness-regression-gate]]"
---

# ADR-0961: A generated differential corpus - nightly live oracle, recorded replay under the regression gate

## Context

[ADR-0661](./0661-spec-harness-regression-gate.md) gates every ready pull
request on a recorded corpus: the spec harness replays its scenarios against
the wheel built from the PR, with no live Neo4j in the loop
([ADR-0482](./0482-spec-harness-coverage-lane.md),
[ADR-0520](./0520-move-cypher-tests-to-spec-harness.md)). The gate can only
protect what someone has already written down. The graph-examples nightly is
the one live-Neo4j lane in CI, and it is report-only
([ADR-0176](./0176-graph-examples-report-only-nightly.md)) over a handful of
hand-picked walkthroughs. The broad differential against Neo4j is a manual
campaign that runs after a release has shipped. Most conformance defects
with Neo4j as the reference were found there, one release late.

Three oracle versions are in use, none pinned by digest.

## Decision

A generated differential corpus, built in two halves that meet in the
existing gate. All defaults below are configuration switches, not code
constants.

1. **Nightly live oracle.** A scheduled, timeboxed job generates statements
   from seeded generators and runs each on a pinned Neo4j and on the Relate
   wheel built from engine main. The job is non-blocking and writes its
   report to the harness repository's artifacts.
2. **Digest-pinned oracle.** The oracle is an unmodified Neo4j server, a
   black-box over Bolt, pinned by digest in one home at the harness's
   current reference version. Community Edition is the default; Enterprise
   Edition in Docker is allowed, still digest-pinned, with the licence
   acceptance set in the harness repository's lane only. A read-only
   fallback is a Neo4j demo server: it takes read queries only, and the
   server version it reports is recorded in every run. The edition is a
   configuration switch. A pin bump re-records every promoted scenario in one change;
   diffs it causes are labelled oracle movement, reviewed as a batch, and
   never reach the engine gate as regressions.
3. **Verdict kinds.** Each statement ends in exactly one verdict.
   - *agree*: both engines return equal results (columns exact, rows as a
     bag unless the statement orders, values by the harness comparison), or
     both reject with the same GQL status code. Message text is never
     compared.
   - *bug*: the engines differ in value, in accepting versus rejecting, or
     in error code or class, and no registry row explains it. A Relate crash
     is a bug whatever the oracle does.
   - *dialect*: the difference matches a row of the allowed-divergence
     registry. It is counted, not reported.
   - *inconclusive*: an oracle timeout, or a nondeterministic construct
     (random, clock, unordered collection under a limit). Dropped and
     counted, never a bug.
4. **Shrink-only allowed-divergence registry.** A dialect decision is a
   structured matcher over generator tags and the outcome pair, never a free
   pattern over message text, and each row names the decision that justifies
   it. A harness check compares the row count with the parent commit: adding
   a row needs an explicit label and a written decision record, removing a
   row is always allowed, and a row that matches nothing for 30 nights is
   flagged for deletion. After a human-reviewed bootstrap from the harness's
   recorded divergences the count only shrinks, in the spirit of
   [ADR-0661](./0661-spec-harness-regression-gate.md)'s ratchet.
5. **Record agreeing cases, replay under the gate.** Agree verdicts are
   promoted to harness scenarios carrying their generator, version, seed and
   index as provenance. Promotion takes agree cases only, so the promoted
   suite is green on main by construction. The promoted suite joins the
   suites [ADR-0661](./0661-spec-harness-regression-gate.md) already gates: no
   Neo4j in pull-request CI, and a change that breaks a case both engines
   once agreed on goes red.
6. **Determinism.** Generators are pure functions of generator version,
   seed and index, over a seeded random source: no wall clock, no
   unordered iteration. The nightly seed derives from the date. The run
   record carries the seed, generator version, image digest, engine and
   harness commits, and one command replays any case. Bug cases are
   minimised deterministically; only new signatures reach the report.
7. **IP and licence boundary.** Generators, the registry, promoted
   scenarios, repros and reports live in the harness repository, as the
   corpus does ([ADR-0661](./0661-spec-harness-regression-gate.md) §4).
   Nothing corpus-derived reaches the public engine repository, its logs,
   comments or artifacts; the engine repository carries this ADR and
   nothing else. The oracle is only run, never modified, linked or distributed: Community
   Edition under its own licence, Enterprise Edition under the licence
   acceptance the harness lane sets for internal use. Generators emit only syntax both engines share;
   Relate-only syntax in a seed is tagged dialect.
8. **Cost budget.** The nightly runs under a fixed wall-clock timebox, and
   a timebox that fires is a red result to investigate. A larger-budget mode
   runs the same runner against a release candidate. Per-pull-request replay
   adds at most three minutes to the harness lane; promotion takes a
   deterministic stratified sample (one case per signature cell) to stay
   inside it, sized by the first measured run before acceptance.

**Defaults, each a config switch.** (a) The harness repository is the home
of the generators. (b) The oracle is Community, digest-pinned at the
harness's current reference version; Enterprise in Docker and a read-only
demo server are the other settings of the same switch. (c) The differential replaces the
manual post-release parity campaign: its past findings are ingested as
seeds and regression cases, and the campaign is retired once the nightly has
covered its classes. (d) The nightly appends new bug buckets to one tracking
issue per class; it files nothing else and auto-files nothing. (e) A
release-candidate divergence warns and does not block the release tag.
(f) Per-pull-request replay is capped at three minutes.

**Deferred.** State-heavy classes get no generator; they stay with pinned
scenarios. Enterprise-only surfaces (existence and key constraints) no
longer wait on the oracle, since the Enterprise setting can run them; their
generators are a later slice.
Auto-filing of tickets, notification-level comparison, a LOAD CSV byte
fuzzer and a blocking release-candidate check are later decisions.

## Alternatives considered

- **Oracle in pull-request CI.** Adds an image pull and an oracle boot to
  every PR and ties the gate to a database's availability. Rejected:
  record-and-replay protects agreed cases at no oracle cost.
- **Generators and corpus in the engine repository.** Rejected: contradicts
  [ADR-0520](./0520-move-cypher-tests-to-spec-harness.md), and generated ids
  and repros are corpus-derived content that must stay out of a public
  repository.
- **Enterprise Edition as the only oracle.** Needs a licence acceptance in
  the lane and most targeted classes do not need it. Rejected as the
  default; it stays a setting of the oracle switch.
- **Floating image tag.** Rejected: diffs become unattributable.
- **Blocking nightly or ratchet over the bug set.** Rejected: the
  permanently-red failure that retired the earlier differential ratchet
  ([ADR-0176](./0176-graph-examples-report-only-nightly.md)).
- **Keep the manual campaign.** Rejected: it runs after the release.

## Consequences

- Divergences surface the night after the offending merge, not after a
  release, and every fixed case becomes a permanent per-PR check.
- The registry is the only home of a deliberate dialect difference, and
  it only shrinks after a large, human-reviewed bootstrap.
- The per-PR lane grows by a capped amount; the sample shrinks, not the cap.
- False positives are the main risk: the first nights calibrate matchers
  and the nondeterminism filter before anything is promoted.
- No engine code, public API or CLI surface changes, and the crate layout
  of [ADR-0103](./0103-engine-surfaces-testing-layout.md) is untouched. The ADR lands
  `proposed` alone and flips to `accepted` once promotion and the per-PR
  budget have been measured in the harness.

## Later references

Implementation note. The harness repository now carries the corpus and
oracle machinery this ADR decides: the strict, GQLSTATUS-aware result
matcher (strict matching mode, with the existing loose mode kept as the
default), the live oracle runner that executes a generated case against both
the engine and a pinned Neo4j image and classifies the outcome as `agree`,
`bug`, `dialect` or `inconclusive`, and the first deterministic generator
(G1) with recorded replay of cases. The generator, the oracle runner and
the verdict classes follow the Decision section unchanged.

Still to land in the harness, each under this decision and none changing
it: the allowed-divergence registry (shrink-only), the error-verification
ratchet, and the scheduled nightly oracle lane. The decision that the
nightly lane never gates a pull request, and that only recorded replays do,
stands as written. The Consequences section said the ADR would flip to
`accepted` once promotion and the per-PR budget had been measured; the
decision is accepted with its implementation landed, and the measurement of
promotion (how many nights of nightly runs before a divergence is promoted)
remains the nightly lane's calibration, recorded in the harness.
