---
type: adr
area: engine
claim: cd8375b013aae7e7652289ca68104f72f23cc86f
date: 2026-11-28
deciders: Relate maintainers
name: 0723-remote-load-csv
status: proposed
tags:
  - load
  - security
title: Remote LOAD CSV through a host-supplied fetcher, off by default
REFERENCES:
  - "[[adr/0081-opt-in-load-csv-file-capability]]"
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0104-cargo-feature-bundles]]"
  - "[[adr/0108-load-csv-open-then-verify]]"
  - "[[adr/0232-network-surfaces-charter]]"
  - "[[adr/0267-cli-fetch-params-flag]]"
  - "[[adr/0270-cli-flag-parse-fetch-split]]"
---

# 0723: Remote LOAD CSV through a host-supplied fetcher, off by default

## Context

[ADR-0081](./0081-opt-in-load-csv-file-capability.md) makes `LOAD CSV` an
opt-in, rooted local-file capability and states there is no HTTP fetching;
the one URL that loads is a hardcoded evaluation fixture. A user importing a
public dataset — a raw file on a code host, a presigned object-store link —
must download it first, and trying the URL fails with the same generic
`file unavailable` as a missing file, so the limit is undiscoverable. Users
coming from Neo4j expect `LOAD CSV FROM 'https://…'` to work.

Fetching from inside a query is a real capability: on a network surface it
lets a client make the server issue requests. The engine crates take no
networking dependency ([ADR-0103](./0103-engine-surfaces-testing-layout.md)),
and the CLI already owns a bounded, redirect-aware fetcher
([ADR-0267](./0267-cli-fetch-params-flag.md)).

## Decision

- **The engine defines a hook, not a fetcher.** The CSV policy carries an
  optional remote-source capability beside the root and the byte limit.
  Without it every http(s) source is denied as today, but with its own error
  saying remote sources are not enabled. The host supplies the
  implementation; the engine adds no dependency.
- **The hook's contract.** Given a URL and the policy's byte limit, the host
  returns the body or one failure from a closed set: a non-success status
  (with its code), a body over the limit, a timeout, a refused redirect, or
  unreachable. The engine words each as a generic typed error; none carries
  the URL, a host name, an OS error or transport text, which keeps
  [ADR-0081](./0081-opt-in-load-csv-file-capability.md)'s no-leak rule.
  Oversize reuses the existing byte-limit error, so one cap — 8 MiB default,
  64 MiB ceiling — governs local and remote sources. The timeout is the
  host's.
- **Which sources.** `http` and `https` URLs, the scheme matched without
  regard to case. A source's identity is its canonical URL — fragment dropped,
  scheme and host lowercased — so every such spelling is one source. Credentials,
  ASCII control characters and spaces in the URL are refused before any request
  — the engine does not rely on a host's URI parser to keep a request line or
  header uninjectable. `file://` and every other scheme are unchanged and
  never reach the hook: enabling remote sources does not enable local files,
  nor the reverse. The evaluation fixture is still answered from memory and
  never fetched, even when the hook is present.
- **Statement semantics unchanged.** A remote body is memoised per statement
  under its source spelling like a local file: one request per distinct URL
  per statement, a stable snapshot for that statement only.
- **Redirects.** The CLI's fetcher follows redirects up to its client's hop
  bound. An `https` source pins every hop to `https`, so a redirect to
  plaintext is refused; an `http` source the user typed is not pinned. This
  is the posture of the remote-database fetch.
- **Off by default; only the CLI query path turns it on.** `relate query`
  accepts `--load-csv-remote`, and no environment variable enables it. The
  flag parses in every build, and the fetch is its own cargo feature in the
  full and agent bundles; a build without it fails closed
  ([ADR-0270](./0270-cli-flag-parse-fetch-split.md),
  [ADR-0104](./0104-cargo-feature-bundles.md)). `relate serve` does not
  accept the flag and its store options never carry the hook, so a query
  arriving over Bolt, HTTP or MCP cannot make the server fetch
  ([ADR-0232](./0232-network-surfaces-charter.md)). An embedding application
  opts in by setting the open option to its own implementation.

## Alternatives considered

- **A built-in HTTP client in the engine.** Rejected: it breaks the engine's
  dependency rule and hands every surface, network ones included, the
  capability by default.
- **Enable remote sources with the local root.** Rejected: reading local files
  and making outbound requests are different risks with different trust
  questions; coupling them forces one grant to get the other.
- **An environment-variable opt-in.** Deferred: a shell profile would enable
  outbound requests silently for every invocation, where a flag is visible in
  the command. Revisit if scripted use asks for it.
- **A host allowlist, with `serve` support.** Deferred: it is the condition
  under which a server could offer the capability responsibly, but it needs a
  design of its own — matching rules, private-address handling, redirects
  across hosts.
- **Free-form transport errors from the host.** Rejected: transport text
  carries URLs and system detail; a closed vocabulary keeps errors generic.

## Consequences

- `LOAD CSV FROM 'https://…'` works from the CLI behind one flag; servers are
  unchanged and still refuse, now with a message that says why.
- The CLI process is the trust boundary: a typed source is trusted like a
  typed path, the posture of `--fetch-params`, and carries no allowlist. A
  statement can therefore name an internal address, and one that iterates
  over many distinct URLs makes that many requests and keeps each distinct
  body, up to the cap, for the statement. A host allowlist and a
  per-statement request budget are the deferred follow-up; until then the
  flag is for statements the user wrote.
- The byte cap binds the decoded body, so a compressed response cannot
  expand past it, and the engine rejects control characters and spaces in a
  URL itself rather than trusting a host's URI parser.
- Local-file error text is a documented contract and is unchanged; only
  http(s) sources get new messages.
- The WASM build can map the same hook to the browser's fetch later.
- The hook, its failure type and one open option are public API and ship with
  a spec, a description and a runnable example.
