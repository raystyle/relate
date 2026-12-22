#!/usr/bin/env python3
"""Deterministic overfit pre-pass: scans the non-test source of the audited
crates and lists specialisation candidates by detector (D1-D7). No model,
no network, no clock: the same tree gives the same bytes.

    python3 -I scripts/overfit/prepass.py --root . --out -
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import detectors as d  # noqa: E402
import detectors_shape as ds  # noqa: E402
from rustscan import enclosing, scan  # noqa: E402

CRATES = ("relate-executor", "relate-planner", "relate-storage", "relate-write-local", "relate-front")
EXCERPT_MAX = 160

# detector id -> (function over a Scan, one-line meaning)
PER_FILE = {
    "D1": (d.d1_bench_names, "benchmark/dataset names"),
    "D2": (d.d2_rung_vocabulary, "rung / fast-path vocabulary"),
    "D3": (d.d3_predicate_subsets, "predicate-subset types"),
    "D4": (lambda sc: d.d4_numeric_consts(sc) + d.d4_threshold_comparisons(sc), "threshold literals and numeric consts"),
    "D5": (ds.d5_key_sets, "fixed key sets"),
    "D7": (d.d7_size_pins, "size pins"),
}
DETECTORS = ("D1", "D2", "D3", "D4", "D5", "D6", "D7")


_TEST_WORD = re.compile(r"(?:^|_)tests?(?:_|$)")


def is_test_path(rel: Path) -> bool:
    """A path is test code when a component (directory or file stem) has
    `test` or `tests` as a whole underscore-separated word: `tests/`,
    `kernels_tests/`, `foo_tests.rs`, `test_utils.rs`, `tests_reset.rs` —
    not `shortest/` or `latest.rs`."""
    return any(_TEST_WORD.search(Path(part).stem) for part in rel.parts)


def _declared_test_files(base: Path, rel: Path, names: list) -> list:
    """Paths (relative to src) of the out-of-line modules a file declares
    under `#[cfg(test)] mod x;`: `x.rs` and `x/mod.rs` beside it (or under
    `<stem>/` when the file is not a mod.rs/lib.rs/main.rs)."""
    here = rel.parent if rel.name in ("mod.rs", "lib.rs", "main.rs") else rel.parent / rel.stem
    return [here / f"{n}.rs" for n in names] + [here / n / "mod.rs" for n in names]


def source_files(root: Path, crates=CRATES):
    """(crate, path-under-src, absolute path, scan) for every non-test .rs
    file: test-named paths are excluded, and so is every out-of-line module
    a parent declares under `#[cfg(test)]` (with the files below it);
    inline `#[cfg(test)]` modules are blanked inside each scan."""
    for crate in crates:
        src = root / "relate" / crate / "src"
        if not src.is_dir():
            continue
        scans, declared = {}, set()
        for p in sorted(src.rglob("*.rs")):
            rel = p.relative_to(src)
            if is_test_path(rel):
                continue
            scans[rel] = (p, scan(p.read_text(encoding="utf-8", errors="replace")))
            declared.update(_declared_test_files(src, rel, scans[rel][1].test_mods))
        dead = {x.with_suffix("") if x.name != "mod.rs" else x.parent for x in declared}
        for rel, (p, sc) in sorted(scans.items()):
            stem = rel.with_suffix("") if rel.name != "mod.rs" else rel.parent
            if any(stem == d or d in stem.parents for d in dead):
                continue
            yield crate, rel.as_posix(), p, sc


def _candidate(det, crate, path, symbol, kind, sc, off, hits=1):
    line = sc.line_of(off)
    text = " ".join(sc.line_text(off).split())
    return {
        "id": f"{crate}:{path}::{symbol}",
        "detector": det,
        "kind": kind,
        "excerpt": text[:EXCERPT_MAX],
        "evidence": {"file": f"relate/{crate}/src/{path}", "line": line, "hits": hits},
    }


def _merge(rows):
    """One candidate per (detector, id): kinds joined, hits summed, the
    first (lowest-offset) evidence kept."""
    merged = {}
    for off, kinds, cand in rows:
        key = (cand["detector"], cand["id"])
        cur = merged.get(key)
        if cur is None:
            cand["_kinds"] = set(kinds)
            merged[key] = cand
        else:
            cur["_kinds"] |= set(kinds)
            cur["evidence"]["hits"] += cand["evidence"]["hits"]
    out = []
    for cand in merged.values():
        cand["kind"] = "+".join(sorted(cand.pop("_kinds")))
        out.append(cand)
    return out


def run(root: Path) -> dict:
    rows = {det: [] for det in DETECTORS}
    scans = {}
    nfiles = 0
    for crate, path, _p, sc in source_files(root):
        nfiles += 1
        scans[(crate, path)] = sc
        for det, (fn, _) in PER_FILE.items():
            for h in fn(sc):
                sym = h.sym or enclosing(sc, h.off)
                rows[det].append((h.off, [h.kind], _candidate(det, crate, path, sym, h.kind, sc, h.off)))
    defs = {}
    for (crate, path), sc in sorted(scans.items()):
        for enum, var, it in ds.named_field_variants(sc):
            defs[(enum, var)] = (crate, path, it)
    sites = {k: [] for k in defs}
    for (crate, path), sc in sorted(scans.items()):
        for enum, var, off in ds.constructions(sc, set(defs)):
            sites[(enum, var)].append((crate, path, off))
    for (enum, var), (crate, path, it) in sorted(defs.items()):
        if len(sites[(enum, var)]) == 1:
            sc = scans[(crate, path)]
            c = _candidate("D6", crate, path, it.symbol, "single-constructor-variant", sc, it.start)
            sc_crate, sc_path, sc_off = sites[(enum, var)][0]
            c["evidence"]["site"] = f"relate/{sc_crate}/src/{sc_path}:{scans[(sc_crate, sc_path)].line_of(sc_off)}"
            rows["D6"].append((it.start, ["single-constructor-variant"], c))
    cands, summary = [], {}
    for det in DETECTORS:
        merged = _merge(rows[det])
        summary[det] = {"candidates": len(merged), "hits": sum(c["evidence"]["hits"] for c in merged)}
        cands.extend(merged)
    cands.sort(key=lambda c: (c["detector"], c["id"], c["kind"]))
    return {"schema": 1, "crates": list(CRATES), "files_scanned": nfiles, "summary": summary, "candidates": cands}


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", default=str(Path(__file__).resolve().parents[2]), help="tree to scan (default: this checkout)")
    ap.add_argument("--out", default="-", help="JSON output file, or - for stdout (default)")
    a = ap.parse_args(argv)
    root = Path(a.root)
    if not (root / "relate").is_dir():
        print(f"prepass: {root} has no relate/ directory", file=sys.stderr)
        return 2
    text = json.dumps(run(root), indent=1, sort_keys=True, ensure_ascii=True) + "\n"
    if a.out == "-":
        sys.stdout.write(text)
    else:
        Path(a.out).write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
