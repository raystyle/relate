---
type: adr
area: engine
claim: ee776b24f5f28b41fec2b43e2945e80760e01d8f
date: 2026-12-07
deciders: the maintainers
name: 0806-vault-label-keys
status: accepted
tags:
  - security
  - storage
title: Vault label keys — a file that carries a keyed label mirrors that label's key
REFERENCES:
  - "[[adr/0406-markdown-vault-snapshot-codec]]"
  - "[[adr/0647-vault-identity-fold-composes-to-nfc]]"
  - "[[adr/0649-vault-committed-ontology-file]]"
---

# 0806: Vault label keys — a file that carries a keyed label mirrors that label's key

## Context

ADR-0406 §2's identity rule — the key property mirrors the filename,
and `(label, key value)` is unique — is enforced only for a file's
directory label. The `labels:` frontmatter key adds labels with no key
validation and no uniqueness: a file in any directory can carry a
walked label whose key property disagrees with its filename, or repeat
an identity a directory file already owns, and the vault opens. The
forged identity is not inert — a wikilink naming it stubs a second
carrier beside the file that claims it, and the checkpoint renders the
claim back — so an untrusted file mints nodes under a label it holds
no file in.

## Decision

One rule — the file is the identity — over every label a file carries:

- An extra label resolves through the vault's identity fold
  ([ADR-0647](./0647-vault-identity-fold-composes-to-nfc.md)) to the
  walked spelling of the label directory it claims; the claim carries
  that label's key property — from the resolved per-label key map,
  learned, inferred, or declared by the committed ontology
  ([ADR-0649](./0649-vault-committed-ontology-file.md)) — through the
  same mirror validation the directory label's own key crosses: a
  present value must sanitize to the file's name segment, a missing
  one takes it. The enforced set mirrors the checkpoint's census rule
  — every graph primary owns its directory after the checkpoint —
  forward-looking on both sides: at load, a claim is enforced when its
  label is walked or carried by a wikilink stub, a second stage after
  the link pass (the earliest moment the stub-carried set exists)
  validating the claim against the key property the stub itself
  carries; at checkpoint, every census primary's claims are enforced.
  A label neither walked nor stub-carried is a forward declaration and
  stays unenforced on both sides; a key's identity namespace is its
  label directory.
- `(label, key value)` is unique across every carrier — directory
  files, claims, and the wikilink stubs the link pass materializes;
  a duplicate refuses the open naming both carriers.
- A full-form wikilink onto a claimed identity of a walked label
  refuses naming the link file and the claimer, never stubs a second
  carrier; a stub-carried label's links resolve through ADR-0406 §2's
  substitution, and a stub the pass materializes over a claim is the
  duplicate refusal above. A directory file's identity still resolves
  through its own namespace.
- The checkpoint mirrors: a node carrying a keyed label must already
  hold that label's key, sanitizing to the planned filename — the load
  fills a missing key, the checkpoint refuses one (the primary
  precedent: a committed graph must reopen) — and the same uniqueness
  holds over the planned nodes, refused by the plan.

## Alternatives considered

- **Forbid extra labels on keyed labels** — rejected: cross-directory
  labelling is grammar the converted vaults rely on; the identity rule
  extends to it instead of banning it.
- **Resolve a link onto a claim to the claiming node** — rejected: a
  walked label's namespace is primary-owned; substituting the claimer
  is the label-claim hijack the container-rewire fix removed. The link
  refuses.
- **Enforce at row install through engine key constraints** —
  rejected: the vault is the identity source; the codec owns the rule
  at its own acquisition paths — the load, the stub materializer, and
  the checkpoint plan.

## Consequences

An honest claim round-trips: the load's inserted key renders at the
next checkpoint and the cycle reopens identically — a claim on a
link-stubbed label included, whose checkpoint materializes the stub's
label directory and whose next open walks it, the claim validating on
both sides. A vault edited to claim a keyed label without its key —
or over another carrier's identity, a stub's included — refuses the
open naming the files (or the carrier); a graph claiming one
refuses the checkpoint naming the nodes. Extra-label spellings are
carried verbatim, never canonicalized in node rows; only their claims
join the label's namespace, through the fold.
