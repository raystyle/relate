---
type: adr
area: engine
claim: dc3c12248c7b9c36f466031e4ef379fc02aaf665
date: 2026-12-11
deciders: the maintainers
name: 0896-a-store-names-its-folder-codec
status: accepted
tags:
  - clients
  - extensions
  - ffi
  - python
  - security
  - storage
  - wasm
title: A store names its folder codec, and every native surface resolves it through one process-wide codec provider that runs installed codecs at least privilege
REFERENCES:
  - "[[adr/0429-cli-extension-registry]]"
  - "[[adr/0431-cli-extension-distribution]]"
  - "[[adr/0834-folder-codec-extensions]]"
  - "[[adr/0837-folder-codec-commit-gate-and-ontology]]"
  - "[[adr/0863-folder-codec-file-selection-and-spec-mappings]]"
  - "[[adr/0877-markdown-is-the-built-in-folder-codec]]"
---

# ADR-0896: A store names its folder codec, and every native surface resolves it through one process-wide codec provider that runs installed codecs at least privilege

## Context

The folder codec seam ([ADR-0834](./0834-folder-codec-extensions.md)) is
in the engine, and the built-in markdown codec
([ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)) works on
every surface. An installed codec needs a process to run it, and every
native surface — the CLI and the network servers it runs, the Python
module, the C ABI and the clients that wrap it — must reach it the same
way. A store's codec identity also lives only in the sidecar, which is not
committed, so a fresh clone of a folder repository opens only when the
caller already knows its codec. And the child is code running on behalf of
whoever opens the store: it must run with no more than it needs.

## Decision

1. **The store names its codec.** `relate.yaml`'s `folder.codec`
   ([ADR-0837](./0837-folder-codec-commit-gate-and-ontology.md) §2) is the
   codec's name, or a map of the name and a pin: a semver `version`
   requirement and a `sha256` of the executable. It has one spelling —
   `markdown.codec` is refused as an unknown key. `markdown` names the
   built-in codec and takes no pin; any other built-in snapshot codec name
   refuses. A declared codec binds the store: a requested codec (flag,
   environment or open option) must be the one it opens as, a sidecar
   recording another codec refuses, and a codec supplied through
   `OpenOptions` or resolved by the provider must carry the declared name
   and meet the version requirement — each refusal naming both codecs.
   Without the key a store opens as before: by its sidecar's codec, else
   by the caller's request.
2. **The engine asks one provider.** The public crate gains
   `CodecProvider`, resolving a name, pin and settings to a `FolderCodec`,
   and a process installs at most one, once (a second install hands its
   provider back). An open that supplies no codec resolves the declared
   codec — else, with nothing requested, the recorded one — before it
   leases anything: built-ins first, then the provider. No provider, or one
   that cannot resolve the name, refuses with a typed error naming the
   codec — never a fallback. The engine never checks the `sha256` pin
   itself: the provider digests what it will run, and a codec an embedder
   supplies bypasses provider and digest alike — the embedder vouches for
   it. The engine stays process-free.
3. **One provider for every native surface.** The surface crate
   `relate-codec-host` holds the registry lookup and the bridge over
   `relate-codec/1` — a child's spawn, deadlines and restarts. The CLI
   registers it at start, the Python module at import, the C ABI library
   at its first path open, so every C ABI client and every network surface
   the CLI serves gets it with no API change. The CLI still resolves the
   codec it is asked for before the open, so its refusals and exit codes
   stay as they were. The lookup walks only codec packages: a package of
   another kind, or one whose manifest is missing, over 1 MiB or not a JSON
   object, is skipped, so a broken command extension never blocks an open,
   while a malformed codec manifest or a format two codecs claim still
   refuses. Each surface resolves its config directory once, when it
   registers; the walk runs afresh at every resolve. The registry, install
   verbs and trust tiers stay those of
   [ADR-0429](./0429-cli-extension-registry.md) and
   [ADR-0431](./0431-cli-extension-distribution.md).
4. **A store names a codec; it never supplies one.** Nothing inside a
   store is executed: the provider runs only a package the user installed
   and trusted, and the pin keeps a different binary under the same name
   from opening the store.
5. **WASM refuses.** A browser host runs no child process, so the WASM
   surface has no provider, and a store naming a codec that is not built in
   refuses the open there, naming the codec and the surface.
6. **Markdown resolves before the provider.** The built-in codec needs no
   provider on any surface, WASM included, and keeps its stores, files and
   settings ([ADR-0877](./0877-markdown-is-the-built-in-folder-codec.md)).
   Because it is written on the same trait, shipping it as an extension
   later is a packaging change, not a seam change.
7. **The provider runs an installed codec at least privilege.** Hidden
   files reach a codec only when it opts in, and its declared view names
   are checked at the handshake
   ([ADR-0863](./0863-folder-codec-file-selection-and-spec-mappings.md)).
   Before every spawn, the executable, resolved through its links, must
   lie inside its package directory; on unix the extensions directory, the
   package directory and the executable must be writable by no group or
   other account and owned by the user or root. The version pin is checked
   against the manifest before the first spawn, and the `sha256` pin over
   the resolved file before every spawn, which runs that resolved path.
   The child starts with an allowlisted environment (path, home, locale and
   temp variables), in its package directory, as the leader of its own
   process group, which is killed whole before the child is reaped when a
   session breaks. A call has a deadline; a respawned child must declare
   what the first one did; a codec that restarts too often within a window
   fails the store until it is reopened. Answers are capped in bytes and
   values. Refusals name the package and its version, never a host path,
   and the child's stderr never reaches an error a remote client may read.

## Alternatives considered

- **A provider per open in `OpenOptions`.** Every client API and the C ABI
  would grow a codec parameter for what is a property of the machine.
- **The engine spawns codec processes itself.** It would link the wire and
  process management and stop being WASM-safe.
- **Packages shipped inside the store.** Opening a cloned repository would
  run code it carries.
- **The sidecar's identity alone.** `.relate/` is not committed, so a clone
  carries no codec identity.
- **A full registry walk at open.** One broken command extension would
  close every folder store on the machine.
- **WASM-compiled or host-language codecs now.** Deferred: a later
  decision can register a provider there without changing this seam.

## Consequences

- Python, JavaScript, Java, Go, Swift and .NET open extension-codec stores
  once the codec is installed; each surface's spec names the provider and
  the refusal.
- A folder repository opens by its path alone, its codec declared in a
  committed file.
- The CLI loses its private bridge; network surfaces resolve the codec the
  store names instead of opening without one.
- One residual race stays: a file swapped between the checks and the exec
  by an account that can already write the owner-only package directory.
