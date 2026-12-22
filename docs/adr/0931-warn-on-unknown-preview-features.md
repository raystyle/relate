---
type: adr
area: engine
claim: ecd97a7369548e8066ed71b68980d948c03c9ac5
date: 2026-12-16
deciders: the maintainers
name: 0931-warn-on-unknown-preview-features
status: accepted
tags:
  - cli
  - dialect
  - python
  - storage
  - wasm
title: Warn and ignore unknown preview feature flags across all sources
REFERENCES:
  - "[[adr/0371-preview-feature-gating]]"
  - "[[adr/0703-vortex-store-preview-gate]]"
  - "[[adr/0719-store-committed-config-file]]"
  - "[[adr/0756-hidden-preview-rows]]"
---

# 0931: Warn and ignore unknown preview feature flags across all sources

## Context

[ADR-0371](./0371-preview-feature-gating.md) and
[ADR-0719](./0719-store-committed-config-file.md) made unknown preview
feature names fail-closed across all three opt-in carriers
(`RELATE_PREVIEW`, the store-committed `relate.yaml` `preview:` list,
and the typed `OpenOptions.preview` carrier — CLI `--preview`, Python
`preview=`, WASM `preview`).

In practice, fail-closed rejection on unknown preview names breaks
compatibility in both directions:

- **Forward compatibility**: opening a repository or store whose
  committed `relate.yaml` declares a newly added preview feature with an
  older `relate` binary fails to open the store at all, even for
  statements that do not use the new feature.
- **Backward compatibility**: graduating or retiring a preview feature
  removes its row from the registry, immediately breaking existing
  `relate.yaml` files, shell scripts (`--preview`), and environments
  (`RELATE_PREVIEW`) that still name the graduated feature.
- **Interactive friction**: a mistyped preview name aborts startup
  instead of warning and running with the valid features.

The preview opt-in should remain loud about unrecognized names so typos
and stale declarations are visible, without preventing the store or
application from opening.

## Decision

1. **Warn and ignore unknown preview feature names.** Every preview
   source resolves through one canonical lenient parser returning
   `ParsedPreview { features, warnings }` in `relate-core`:
   - `PreviewFeatures::parse(raw) -> ParsedPreview`
   - `PreviewFeatures::parse_named(source, raw) -> ParsedPreview`
   - `PreviewFeatures::parse_optional(source, raw) -> ParsedPreview`
   - `PreviewFeatures::from_names(source, names) -> ParsedPreview`

   Recognized listed names are enabled as before. Each unrecognized name
   (including graduated/removed names, future names, hidden rows per
   [ADR-0756](./0756-hidden-preview-rows.md), and empty list segments
   such as `a,,b` or `preview: [""]`) is ignored and produces one
   warning (deduplicated per source in first-seen order):

   ```text
   warning: unknown preview feature '<name>' in <source>; ignoring (known features: <listed>)
   ```

   An empty or whitespace-only string (or absent value) enables nothing
   and emits no warning. Hidden registry rows
   ([ADR-0756](./0756-hidden-preview-rows.md)) remain unresolvable and
   absent from `<listed>`.

2. **Identical behavior across every carrier and surface.** Every way a
   preview feature can be enabled behaves identically:
   - **Store config (`relate.yaml` `preview:` list)**: `StoreConfig`
     stores the `ParsedPreview` as pure data so internal config peeks,
     checkpoints, sidecar reads, and clone carries never emit duplicate
     warnings. `Database::open_store` collects `RELATE_PREVIEW` and
     `relate.yaml` warnings onto `Database::preview_warnings()` without
     writing to `stderr` itself.
   - **Environment variable (`RELATE_PREVIEW`)**: parsed once at open
     and exposed on `Database::preview_warnings()`. Non-UTF-8
     `RELATE_PREVIEW` values remain a hard open error.
   - **CLI `--preview` (`query` and `serve`)**: valid features accumulate
     into `ParsedPreview`; after open, the surface emits both `--preview`
     warnings and `Database::preview_warnings()` once to `stderr` (exit
     code `0`, clean stdout). A missing value after `--preview` remains
     an exit-2 usage error.
   - **Rust `Database` API**: `Database::open*` stays pure and exposes
     `RELATE_PREVIEW` and `relate.yaml` warnings via
     `Database::preview_warnings(&self) -> &[PreviewWarning]`. Embedders parsing
     into `OpenOptions.preview` inspect `ParsedPreview::warnings()`.
   - **C ABI (`relate-ffi`) & Python (`preview=` kwarg)**: each surface
     emits its own parsed warnings (Python `preview=`) and
     `Database::preview_warnings()` once to `stderr` on open.
   - **WASM (`preview` parameter & OPFS/bundle `relate.yaml`)**: emits
     both parameter warnings and `Database::preview_warnings()` once via
     `console.warn` and opens normally.

3. **Unchanged fail-closed contracts.** Only unknown preview feature
   names become warnings. Structural errors in `relate.yaml` (malformed
   YAML, unsupported `version`, unknown YAML keys, non-list `preview:`
   values, invalid `folder.*` / `markdown.*` locators, excludes, or
   codecs), non-UTF-8 `RELATE_PREVIEW`, missing `--preview` flag values,
   uncompiled cargo-feature rows such as `vortex-store`
   ([ADR-0703](./0703-vortex-store-preview-gate.md)), disabled-feature
   statement gates, and hidden-row concealment
   ([ADR-0756](./0756-hidden-preview-rows.md)) all remain fail-closed.

## Alternatives considered

- **Warn only for `relate.yaml`, keep failing on `--preview` and
  `RELATE_PREVIEW`.** Rejected: creates divergent behavior depending on
  how a flag is supplied; scripts and environments break on feature
  graduation just like `relate.yaml` does.
- **Keep `Result<PreviewFeatures, Error>` and silently return `Ok` after
  printing inside the parser.** Rejected: leaves an infallible API with
  a dead `Error` branch, couples pure parsing to `stderr` side effects,
  and causes duplicate warnings whenever `StoreConfig` is peeked before
  open or during checkpoints.
- **Silently ignore unknown preview names with no warning.** Rejected:
  typos and stale flags would go unnoticed; a loud warning preserves
  discoverability while keeping opens working.

## Consequences

- **Breaking public API and behavioral change**:
  - Rust: `PreviewFeatures::parse`, `parse_named`, `parse_optional`, and
    `from_names` now return `ParsedPreview` instead of
    `Result<PreviewFeatures, Error>`. `ParsedPreview`, `PreviewSource`,
    and `PreviewWarning` are re-exported by `relate`, and
    `Database::preview_warnings(&self) -> &[PreviewWarning]` is added.
  - CLI, Python, WASM, `RELATE_PREVIEW`, and `relate.yaml`: passing an
    unknown preview feature name now warns and continues instead of
    exiting non-zero or raising/throwing an error.
- Stores carrying newer or graduated preview feature names in
  `relate.yaml` open cleanly across engine versions, and statements that
  actually require an unavailable feature still fail at statement
  execution with the normal syntax or disabled-feature error.
- [ADR-0371](./0371-preview-feature-gating.md) and
  [ADR-0719](./0719-store-committed-config-file.md) gain Later
  references notes recording the change from fail-closed unknown preview
  names to warn-and-ignore.
