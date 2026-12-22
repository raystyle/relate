---
type: adr
area: surface
claim: 247e884f0e9b8d8c61084144a9de7fc8d6bbf02d
date: 2026-12-14
deciders: Relate maintainers
name: 0920-passive-update-check-rides-the-feedback-consent-ask
status: proposed
tags:
  - cli
  - telemetry
  - upgrade
title: A person's one consent answer also allows a passive daily check for a newer release
REFERENCES:
  - "[[adr/0588-feedback-crate-owns-mixpanel-and-consent]]"
  - "[[adr/0728-feedback-send-is-gated-by-its-grant-not-the-telemetry-ladder]]"
  - "[[adr/0079-anonymous-usage-metrics]]"
  - "[[adr/0546-release-discovery-via-relate-web]]"
  - "[[adr/0407-agent-mode-override-ladder]]"
  - "[[adr/0426-toon-piped-default-for-agent-runs]]"
  - "[[adr/0069-cli-lifecycle-commands]]"
---

# A person's one consent answer also allows a passive daily check for a newer release

## Context

`relate upgrade` compares versions only when a person runs it. An install
that nobody upgrades goes stale without a sign: nothing tells the person a
newer release exists.

A passive check closes that gap, but it is a network request the person
did not type. [ADR-0079](./0079-anonymous-usage-metrics.md) set the rule that
the CLI does not phone home beyond its opt-out telemetry, so the check needs
the person's consent rather than a quiet default.

The CLI already has one consent moment. After a successful `relate skill
install` or a real `relate upgrade`, and on the first interactive `relate
feedback`, it asks one line at the person's terminal about agent feedback
reports ([ADR-0588](./0588-feedback-crate-owns-mixpanel-and-consent.md) §3,
[ADR-0728](./0728-feedback-send-is-gated-by-its-grant-not-the-telemetry-ladder.md)
§3). The ask is default yes and fail closed. It never runs for an agent, a
piped run or an opted-out ladder. The install scripts ask nothing; they only
place the binary.

That grant lasts 30 days and is renewed only by an install or upgrade run,
which is exactly what a stale install stops doing. A check that lived inside
the grant would switch itself off on the installs it exists for.

## Decision

1. **One question covers both.** The existing ask's line names the update
   check as well as the feedback reports:

   > Relate can send agent feedback reports to the Relate feedback service
   > (Mixpanel; the grant lasts 30 days) and check relatedb.ai about once a
   > day for a newer release. The release check sends nothing but the request
   > itself. Allow both? [Y/n]

   Every other property of the ask is unchanged: where it runs, its gates
   (a person's terminal, agent mode off, an opt-out ladder that resolves on),
   default yes, and the fail-closed classification. An unread answer
   records nothing and spends nothing. A yes grants both; any other answer
   declines both. There is no second question.
2. **The update-check answer is durable.** The consent record gains one
   optional boolean, `update-check`, stored beside the feedback grant in
   `config.json`. It has no expiry: the 30-day window belongs to the feedback
   grant alone. Absent reads as not consented, as an absent grant does. A yes
   writes `true`, a decline writes `false`, in the same save as the answer.
   A person who wants one half without the other uses the existing
   `relate feedback disable` verb or sets the key by hand.
3. **The check runs only in an interactive session.** All of these must
   hold:
   - the record says `update-check: true` and the opt-out ladder resolves on;
   - stdin and stdout are both terminals;
   - the run is a person's, by the CLI's one launch classification: no
     agent marker, agent mode off ([ADR-0407](./0407-agent-mode-override-ladder.md)),
     and no truthy `CI`;
   - the output is the human format, never `--json` or another machine
     format, and none of the machine-default modes of
     [ADR-0426](./0426-toon-piped-default-for-agent-runs.md) is in effect;
   - the command is one a person drives: the interactive REPL, or
     `relate query` with a statement on a terminal. `relate serve`,
     `relate run`, `relate agent-feedback`, `skill`, `telemetry`, `--help`
     and `--version` never check.

   What interactive means: the REPL is the main case, since it is a session
   a person sits in. A `relate query` on a terminal counts; the same command
   in a shell script, a pipe or a redirect does not, because stdin or stdout
   is then not a terminal. `relate upgrade` never starts the check: it
   already fetches the release metadata itself, so its own comparison is the
   answer. A scripted or batch run never checks and never prints the hint.
4. **The ladder is the kill switch.** `DO_NOT_TRACK`, `RELATE_TELEMETRY` and
   the `telemetry` config key stop the check as they stop the ask; so does
   `update-check: false`. No new environment variable is introduced.
5. **What the check does.** At most once per 24 hours an eligible run:
   - prints one line on stderr, `a newer release is available (<latest>): run
     relate upgrade`, when the cached latest release is newer than the
     running version; and
   - starts a background fetch of the release metadata through the upgrade
     channel's existing reader, and records the attempt time and the latest
     release tag in `state.json` (`update_check_last`, `update_check_latest`).
     The attempt time is recorded when the fetch starts, so a failure costs
     one attempt a day and never a retry loop.

   The hint therefore comes from the previous fetch: it adds no latency, it
   appears at most once a day, and it needs no further state. A failed,
   slow or malformed fetch is silent. Nothing is written to stdout.

   **The fetch never delays the process.** It is best-effort and nothing
   waits for it: not the command's output, not its exit. If the process ends
   first, the fetch is dropped. The cache is written only from a completed,
   validated response and replaced whole, so an interrupted fetch stores
   nothing half-written. A command too short to finish the check does not
   check; the next longer session fills the cache.
6. **What the request reveals.** One `GET` of the release metadata
   document on the project website, at most once a day per install. The
   website host sees the source address and the time, and the HTTP library's
   default request headers. The request carries no credential, install id,
   version, platform, command or query text, and nothing is posted to the
   feedback or telemetry service. The consent line says this in one
   sentence.
7. **Existing installs get no retroactive consent.** An install whose record
   has no `update-check` key does not check. The windowed ask asks again
   once its feedback grant lapses or was declined, on the next `skill
   install` or `upgrade`, with the new line; that answer sets `update-check`.
   An install with a live grant is not re-asked early, so the rollout adds no
   prompt that the existing schedule would not have shown.

## Consequences

- The consent record gains one optional field and `state.json` two; no new
  file, no new command, no new environment variable. An older binary reading
  a newer file must ignore the unknown keys, and a test pins this.
- The ask's wording, the spec for `relate skill install` and `relate
  upgrade`, the CLI help, the privacy and telemetry docs and the CLI skill
  reference change with the implementation.
- A person who declines feedback reports also declines the check, and the
  reverse. That is the price of one question, and the manual route in
  decision 2 covers the person who wants only one.
- Installs that never run `skill install` or `upgrade` again never see the
  question, so they never check. Reaching them is a separate matter: this
  decision does not add a prompt to any other command.
- The check is a convenience for people at a terminal: scripts, pipes, CI,
  agents and servers never make the request, so none of them can be slowed
  or surprised by it.
- Short commands rarely populate the cache, so the hint usually appears
  after a longer interactive session, such as the REPL, has run. That is the
  accepted cost of never delaying a run.
- The request is a new automatic outbound call, so every suppressor in
  decision 3 is covered by a test that counts zero requests against a
  local server, a test that stdout is byte-identical with the check on and
  off, and a test that a stalled server never delays exit.

## Alternatives considered

- **A second question for the update check.** Two prompts at one moment for
  one person, with a second record and a second set of gates to keep in
  step. One question with one answer is what the person is asked for.
- **Tie the check to the 30-day feedback grant.** No new field, but the
  check expires with the grant and is renewed only by the runs a stale
  install no longer makes, so it is off where it matters.
- **A dedicated environment variable to disable it.** A fourth switch for
  one feature. The ladder already expresses "do not reach out on my
  behalf", and the config key covers the one-feature case.
- **Check by default behind the ladder, with no consent.** A silent network
  request the person never agreed to, against the rule the CLI keeps in
  [ADR-0079](./0079-anonymous-usage-metrics.md).
- **A short capped wait at exit so brief commands still fill the cache.**
  It delays process exit for a convenience, a UX and agent-experience
  violation. A command too short to finish the check skips it.
- **Check on every run, scripts and CI included.** A request nobody at a
  terminal can see or act on, and a latency and noise risk for the runs
  that matter most.
- **Ask again early on installs with a live grant.** Faster rollout, but an
  extra prompt the existing schedule would not have shown.
