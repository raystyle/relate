---
type: adr
area: engine
claim: eb55c4096a4a9de46d810e54e3b598aa6970fae6
name: 0741-ontology-capability-row
status: accepted
tags:
  - ontology
  - procedures
title: 0741 — `dbms.listCapabilities` lists the supported ontology spec version under the opt-in
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0378-ontology-procedures-preview-gate]]"
  - "[[adr/0487-ontology-graph-spec-1-1-0-bump]]"
  - "[[adr/0561-listcapabilities-lists-our-own-capabilities]]"
  - "[[adr/0593-system-ontologies-visibility-preview-gate]]"
---

# 0741 — `dbms.listCapabilities` lists the supported ontology spec version under the opt-in

## Context

Neo4j is adding an ontology capability entry to its DBMS capability
listing (the open reference change, COPS-1106): `ontology.supported_version`,
a STRING whose value is the latest Ontology Graph Spec version the DBMS
accepts — the fact ontology editing tools need before writing or
migrating a document, readable from the engine itself rather than a
release table. Neo4j declares it as an internal capability, so it
surfaces through the admin `dbms.listAllCapabilities()` rather than the
public listing. The entry's earlier draft spelled the last segment
`supported.version`; the reference change's final spelling — the one
its own tests assert — is `supported_version`, underscore, and this
ADR follows it: the mirror is for tooling, so the name is the contract.

[ADR-0561](./0561-listcapabilities-lists-our-own-capabilities.md) restored Relate's
`dbms.listCapabilities` with rows that are deliberately *ours*: Neo4j's
own vocabulary (`virtual_graph.*`) describes a Graph Engine and JDBC
drivers Relate does not have, so its decision was to answer only facts
this engine can state truthfully — and its Consequences section left the
vocabulary open to extension, "a row added here, not a compat mirror to
maintain".

The ontology feature's whole dialect surface is already gated behind
`RELATE_PREVIEW=ontology` ([ADR-0378](./0378-ontology-procedures-preview-gate.md), widened by
[ADR-0593](./0593-system-ontologies-visibility-preview-gate.md)): the `db.ontology.*`
family and the `system_ontologies` namespace are invisible while the
opt-in is off, because the Ontology Graph Spec is non-final and upstream
has re-cut it once already ([ADR-0487](./0487-ontology-graph-spec-1-1-0-bump.md)). An
always-on `ontology.supported_version` row would advertise exactly that
gated surface through the one procedure clients read to learn what the
engine can do.

## Decision

While the `ontology` preview feature is enabled, `dbms.listCapabilities`
appends one row to [ADR-0561](./0561-listcapabilities-lists-our-own-capabilities.md)'s four:

- **name** `ontology.supported_version` — Neo4j's own entry name, the
  first mirrored name in the vocabulary. The mirror is the point: the
  row exists so ontology tooling reads the same fact from either engine,
  and the spec it versions is Neo4j's published spec — the same external
  contract the `db.ontology.*` family already tracks.
- **description** `The latest version of the Neo4j ontology graph spec
  supported by this DBMS` — Neo4j's entry text, byte for byte.
- **value** `relate-ontology`'s `MAX_SUPPORTED_SPEC_VERSION` — the one
  pin the `db.ontology.set` validation and the document gate read, so
  the row cannot drift from what the procedures accept. Today `"1.2.0"`
  ([ADR-0810](./0810-ontology-graph-spec-1-2-0-bump.md) §1).

The row is a content row of an ungated procedure, not a gate on the
call: `dbms.listCapabilities` stays callable with the opt-in off and its
four always-on rows are unchanged. The ontology row is simply absent
while the feature is disabled — the same invisible-while-off rule `SHOW
PROCEDURES` ([ADR-0378](./0378-ontology-procedures-preview-gate.md)) and `SHOW DATABASES` ([ADR-0593](./0593-system-ontologies-visibility-preview-gate.md))
already follow, so discovery never advertises a surface the disabled
form refuses. The gate site joins the registry vocabulary as
`GateSite::CapabilityListing` — the third site of the `ontology` row —
and its removal rides with [ADR-0378](./0378-ontology-procedures-preview-gate.md)'s: when the spec is
final, the row becomes unconditional with the rest of the feature.

## Alternatives considered

- **An always-on row.** Rejected: it advertises the ontology surface
  through the one listing every client can read, the exact condition
  [ADR-0378](./0378-ontology-procedures-preview-gate.md) gated the procedures and [ADR-0593](./0593-system-ontologies-visibility-preview-gate.md) the namespace
  for; the listing would disagree with every other discovery surface.
- **Present-but-false while off** (a row whose value is `false`/`null`
  until the opt-in). Rejected: the disabled form still names the
  capability, so a client enumerating the listing learns of — and builds
  against — a surface the engine refuses; the name-gate rule of
  [ADR-0371](./0371-preview-feature-gating.md) and [ADR-0593](./0593-system-ontologies-visibility-preview-gate.md) is that a listing must not
  advertise what the disabled form hides.
- **A Relate-specific name** (`ontology.spec.version` or similar).
  Rejected: the entry exists for cross-engine tooling; ontology editing
  tools that already read `ontology.supported_version` from Neo4j would
  need a second spelling for the same fact, and [ADR-0561](./0561-listcapabilities-lists-our-own-capabilities.md)'s
  own-vocabulary rule exists to stop *false* mirrors, not truthful ones.
- **A literal `"1.1.0"` in the row producer.** Rejected: it re-states the
  pin `relate-ontology` owns; the next spec bump would land the row and
  the validation gate out of step. The row reads the one constant.
- **Mirror Neo4j's shape exactly — an internal row plus an executable
  `dbms.listAllCapabilities()`.** Rejected: an admin-internal procedure
  Relate has no other use for, added only to hold one row the public
  listing can carry; Relate's clients read `dbms.listCapabilities`
  ([ADR-0561](./0561-listcapabilities-lists-our-own-capabilities.md)), so the row appears there.

## Consequences

- The flag-on listing answers five rows, the flag-off listing four —
  flag-off output is byte-identical to before, so no client that does
  not opt in can observe the change.
- [ADR-0561](./0561-listcapabilities-lists-our-own-capabilities.md)'s vocabulary carries its first
  mirrored name; the always-on rows stay this engine's own facts, and
  the mirror is justified by the shared external spec, not by compat
  mirroring for its own sake.
- WASM has no process environment, so the row is absent there like the
  procedures and the namespace; the four always-on rows still answer.
- Tests pin both sides at every layer: the row producer (on/off), the
  facade's fail-closed crate (absence in every composed form), the
  enabled ontology suite (the row and its value), and the CLI e2e
  (gate-off/gate-on through the binary).
- The ontology procedures reference and the CLI skill's operations and
  agent-safety references document the row in the same change; a
  changelog entry records it.
