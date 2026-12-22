#!/usr/bin/env python3
"""Deterministic catalogs the overfit audit checks claims against:

  switches  every RELATE_* environment variable read in the audited crates'
            non-test source, the preview-feature registry rows, the
            OpenOptions fields, and the audited crates' Cargo features
  tests     every #[test] / proptest! fn under the audited crates and
            relate/relate/tests, as `path::fn`, flagged when the name looks
            differential
  adrs      id, title and status from each docs/adr/*.md frontmatter

The ADR catalog reads the frontmatter directly with a YAML-subset reader
(miniyaml.py), not through the `relate` CLI vault: the catalog must run
under `python3 -I` on a bare extract of an old tree, where no vault
ontology is installed and no binary of the matching version exists.

    python3 -I scripts/overfit/catalogs.py --root . --out -
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import miniyaml  # noqa: E402
from prepass import CRATES, source_files  # noqa: E402
from rustscan import match_close, scan  # noqa: E402

DIFFERENTIAL = re.compile(r"differential|equiv|perturb|oracle|vs_|walker|general")
_ENV = re.compile(r'env::var(?:_os)?\s*\(\s*"(RELATE_[A-Z0-9_]+)"')
_PREVIEW_ROW = re.compile(r'\(\s*[A-Z]\w*\s*,\s*"(?:[^"\\]|\\[\s\S])*"\s*,\s*"([a-z0-9][a-z0-9-]*)"\s*,\s*\[')
_TEST_ATTR = re.compile(r"#\s*\[\s*(?:[A-Za-z_]\w*::)*test\s*(?:\([^\]]*\))?\s*\]")
_FN_AFTER = re.compile(r"(?:\s*#\s*\[[^\]]*\])*\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+([A-Za-z_]\w*)")
_FEATURE_KEY = re.compile(r"^([A-Za-z0-9_][A-Za-z0-9_.-]*|\"[^\"]+\")\s*=", re.M)


# env literals are read in the audited crates and in the two crates that
# open the database and hold the config (`RELATE_PATTERN_ENGINE`, ...)
ENV_CRATES = CRATES + ("relate-core", "relate")


def env_switches(root: Path) -> list:
    out = set()
    for _c, _p, path, sc in source_files(root, ENV_CRATES):
        for m in _ENV.finditer(sc.raw):
            if sc.masked[m.start() : m.start() + 1] != " ":
                out.add(m.group(1))
    return sorted(out)


def preview_rows(root: Path) -> list:
    out = set()
    base = root / "relate" / "relate-core" / "src"
    files = sorted(base.glob("preview*.rs")) + sorted(base.glob("preview/*.rs"))
    for p in files:
        if "test" in p.name:
            continue
        sc = scan(p.read_text(encoding="utf-8", errors="replace"))
        out.update(_PREVIEW_ROW.findall(sc.raw))
    return sorted(out)


def open_option_fields(root: Path) -> list:
    p = root / "relate" / "relate" / "src" / "lib.rs"
    if not p.is_file():
        return []
    sc = scan(p.read_text(encoding="utf-8", errors="replace"))
    for it in sc.items:
        if it.kind == "struct" and it.name == "OpenOptions":
            return sorted(it.fields)
    return []


def cargo_features(root: Path) -> list:
    out = []
    for crate in CRATES:
        toml = root / "relate" / crate / "Cargo.toml"
        if not toml.is_file():
            continue
        text = toml.read_text(encoding="utf-8")
        m = re.search(r"^\[features\]\s*$(.*?)(?=^\[|\Z)", text, re.M | re.S)
        if m:
            body = "\n".join(l for l in m.group(1).splitlines() if not l.lstrip().startswith("#"))
            for k in _FEATURE_KEY.findall(body):
                out.append(f"{crate}/{k.strip(chr(34))}")
    return sorted(set(out))


def switches(root: Path) -> list:
    """Typed switch names: env:, preview:, open-option:, feature:."""
    rows = [f"env:{n}" for n in env_switches(root)]
    rows += [f"preview:{n}" for n in preview_rows(root)]
    rows += [f"open-option:{n}" for n in open_option_fields(root)]
    rows += [f"feature:{n}" for n in cargo_features(root)]
    return sorted(rows)


def _test_files(root: Path):
    seen = set()
    for crate in CRATES:
        base = root / "relate" / crate
        for p in sorted(base.rglob("*.rs")):
            if "target" not in p.relative_to(base).parts:
                seen.add(p)
    for p in sorted((root / "relate" / "relate" / "tests").rglob("*.rs")):
        seen.add(p)
    return sorted(seen)


def tests(root: Path) -> list:
    out = {}
    for p in _test_files(root):
        rel = p.relative_to(root).as_posix()
        sc = scan(p.read_text(encoding="utf-8", errors="replace"), blank_tests=False)
        names = set()
        for m in _TEST_ATTR.finditer(sc.masked):
            f = _FN_AFTER.match(sc.masked, m.end())
            if f:
                names.add(f.group(1))
        for m in re.finditer(r"\bproptest!\s*\{", sc.masked):
            end = match_close(sc.masked, m.end() - 1)
            names.update(re.findall(r"\bfn\s+([A-Za-z_]\w*)", sc.masked[m.end() : end]))
        for n in names:
            out[f"{rel}::{n}"] = bool(DIFFERENTIAL.search(n))
    return [{"id": k, "differential": out[k]} for k in sorted(out)]


def adrs(root: Path) -> list:
    out = []
    for p in sorted((root / "docs" / "adr").glob("*.md")):
        m = re.match(r"(\d{4})-", p.name)
        if not m:
            continue
        text = p.read_text(encoding="utf-8", errors="replace")
        row = {"id": f"ADR-{m.group(1)}", "file": p.name, "title": None, "status": None}
        fm = re.match(r"---\n(.*?)\n---\n", text, re.S)
        try:
            data = miniyaml.load(fm.group(1)) if fm else None
        except miniyaml.YamlError as e:
            data = None
            row["frontmatter_error"] = str(e)[:80]
        if isinstance(data, dict):
            row["title"] = data.get("title")
            row["status"] = data.get("status")
        if row["title"] is None:
            h = re.search(r"^#\s+(?:\d+[.:]\s*)?(.+)$", text, re.M)
            row["title"] = h.group(1).strip() if h else None
        out.append(row)
    return out


def build(root: Path) -> dict:
    return {"schema": 1, "switches": switches(root), "tests": tests(root), "adrs": adrs(root)}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", default=str(Path(__file__).resolve().parents[2]), help="tree to read (default: this checkout)")
    ap.add_argument("--out", default="-", help="JSON output file, or - for stdout (default)")
    a = ap.parse_args(argv)
    if not (Path(a.root) / "relate").is_dir():
        print(f"catalogs: {a.root} has no relate/ directory", file=sys.stderr)
        return 2
    text = json.dumps(build(Path(a.root)), indent=1, sort_keys=True, ensure_ascii=True) + "\n"
    if a.out == "-":
        sys.stdout.write(text)
    else:
        Path(a.out).write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
