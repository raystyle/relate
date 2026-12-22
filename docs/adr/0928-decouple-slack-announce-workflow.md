---
type: adr
area: infra
claim: f9d6ed55f8a5831071a8bb1c5bea8a673bad7dc4
date: 2026-12-15
deciders: Relate maintainers
name: 0928-decouple-slack-announce-workflow
status: accepted
tags:
  - release
title: Decouple Slack announcement and self-update smoke into a triggerable workflow
REFERENCES:
  - "[[adr/0124-release-notes-automation]]"
  - "[[adr/0125-release-notes-amendments]]"
  - "[[adr/0250-releases-json-update-discovery]]"
  - "[[adr/0358-upgrade-download-route]]"
  - "[[adr/0465-slack-announce-after-pipeline]]"
  - "[[adr/0546-release-discovery-via-relate-web]]"
---

# ADR-0928: Decouple Slack announcement and self-update smoke into a triggerable workflow

## Context

[ADR-0465](./0465-slack-announce-after-pipeline.md) split release-notes generation from Slack announcement so the channel hears about a release only after the live `releases.json` serves it and `self-update-smoke` proves `relate upgrade` end to end ([ADR-0358](./0358-upgrade-download-route.md)). When [ADR-0546](./0546-release-discovery-via-relate-web.md) moved the website into the separate `relate-web` repository, `release.yml` lost its in-pipeline deploy step: `publish-releases-json` attaches `releases.json` ([ADR-0250](./0250-releases-json-update-discovery.md)) to the release and fires an asynchronous `repository_dispatch` at `relate-web`. Because `release.yml`'s `self-update-smoke` and `slack-announce` jobs ran immediately after that fire-and-forget poke, the smoke hit its live-site currency gate and skipped while `relate-web` was still building, and Slack announced `relate upgrade` before `relatedb.ai/releases.json` served the new version.

## Decision

1. **Version the Slack payload artifact.** `release-notes.yml` uploads `slack-payload.json` under `release-notes-slack-payload-v<version>` instead of a static name, keeping the Block Kit JSON internal to Actions while letting a standalone workflow locate it by version alone without threading a run ID across repositories. The pre-upload secret scan and content validation remain unchanged, as does `workflow_dispatch`'s inline-post contract (`publish: true, slack: true`).
2. **Remove `self-update-smoke` and `slack-announce` from `release.yml`, and flag the handoff.** `release.yml`'s `publish-releases-json` poke includes `"announce": true` in `client_payload` for non-offline releases; manual backfills (`publish-releases-json.yml`) send `"announce": false` so backfills never trigger duplicate announcements.
3. **Add a standalone `slack-announce.yml` workflow.** Triggered by `workflow_dispatch` (taking bare semver `version`, validated before any `$GITHUB_ENV` write per [ADR-0125](./0125-release-notes-amendments.md), and an optional `force` flag), it joins the shared `release-notes-v<version>` concurrency group (`cancel-in-progress: false`), runs with least-privilege `contents: read` and `actions: read` permissions, and guards against duplicate posts by checking prior successful runs for that version unless `force: true`. After sparse-checking out the tag's scripts, it polls `https://relatedb.ai/releases.json` briefly (fail-closed on timeout) to absorb edge propagation, runs `self-update-smoke.sh` against the live site, downloads the newest non-expired `release-notes-slack-payload-v<version>` artifact produced on `main`, and posts via `release-notes-slack.sh`.

## Alternatives considered

- **Poll `relatedb.ai/releases.json` inside `release.yml` until `relate-web` finishes.** Rejected: couples `release.yml`'s runner lifetime and timeout to an external repository's Cloudflare Pages build, holds the release pipeline open on unrelated site failures, and offers no clean retry surface once `relate-web` recovers.
- **Attach `slack-payload.json` to the public GitHub Release assets.** Rejected: clutters public release downloads with internal Block Kit JSON; a versioned Actions artifact keeps it private to workflow runs with `actions: read`.
- **Post to Slack directly from `relate-web`.** Rejected: duplicates `SLACK_WEBHOOK_URL`, `FIREWORKS_API_KEY`, and the `release-notes-slack.sh` policy across repositories. Dispatching `slack-announce.yml` needs only a narrow `actions: write` token in `relate-web` while secrets stay inside this repository.

## Consequences

- [ADR-0465](./0465-slack-announce-after-pipeline.md)'s guarantee is restored across repository boundaries: `self-update-smoke` runs against a live `releases.json` and Slack announces only after the canary passes.
- `release.yml` finishes once GitHub release assets, notes, and the `relate-web` poke complete; operators can retry or force an announcement directly via `slack-announce.yml` without re-running `release.yml` or regenerating notes.
- [ADR-0465](./0465-slack-announce-after-pipeline.md) gains a Later references note pointing here; [ADR-0124](./0124-release-notes-automation.md)'s standalone manual-dispatch contract and [ADR-0125](./0125-release-notes-amendments.md)'s validation and Slack-leg policies stand unchanged.
