---
type: adr
area: surface
claim: 2d2e763d149ffb85e001fc72c0fdee05a3ee9e09
name: 0728-feedback-send-is-gated-by-its-grant-not-the-telemetry-ladder
status: proposed
tags:
  - telemetry
title: Agent feedback is gated by its grant, not the telemetry ladder, and every outcome says what happened
REFERENCES:
  - "[[adr/0588-feedback-crate-owns-mixpanel-and-consent]]"
  - "[[adr/0079-anonymous-usage-metrics]]"
---

# ADR-0728: Agent feedback is gated by its grant, not the telemetry ladder, and every outcome says what happened

## Context

[ADR-0588](./0588-feedback-crate-owns-mixpanel-and-consent.md) made the telemetry opt-out ladder (`DO_NOT_TRACK`,
`RELATE_TELEMETRY`, the `telemetry` config key) suppress the agent
feedback send, the error hint and the grant ask. The ladder answers one
question: may Relate report *automatic* usage metrics without being asked.
A feedback report is the opposite act — one explicit, person-granted,
validated, redacted and locally receipted report, sent only after the
person approved the draft. `DO_NOT_TRACK` is a standing signal against
automatic tracking; it says nothing about a report the person chose to
send.

Two defects followed:

- Agent harnesses commonly export `DO_NOT_TRACK=1` for their own
  telemetry. Every `relate agent-feedback` in such a session ended
  `skipped` / `do_not_track`, whatever grant the person had made, and the
  error hint was withheld so the agent was never told the path existed.
- The skipped outcome was one JSON line with exit 0 and no sentence. An
  agent or person reading it could take it for a send, and no outcome
  said whether a report had reached the sink.

## Decision

1. **The grant alone gates a send.** `submit` consults the standing grant
   (and its validation) and nothing in the telemetry ladder. `DO_NOT_TRACK`,
   `RELATE_TELEMETRY` and the config `telemetry` key govern automatic usage
   metrics only. The reasons `do_not_track` and `telemetry_off` leave the
   outcome vocabulary.
2. **The hint and the state line follow the grant.** An agent run's first
   diagnostic carries the grant-aware pointer whatever the ladder says; the
   `relate feedback` state line reports the grant's window, not the ladder.
3. **The ask stays quiet under an off ladder.** The one-line grant ask on
   install, upgrade and the first interactive feedback command is a new
   prompt, so a person who opted out of tracking is not shown new prompts;
   they can still run `relate feedback enable`. This is the one place the
   ladder still touches feedback.
4. **Every outcome says what happened.** The outcome document gains a
   `message` — one plain sentence stating whether the report was sent,
   what that means, and the next step — and the same sentence is printed
   to stderr. `sent` means the sink confirmed the event at ingest; it
   appearing in a dashboard can lag. `unknown` says the report may or may
   not have arrived and that resending with the same `--request-id` is safe.
5. **Nothing that was not sent exits 0.** `skipped` (no grant, expired
   grant) exits 1 with the others; only `sent` exits 0.

## Consequences

- Sessions that export `DO_NOT_TRACK` can send feedback under a grant;
  a person who wants none withholds the grant or runs `relate feedback
  disable`.
- The outcome JSON gains one additive field; two reason values are
  removed. The CLI spec, the skill references and the agent help follow.
- Receipts keep recording every attempt.
