#!/usr/bin/env python3
"""Verify a specialisations inventory against a tree and the catalogs.

For each entry: the symbol named by its id must exist in the file at that
path (GONE when not); its `adr`, `switch` and `differential_test` values
must be members of the catalogs, or `none` (UNVERIFIED when not); a status
that claims a switch or a test must name a verified one. Prints the three
sets sorted. An entry missing from `--base` that still exists in the tree
is UNVERIFIED: omission never removes. Exit 0 when the input is well
formed (1 with --strict when any entry is GONE or UNVERIFIED), 2 when
malformed.

    python3 -I scripts/overfit/verify.py docs/verification/specialisations.yaml --root .
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import catalogs  # noqa: E402
import miniyaml  # noqa: E402
from rustscan import scan  # noqa: E402

KINDS = ("storage-form", "rung", "threshold", "constant", "name-match", "bench-shape")
STATUSES = ("open", "switchable", "tested", "switchable+tested", "removed")
NEEDS_SWITCH = ("switchable", "switchable+tested")
NEEDS_TEST = ("tested", "switchable+tested")
_ID = re.compile(r"^([a-z][a-z0-9-]*):([^:\s]+\.rs)::(\S+)$")


class Malformed(Exception):
    pass


def load_inventory(path: Path) -> list:
    try:
        text = path.read_text(encoding="utf-8")
        data = json.loads(text) if text.lstrip()[:1] in ("{", "[") else miniyaml.load(text)
    except (OSError, ValueError) as e:  # YamlError and JSONDecodeError are ValueErrors
        raise Malformed(f"{path}: {e}")
    if not isinstance(data, dict) or "entries" not in data:
        raise Malformed(f"{path}: top level must be a mapping with `entries:`")
    entries = data["entries"] if data["entries"] is not None else []
    if not isinstance(entries, list):
        raise Malformed(f"{path}: `entries` must be a list")
    seen, problems = set(), []
    for i, e in enumerate(entries):
        where = f"entries[{i}]"
        if not isinstance(e, dict):
            problems.append(f"{where}: not a mapping")
            continue
        for k in ("id", "kind", "status"):
            if not isinstance(e.get(k), str) or not e[k]:
                problems.append(f"{where}: missing `{k}`")
        if isinstance(e.get("id"), str):
            if not _ID.match(e["id"]):
                problems.append(f"{where}: id {e['id']!r} is not crate:path-under-src::symbol")
            if e["id"] in seen:
                problems.append(f"{where}: duplicate id {e['id']!r}")
            seen.add(e["id"])
        if e.get("kind") not in KINDS and isinstance(e.get("kind"), str):
            problems.append(f"{where}: kind {e['kind']!r} not one of {', '.join(KINDS)}")
        if e.get("status") not in STATUSES and isinstance(e.get("status"), str):
            problems.append(f"{where}: status {e['status']!r} not one of {', '.join(STATUSES)}")
    if problems:
        raise Malformed("\n".join(problems))
    return entries


def _symbols(root: Path, crate: str, rel: str):
    p = root / "relate" / crate / "src" / rel
    if not p.is_file():
        return None
    return {it.symbol for it in scan(p.read_text(encoding="utf-8", errors="replace"), blank_tests=False).items}


def _norm_adr(v) -> str:
    s = str(v).strip()
    m = re.fullmatch(r"(?:adr-?)?(\d{4})", s, re.I)
    return f"ADR-{m.group(1)}" if m else s


def _values(v) -> list:
    if v is None:
        return []
    return [str(x) for x in v] if isinstance(v, list) else [str(v)]


def check_entry(root: Path, e: dict, cat: dict) -> tuple:
    """(set name, reason) for one entry."""
    crate, rel, symbol = _ID.match(e["id"]).groups()
    syms = _symbols(root, crate, rel)
    present = syms is not None and symbol in syms
    if e["status"] == "removed":
        return ("OK", "removed and gone") if not present else ("UNVERIFIED", "status removed but the symbol still exists")
    if not present:
        return ("GONE", "file missing" if syms is None else "symbol missing")
    bad = []
    adrs = {a["id"]: a for a in cat["adrs"]}
    for v in _values(e.get("adr")):
        if v == "none":
            continue
        a = adrs.get(_norm_adr(v))
        if a is None:
            bad.append(f"adr {v} not in catalog")
        elif e.get("adr_status") is not None and a["status"] != e["adr_status"]:
            bad.append(f"adr_status {e['adr_status']} but {a['id']} is {a['status']}")
    switches = set(cat["switches"])
    sw = [v for v in _values(e.get("switch")) if v != "none"]
    for v in sw:
        if v not in switches:
            bad.append(f"switch {v} not in catalog")
    ids = {t["id"] for t in cat["tests"]}
    bare = {}
    for t in ids:
        bare.setdefault(t.rsplit("::", 1)[1], []).append(t)
    dt = [v for v in _values(e.get("differential_test")) if v != "none"]
    for v in dt:
        if v not in ids and len(bare.get(v, [])) != 1:
            bad.append(f"differential_test {v} not in catalog")
    if e["status"] in NEEDS_SWITCH and not sw:
        bad.append(f"status {e['status']} but no switch")
    if e["status"] in NEEDS_TEST and not dt:
        bad.append(f"status {e['status']} but no differential_test")
    return ("UNVERIFIED", "; ".join(bad)) if bad else ("OK", "")


def verify(root: Path, entries: list, cat: dict, base: list = None) -> dict:
    sets = {"GONE": [], "UNVERIFIED": [], "OK": []}
    for e in entries:
        name, why = check_entry(root, e, cat)
        sets[name].append((e["id"], why))
    if base is not None:
        have = {e["id"] for e in entries}
        for e in base:
            if e["id"] not in have:
                crate, rel, symbol = _ID.match(e["id"]).groups()
                syms = _symbols(root, crate, rel)
                if syms is not None and symbol in syms:
                    sets["UNVERIFIED"].append((e["id"], "dropped from the inventory but the symbol still exists"))
    return {k: sorted(v) for k, v in sets.items()}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("inventory", help="inventory YAML or JSON")
    ap.add_argument("--root", default=str(Path(__file__).resolve().parents[2]), help="tree to check against (default: this checkout)")
    ap.add_argument("--catalogs", help="catalogs JSON from catalogs.py (default: built from --root)")
    ap.add_argument("--base", help="the previous inventory: an entry it has that this one lacks must be GONE from the tree")
    ap.add_argument("--strict", action="store_true", help="exit 1 when any entry is GONE or UNVERIFIED")
    a = ap.parse_args(argv)
    try:
        entries = load_inventory(Path(a.inventory))
        base = load_inventory(Path(a.base)) if a.base else None
        cat = json.loads(Path(a.catalogs).read_text()) if a.catalogs else catalogs.build(Path(a.root))
    except Malformed as e:
        print(f"verify: malformed input\n{e}", file=sys.stderr)
        return 2
    except (OSError, ValueError) as e:
        print(f"verify: {e}", file=sys.stderr)
        return 2
    sets = verify(Path(a.root), entries, cat, base)
    for name in ("GONE", "UNVERIFIED", "OK"):
        print(f"{name} ({len(sets[name])})")
        for i, why in sets[name]:
            print(f"  {i}" + (f"  -- {why}" if why else ""))
    return 1 if a.strict and (sets["GONE"] or sets["UNVERIFIED"]) else 0


if __name__ == "__main__":
    sys.exit(main())
