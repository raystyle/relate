---
type: adr
area: infra
claim: 0649a0f13a8968ce9721067c1f80ec1ececc3dab
date: 2026-12-08
deciders: Relate maintainers
name: 0831-cross-cpu-loadtest-comparability
status: accepted
tags:
  - ci
  - loadtest
title: Cross-CPU loadtest comparability — cpu_model sidecar and the CI timing demotion
REFERENCES:
  - "[[adr/0046-cypherlite-parser-memorydb-runtime]]"
  - "[[adr/0071-ci-owned-loadtest-freeze-fingerprint]]"
  - "[[adr/0245-query-latency-baseline-environment-and-gate]]"
  - "[[adr/0512-single-source-loadtest-runner-class]]"
---

# 0831: Cross-CPU loadtest comparability — cpu_model sidecar and the CI timing demotion

## Context

[ADR-0071](./0071-ci-owned-loadtest-freeze-fingerprint.md) defines the loadtest environment class as the Docker recipe plus the runner label and explicitly rejects CPU model as a class field: the pool rotates hardware under one label. On `linux-4-core-x86` that rotation is real — three EPYC SKUs (9V45, 9V74, 7763) served the same lane within one day, and main-vs-main fraud-loadtest spans 3,351–7,307 ops/s (2.2×) on identical code. A frozen envelope anchors its wall-clock numbers to one of those SKUs; a PR run lands on whichever SKU the pool serves that hour.

Every environment stamp records `cpu_model` as sidecar metadata (landed with the comparator's cpu-model support, #969), and the comparators can demote cross-CPU timing breaches to warnings behind `--warn-on-different-cpu` / `LOADTEST_WARN_ON_DIFFERENT_CPU` / `QUERY_LATENCY_WARN_ON_DIFFERENT_CPU`. Two gaps left that machinery inert:

1. The committed envelopes were frozen before the stamp recorded `cpu_model`, so the comparators' `CpuMatch` never sees both sides and no mismatch can fire — ops/s rows compared raw across SKUs and flagged rotation as `fail (< 0.9× baseline)`.
2. No CI lane set the demotion variables, so even with both sides recorded a cross-SKU PR would fail the timing bands for rotation — and with the pool rotating, most PRs land on a different SKU than the freeze runner.

## Decision

1. **`cpu_model` stays sidecar, never class.** `CLASS_FIELDS` is unchanged; a differing `cpu_model` with a matching class is a comparable pair for correctness and an advisory comparison for wall-clock timing.
2. **CI demotes cross-CPU timing bands to warnings.** The `loadtest-baselines` job sets `LOADTEST_WARN_ON_DIFFERENT_CPU=1`; the `query-latency` stage sets `QUERY_LATENCY_WARN_ON_DIFFERENT_CPU=1`. On a `cpu_model` mismatch, ops/s, p99 and latency-p50 breaches report as warnings (with the CPU-normalized delta column the renderer already draws); errors, answers, timeouts, db_hits, logical bytes and RSS still gate — none of them scales with the SKU. The comparator default stays fail-closed for deliberate two-machine comparisons; the demotion is a lane policy, not a comparator default.
3. **Envelopes re-freeze to record `cpu_model`.** A freeze stays valid only from the `create-loadtest-baselines` dispatch ([ADR-0071](./0071-ci-owned-loadtest-freeze-fingerprint.md) §1); its rounds share one runner, so the envelope's stamped environment carries that runner's `cpu_model`. A baseline without `cpu_model` (a pre-#969 freeze) keeps the legacy behavior: no mismatch can fire, the timing bands gate.

## Consequences

- Same-SKU PR comparisons are unchanged: full [ADR-0046](./0046-cypherlite-parser-memorydb-runtime.md) / [ADR-0245](./0245-query-latency-baseline-environment-and-gate.md) bands.
- Cross-SKU PR comparisons show the hardware-mismatch banner, warn on timing breaches, and no longer fail the query-latency ratchet for rotation.
- The demotion is honest about what it gives up: a real timing regression that lands on a different SKU than the freeze is not gated on that PR — the same regression on the freeze SKU is. Watching the trend across freezes is the freeze cadence's job, not the PR gate's.
- Re-freezes remain the class-change recourse ([ADR-0071](./0071-ci-owned-loadtest-freeze-fingerprint.md) §5) and now also carry the reference `cpu_model`.

## Alternatives considered

- **`cpu_model` as a class field** — rejected in [ADR-0071](./0071-ci-owned-loadtest-freeze-fingerprint.md): the class would mismatch every week under rotation.
- **Pin one EPYC SKU for the loadtest lanes** — rejected: the pool label is the actionable unit ([ADR-0512](./0512-single-source-loadtest-runner-class.md)); SKU pinning is not offered by the runner pool.
- **Fail-closed in CI on a `cpu_model` mismatch (the comparator default)** — rejected as lane policy: with three SKUs rotating, most PRs would fail the ratchet on hardware, recreating exactly the noise this resolves.
- **CPU-normalize the bands instead of demoting** — rejected as a gate: the only available factor (baseline ops/s ÷ PR ops/s) is circular for the regressions the bands exist to catch; it stays a display column only.
