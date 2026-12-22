---
type: adr
area: cli
claim: 0b528e338419ecbbee972b40c375756db875fd66
date: 2026-12-08
deciders: Relate maintainers
name: 0840-run-discovery-error-names-verbs
status: accepted
tags:
  - errors
  - extensions
title: The `run` discovery error names the discovery verbs, never availability
REFERENCES:
  - "[[adr/0429-cli-extension-registry]]"
  - "[[adr/0431-cli-extension-distribution]]"
---

# ADR-0840: The `run` discovery error names the discovery verbs, never availability

## Context

[ADR-0429](./0429-cli-extension-registry.md) §7 pins the fail-closed discovery error every
unresolvable `run <name>` gets, and its wording claims availability:
"first-party extension available: relate extension install `<name>`".
That claim is true only when the signed channel's index lists the name —
and the error path cannot know that. [ADR-0429](./0429-cli-extension-registry.md) §7 and
[ADR-0431](./0431-cli-extension-distribution.md) §4 pin discovery as offline knowledge: the network is
touched only by the install verbs and `extension list --available`, so
the refusal prints without consulting the channel. For every name the
channel does not carry — a typo, a third-party package, a name not yet
published — the pinned text states a falsehood, and a false hint is
worse than none: it tells the user a command will succeed when it will
refuse.

## Decision

The discovery error stays offline, fail-closed, and truthful: it names
the two verbs that answer the questions an unresolvable name raises —
what the channel carries (`relate extension list --available`, the
explicit user-initiated fetch) and how to install (`relate extension
install <name>`) — and claims no availability it cannot verify offline:

```text
no installed action '<name>' — 'relate extension list --available' lists the channel's packages; 'relate extension install <name>' installs one
```

[ADR-0429](./0429-cli-extension-registry.md) §7's principle stands unchanged — discovery lists what is
installed, never fetches, never suggests — only the pinned wording
changes. Every shipped bundle that carries `run` (`full`, `agent`) also
carries `extension-install`, so the `--available` pointer resolves; a
custom build without it answers with the not-included error, which is
still an honest answer.

## Alternatives considered

- **Consult the channel index in the error path.** Rejected: a
  parse-time refusal would do network I/O — an offline or firewalled
  machine pays a timeout before its error — and both ADRs above pin
  discovery as offline.
- **A pinned in-binary list of first-party package names.** Rejected: a
  second table of what the channel carries, stale the day a package
  ships after the binary.
- **Drop the hint entirely.** Rejected: the two verbs are the recovery
  path; naming them costs one line and claims nothing.

## Consequences

- The `run` verb's discovery refusal, the tests pinning it byte for
  byte, and every doc quoting it carry the new text; exit code and
  rendering shape (exit 2, the refusal, the run synopsis, the help
  hint) are unchanged.
- [ADR-0429](./0429-cli-extension-registry.md) §7 and [ADR-0431](./0431-cli-extension-distribution.md) §4 each gain a Later
  references note naming this ADR for the wording; their offline
  principle is untouched.
