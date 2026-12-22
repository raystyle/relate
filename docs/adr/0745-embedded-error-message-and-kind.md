---
type: adr
area: surface
claim: e8a187b8b9b7d638cb7ebf36df6849f4318f34ad
date: 2026-12-01
deciders: Relate maintainers
name: 0745-embedded-error-message-and-kind
status: accepted
tags:
  - errors
  - ffi
title: In-process embedders carry the engine's error message and a machine kind; ADR-0260's genericization is the remote boundaries' policy
REFERENCES:
  - "[[adr/0260-trust-boundary-error-sanitization]]"
  - "[[adr/0307-bolt-failure-carries-neo4j-status-codes]]"
  - "[[adr/0502-typed-c-abi-v2]]"
---

# 0745: In-process embedders carry the engine's error message and a machine kind; ADR-0260's genericization is the remote boundaries' policy

## Context

ADR-0260 genericized the internal class — engine-internal, IO, storage
and locked failures — at the trust boundaries it saw: Bolt, a remote
transport, and the loader. ADR-0502 §2 carried the same `client_message`
policy into the typed C ABI's one error shape, so every embedded client
(JS, Java, Go, Swift, .NET) reports storage and open failures as the
fixed `internal error`.

The repo's other in-process surfaces never did: the Python binding has
carried `e.to_string()` beside a machine `kind`
(`binding_error_metadata`) since ADR-0502's single-sourcing landed, the
wasm binding converts through `e.to_string()`, and the CLI — a local
surface — prints the engine's Display text.

The public report of gh #1083 is what the split costs: a site build
whose prerender opened a 1.4-era store through the Node client failed
with `internal error` (`Neo.DatabaseError.General.UnknownError`,
`stage: internal`, `retryable: false`) — undiagnosable client-side,
while the same store through the CLI names the exact repair ("the store
still carries the legacy `.cypherlite.*` markers; open it writable
once to adopt", "storage locked: `<store>`"). The classes the
genericization hides at the FFI are precisely the open-time storage
refusals an embedder must act on.

## Decision

1. **Two boundary kinds, two message policies, both single-sourced in
   `relate-error`.** Remote surfaces — Bolt, HTTP — keep ADR-0260's
   `client_message`: the caller-facing classes' Display text, the
   internal class fixed `internal error`. In-process embedders — the
   C ABI, Python, wasm — carry the engine's own Display text for every
   engine error **but the engine-internal variant**, through one new
   helper, `relate_error::embedded_message`: the embedder owns the
   process, supplied the store path, and is debugging its own machine,
   so a message naming the host's own path is a fact the host already
   has, not a disclosure.
2. **Engine-internal text and caught panics never cross.** The
   engine's own panic containment wraps payloads into
   `Error::Internal` Display text (`query worker thread panicked: …`),
   so `embedded_message` keeps the fixed `internal error` for that
   variant — its messages are engine internals (type names, assertion
   text, addresses, wrapped payloads), the one text class behind every
   boundary. The C ABI's own `catch_unwind` channel is the same policy,
   and `RELATE_FFI_LOG=1` keeps its payload log library-side.
3. **The ABI v2 error shape gains `kind`** — the machine-readable
   binding kind from `relate::binding_error_metadata`'s one table
   (`"StorageError"`, `"InternalError"`, `"SyntaxError"`,
   `"WriteConflict"`, …) — beside the classification, so a client
   branches on the failure class without parsing the message. Boundary
   failures (a null or poisoned handle, a refused argument, a caught
   panic) carry `"InternalError"`. The field is additive within ABI
   v2: `relate_abi_version` stays 2, and every client decoder is
   updated in the same change — a strict decoder meeting an older
   engine reports the missing field as an ABI violation, the same
   version-pairing contract the shape's other fields already carry.
4. Python and wasm keep their message behavior: they already carried
   the engine's Display text, and Python already exposes the kind.
   Python reads `embedded_message` at its explicit engine-error site
   (the engine-internal variant's fixed text is a deliberate
   tightening: that text was wrapped panic payloads). wasm's Display
   conversion yields the same text the helper gives for every error
   that crosses it; a future message policy that diverges from Display
   adds wasm's typed port together with the divergence, so no second
   port exists today.

## Alternatives considered

- **Keep the genericization at the FFI and add only `kind`.** Rejected:
  a kind without the message still leaves the embedder unable to see
  *which* storage refusal fired — the reporter's exact complaint; the
  kind names the class, the message names the repair.
- **Surface Storage/Locked/Io text but keep `Internal(_)` genericized
  at the FFI.** Accepted as the policy's own line (item 1's carve-out):
  the report needs the storage text, while `Internal(_)` is where the
  engine's panic containment ships wrapped payloads — the genuinely
  unbounded text — so the carve-out is decided in the one helper every
  in-process surface reads, not per boundary.
- **Genericize Python and wasm down to `client_message` instead.**
  Rejected: it takes diagnosability away from two shipped in-process
  surfaces to preserve a boundary taxonomy their trust model never
  asked for, and breaks the CLI/Python parity users already rely on.

## Consequences

- JS, Java, Go, Swift and .NET error types gain the `kind` property and
  begin showing the engine's storage, locked and IO messages; the
  compile/runtime message texts are unchanged, and the classification
  fields are unchanged. `docs/api/{c,javascript,java,go,swift,dotnet}`
  and the skill bundle references update in the same change; the
  error-channel examples show a storage refusal's real text.
- The sanitization duties stand everywhere (OPLANE_REQ-00340359's
  wire-level guarantees are unchanged): serializer-built JSON,
  control-character and NUL escaping, no panic payloads, no stack
  traces, no memory addresses. The file-path suppression the
  requirement named is re-scoped by this ADR to the remote boundaries,
  because the in-process embedder is the principal that supplied the
  path; the requirement's state is updated with this change as
  evidence.
- `RELATE_FFI_LOG` keeps its panic-payload role; the engine-error
  original no longer needs the log at the FFI (it is the message), so
  the opt-in's remaining duty is the panic channel.
- ADR-0502 §2's shape gains the `kind` column through this ADR;
  ADR-0260's item 1 stands as the remote boundaries' policy.

## Later references

(none yet)
