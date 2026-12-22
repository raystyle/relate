---
type: adr
area: cypher
claim: 178ecb332c29ceada32771c6ae1cb9c991605dba
name: 0371-preview-feature-gating
status: proposed
tags:
  - dialect
title: Preview Cypher feature gating via CYPHERLITE_PREVIEW
REFERENCES:
  - "[[adr/0103-engine-surfaces-testing-layout]]"
  - "[[adr/0116-fixed-namespaces-community-edition-semantics]]"
  - "[[adr/0188-remove-superseded-tck-scenario-from-pin]]"
  - "[[adr/0209-batched-global-bulk-writes]]"
  - "[[adr/0229-remove-system-ontologies-cypher-surface]]"
  - "[[adr/0378-ontology-procedures-preview-gate]]"
  - "[[adr/0497-catalogue-corpus-alignment]]"
  - "[[adr/0593-system-ontologies-visibility-preview-gate]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0756-hidden-preview-rows]]"
  - "[[adr/0873-graduate-gql-stddev-spellings]]"
  - "[[adr/0881-graduate-collection-functions]]"
  - "[[adr/0922-graduate-chronological-comparisons]]"
  - "[[adr/0931-warn-on-unknown-preview-features]]"
---

# ADR-0371: Preview Cypher feature gating via CYPHERLITE_PREVIEW

## Context

Upcoming Cypher work — hybrid search `COMBINE`, local
callables, and the graph-type optional properties / default values /
implied labels — is accepted into the language but not part of our pinned dialect
floor (the openCypher TCK 2024.3 pin, [ADR-0188](./0188-remove-superseded-tck-scenario-from-pin.md)). Two bad options existed:
shipping the syntax unconditionally (it would widen the dialect floor
before the TCK pin moves, breaking the "TCK is the floor" contract in
`docs/tck/compliance.md`), or shipping each feature behind its own ad-hoc
env var / flag (a flag grammar per feature, no single registry, no
consistent fail-closed behavior).

A language-contract decision was needed before any of those features
lands: one mechanism every later feature PR plugs into.

## Decision

One global opt-in, `CYPHERLITE_PREVIEW`: a comma-separated list of
kebab-case feature names, read once at `Database::open` (the same
config/open path as `CYPHERLITE_MEMORY_LIMIT` and the [ADR-0209](./0209-batched-global-bulk-writes.md) bulk-batch
knobs, fail-closed on a bad value). The opt-in resolves as the union
of three sources, all read once at that open and all additive
([ADR-0719](./0719-store-committed-config-file.md)): the environment
variable (the machine's local extra), the store-committed
`relate.yaml` `preview:` list (the store's declared contract, carried
in version control), and the typed `OpenOptions.preview` field (the
embedder's choice — the only source a wasm host has). No source
removes; the presence of a committed ontology file implies nothing.

- **Registry**: one canonical feature-name table in the engine,
  `cypherlite-core/src/preview.rs` (`PREVIEW_FEATURE_TABLE`). Every
  spelling, lookup, and the known-names list derives from that single
  table; a feature PR adds its row and gates its syntax — nothing else
  names the feature. Names reserved now (their features land in later
  PRs): `hybrid-search`, `local-callables`, `graph-type-opt-props`,
  `graph-type-default-values`, `graph-type-implied-labels`.
- **Gate**: a typed predicate, `PreviewFeatures::enabled(feature)` /
  `require(feature)`, checked where the feature would otherwise be parsed
  or dispatched. This PR ships the mechanism only — the registry, the
  gate, the error, the docs, and the tests — with no real feature behind
  it; a representative gate fixture
  (`cypherlite/src/tests/preview.rs`) exercises the store-level set the
  open path resolves.
- **Fail-closed semantics**: unset or empty enables nothing; an unknown
  name in the list (including an empty segment) fails `Database::open`
  with a loud typed usage error naming the known names — never a silent
  ignore. A gated feature invoked while disabled fails with the authored
 error, in the house style of the [ADR-0229](./0229-remove-system-ontologies-cypher-surface.md) §2 authored text:
  `semantic error: SemanticError: preview feature '<name>' is not enabled:
  set CYPHERLITE_PREVIEW=<name>`.
- **Scope policy**: only **syntax-extending** features gate. A purely
  additive function name needs no opt-in (the dialect floor already admits
  new function names), so it never lands in the registry. Each feature PR
  states which kind it is.

## Alternatives considered

- **Ship each feature unconditionally, moving the dialect floor per
  PR.** Rejected: the TCK pin is the language contract
  (`docs/tck/compliance.md`); widening the floor ahead of the pin would
  either break the compliance claim or require re-deriving the pin per
  feature, and the syntax would be user-visible before it is contractual.
- **One env var per feature (`CYPHERLITE_HYBRID_SEARCH=1`, …).** Rejected:
  N flags for N features with no shared registry; unknown-name typos would
  silently no-op instead of failing closed; each binary/surface would
  re-document its own knob.
- **A `--preview` CLI flag instead of an env var.** Rejected: the opt-in
  belongs to the engine (every surface — CLI, Bolt, HTTP, MCP, embedded
  clients — opens the same `Database`), and it is configured once per
  store, not per CLI invocation; the env var flows through the single
  existing open-config path, and no new CLI flag grammar is invented
  (AGENTS.md CLI rules). (Amended by [ADR-0719](./0719-store-committed-config-file.md):
  the flag returns as the spelling of the typed `OpenOptions.preview`
  carrier — one grammar, one resolution seam, configured per store
  open — not a per-feature flag grammar; the engine-ownership concern
  stands.)
- **A database-level stored setting (`ALTER DATABASE … SET PREVIEW`).**
  Rejected: the supported database-administration set is fixed by
 [ADR-0116](./0116-fixed-namespaces-community-edition-semantics.md), and a stored setting would make the dialect floor
  store-dependent and persistent across versions — the preview window is
  a process-level decision, not a data one. (Amended by
  [ADR-0719](./0719-store-committed-config-file.md): what a store may
  carry is committed content — a `relate.yaml` declaring which preview
  surfaces its clients admit, read once at open, additive only, never
  WAL state — not a stored setting; the dialect floor itself stays
  store-independent.)

## Consequences

- A user opting into a preview feature gets syntax ahead of the dialect
  floor; queries using it are not portable to the pinned floor and may
  change as the CIP evolves. The opt-in is explicit and loud either way.
- The registry is engine-owned (`cypherlite-core`), so the parser, planner,
  and any surface can consult it without new dependency edges
 ([ADR-0103](./0103-engine-surfaces-testing-layout.md) R1).
- Each feature PR is now cheap and uniform: add the registry row, gate the
  syntax at its parse/dispatch point, extend the tests. When a feature
  reaches the pinned floor, its gate and registry row are removed in that
  same change (the feature becomes unconditional).
- This PR ships the engine wiring with no production reader of the
  resolved set yet; the `Shared` field carries a documented
  `cfg_attr(not(test), allow(dead_code))` until the first feature PR
  (hybrid search) lands its call site. No dead wrapper method ships — the
  first real call site arrives with the feature it gates.
- The env var is documented in `docs/api/cli/spec.md`'s environment table
  and in AGENTS.md's Cypher dialect section; no CLI flag is added, so no
  `--help` or flag-table change rides with feature PRs.

## Later references

- [ADR-0662](./0662-preview-gate-sites.md) records each registry row's gate sites and has the front derive its checks from them.
- [ADR-0593](./0593-system-ontologies-visibility-preview-gate.md) records a third gate class inside [ADR-0378](./0378-ontology-procedures-preview-gate.md)'s exception family:
  a fixed namespace's visibility gates through a namespace-registry
  mapping (the namespace twin of the procedure mapping), and its disabled
  form is the name-gate rule in namespace form — the site's ordinary
  unknown-database rejection, never the authored error. The one row is
 `system_ontologies` behind `ontology`; it is removed with [ADR-0378](./0378-ontology-procedures-preview-gate.md)'s
  row once the spec is final.
- [ADR-0378](./0378-ontology-procedures-preview-gate.md) amends the scope policy: a built-in procedure family whose
  contract tracks a non-final external spec may gate even though it does
  not extend syntax. The one row is `ontology` (the `db.ontology.*` family,
  Ontology Graph Spec 1.0.0 not final); it and its gate are
  removed once that spec is final. Syntax-only remains the default.
- [ADR-0497](./0497-catalogue-corpus-alignment.md) (the Cypher-25 catalogue alignment) adds a further exception and
  the first **name** gate: a built-in function name an approved CIP adds but
  no release ships, or that the corpus records as unreachable, is admitted
  only while its `CYPHERLITE_PREVIEW` flag is on. Admission is the front's
  `validate_function_admission`, a pre-binder AST walk over the parsed
  statement driven by the `PREVIEW_FUNCTIONS` name table, so the gate is name
  admission, not a parse/AST detector; `AGGREGATE_ALIASES` is untouched and
  needs no per-spelling gate, because the walk rejects a spelling before
  lowering can canonicalize it onto `stDev`/`stDevP`. Its disabled form is
  therefore the binder's ordinary `UnknownFunction` rejection (42N48),
  deliberately not the authored preview error above — a gate that hides a
  name cannot name it in an error without advertising it. Syntax-only remains
  the default; three rows carry the class (`coll-zip`, `coll-has`,
  `gql-stddev-aliases`), each removed with its CIP's release.
- [ADR-0719](./0719-store-committed-config-file.md) widens the resolution contract: the opt-in is the union
  of the environment variable, the store-committed `relate.yaml`
  `preview:` list, and the typed `OpenOptions.preview` field — one
  grammar, read once at open, additive only. The registry, the
  fail-closed semantics and the scope policy are unchanged, and the
  presence of a committed ontology file implies no feature.
- [ADR-0756](./0756-hidden-preview-rows.md) adds a third registry row state, hidden: a hidden row's
  name resolves through no carrier (the fail-closed known-names list
  renders listed rows only) and its gate stays closed with the row's own
  authored text. The registry, the carriers and the fail-closed
  semantics are unchanged for listed rows.
- [ADR-0873](./0873-graduate-gql-stddev-spellings.md) graduates the
  hidden `gql-stddev-aliases` name-gate row: `stddev_samp`/`stddev_pop`
  are default dialect, and the name-gate class is down to the `coll-zip`
  and `coll-has` rows.
- [ADR-0881](./0881-graduate-collection-functions.md) graduates the
  remaining name-gate rows, `coll-zip` and `coll-has`: the collection
  functions are default dialect, and the name-gate class holds no row.
- [ADR-0922](./0922-graduate-chronological-comparisons.md) graduates the
  `chronological-comparisons` row: Cypher 25's four temporal comparison
  operators are default dialect, and the row and its AST detector are
  deleted.
- [ADR-0931](./0931-warn-on-unknown-preview-features.md) revises unknown
  preview feature handling across all carriers: unrecognized names now
  emit a warning and are ignored instead of failing the open, while
  valid names still take effect and disabled-feature gates remain
  fail-closed.
