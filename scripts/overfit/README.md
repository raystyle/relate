# Overfit audit tools

The deterministic half of the periodic overfit audit decided by ADR-1010
(point 6). No model, no network, no clock: the same tree gives the same
bytes. Research tools, not gates (`docs/testing/verification-gates.md`).

| Tool | Usage | Output |
| --- | --- | --- |
| `prepass.py` | `python3 -I scripts/overfit/prepass.py [--root DIR] [--out FILE\|-]` | JSON: `summary` per detector, `candidates` sorted by detector, id, kind |
| `catalogs.py` | `python3 -I scripts/overfit/catalogs.py [--root DIR] [--out FILE\|-]` | JSON: `switches`, `tests`, `adrs` |
| `verify.py` | `python3 -I scripts/overfit/verify.py INVENTORY [--root DIR] [--catalogs FILE] [--base INVENTORY] [--strict]` | GONE / UNVERIFIED / OK sets; exit 2 on malformed input, 1 with `--strict` on any GONE/UNVERIFIED |

`--root` is a checkout or an extract holding the audited crates
(`relate/relate-{executor,planner,storage,write-local,front}`), plus
`docs/adr` for the ADR catalog; it defaults to this checkout. `--out -` (the
default) writes to stdout.

Candidate id: `crate:path-under-src::symbol`, the symbol being the
enclosing item (`Type::method`, `CONST`, `Enum::Variant`); the line is in
`evidence`, never in the id. Detectors: D1 benchmark/dataset names, D2 rung
vocabulary, D3 `PropCmp`/`BatchPred`, D4 threshold literals and numeric
consts, D5 fixed key sets (a const `[&str; N]` beside an enum variant or
struct whose fields are those keys), D6 enum variants with named fields
constructed at exactly one site, D7 size pins.

Scope: non-test `src` of the five crates. A path with `test` in any
component is test code, and so is a module a parent declares under
`#[cfg(test)] mod x;`; inline `#[cfg(test)]` modules are blanked before
detection. Comments are scanned by D1 and D2 (the wording is the signal).

Determinism rules: stdlib only; no clock, environment or network reads;
files visited in sorted order; JSON written with sorted keys; no
`__pycache__` (bytecode writing is off). Run with `-I`: the scripts put
their own directory on `sys.path` explicitly.

The ADR catalog reads `docs/adr/*.md` frontmatter directly, not through
the `relate` CLI vault: it must run under `-I` on an extract of an old
tree, where no matching binary or vault ontology exists. On the current
tree the status counts equal the vault's (`MATCH (a:adr)` over the markdown
store).

The scripts contain no Linear code and call nothing in
`.agents/skills/stellar-review/tools/linear_queue.py`. Its `--team-key`
defaults to `LABS`, a retired key: the later filing step must pass
`--team-key REL8` to `linear_queue.py`.
