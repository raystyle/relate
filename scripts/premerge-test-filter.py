#!/usr/bin/env python3
"""The nextest filterset for the merged tree's test round (premerge-check.sh).

Usage: premerge-test-filter.py TREE MERGE_BASE HEAD BASE [--crates]

TREE is the checked-out merged tree, MERGE_BASE the merge base of HEAD and
BASE. Prints one nextest filterset expression, or nothing when no test file
is selected. The selection:

  (a) the test files the pull request changes (MERGE_BASE..HEAD),
  (b) the test files changed on BASE since MERGE_BASE: the tests the pull
      request's own CI never ran against its code,
  (c) with --crates, every unit test of the crates the pull request changes.

A test file maps to a filter by its path: `<crate>/tests/<bin>.rs` is the
binary `<bin>`; `<crate>/tests/<bin>/<mod>.rs` is the tests whose name starts
with `<mod>::` in binary `<bin>`; a test file under `<crate>/src/` is the
tests whose name contains its module path. A file the merge removed is
dropped. A module declared with `#[path]` under another name is not found by
path: its tests run only through (c).
"""

import re
import subprocess
import sys
from pathlib import Path

# A test file: lives under a `tests` directory, or is named like one.
TEST_FILE = re.compile(r"(^|/)(tests?|[^/]*_tests?|tests?_[^/]*|[^/]*_test_[^/]*)(/|\.rs$)")
CRATE_GROUPS = ("relate", "surfaces", "testing", "extensions")


def git(tree: Path, *args: str) -> list[str]:
    out = subprocess.run(["git", "-C", str(tree), *args], check=True, capture_output=True, text=True)
    return [line for line in out.stdout.splitlines() if line]


def changed(tree: Path, old: str, new: str) -> list[str]:
    return git(tree, "diff", "--name-only", "--no-renames", old, new)


def crate_of(path: str) -> str | None:
    parts = path.split("/")
    if len(parts) > 2 and parts[0] in CRATE_GROUPS:
        return "/".join(parts[:2])
    return None


def package_name(tree: Path, crate: str) -> str | None:
    manifest = tree / crate / "Cargo.toml"
    if not manifest.is_file():
        return None
    in_package = False
    for line in manifest.read_text().splitlines():
        if line.startswith("["):
            in_package = line.strip() == "[package]"
        elif in_package:
            m = re.match(r'name\s*=\s*"([^"]+)"', line)
            if m:
                return m.group(1)
    return None


def module_path(parts: list[str]) -> str:
    """`a/b.rs` -> `a::b`; `a/mod.rs` -> `a`."""
    parts = parts[:-1] + [parts[-1].removesuffix(".rs")]
    if parts[-1] in ("mod", "lib", "main"):
        parts = parts[:-1]
    return "::".join(parts)


def filter_for(tree: Path, path: str) -> str | None:
    crate = crate_of(path)
    if crate is None or not path.endswith(".rs") or not (tree / path).is_file():
        return None
    package = package_name(tree, crate)
    if package is None:
        return None
    rest = path[len(crate) + 1 :].split("/")
    if rest[0] == "tests" and len(rest) == 2:
        return f"(package({package}) & binary({rest[1].removesuffix('.rs')}))"
    if rest[0] == "tests" and len(rest) > 2:
        # A directory under tests/ is a test binary only through its
        # main.rs; without one it is a helper module no binary of its own
        # runs, and `main.rs` itself only declares the modules.
        module = module_path(rest[2:])
        if not (tree / crate / "tests" / rest[1] / "main.rs").is_file() or not module:
            return None
        return f"(package({package}) & binary({rest[1]}) & test(/^{module}::/))"
    if rest[0] == "src" and TEST_FILE.search(path) and rest[-1] != "mod.rs":
        module = module_path(rest[1:])
        return f"(package({package}) & kind(lib) & test(~{module}::))" if module else None
    return None


def selected(tree: Path, merge_base: str, head: str, base: str, crates: bool) -> list[str]:
    pr_files = changed(tree, merge_base, head)
    main_files = changed(tree, merge_base, base)
    tests = [p for p in pr_files + main_files if TEST_FILE.search(p)]
    filters = {filter_for(tree, p) for p in tests}
    if crates:
        for crate in {crate_of(p) for p in pr_files} - {None}:
            package = package_name(tree, crate)
            if package:
                filters.add(f"(package({package}) & kind(lib))")
    return sorted(f for f in filters if f)


def main(argv: list[str]) -> int:
    crates = "--crates" in argv
    args = [a for a in argv if a != "--crates"]
    if len(args) != 4:
        print(__doc__, file=sys.stderr)
        return 2
    tree, merge_base, head, base = Path(args[0]), *args[1:]
    print(" | ".join(selected(tree, merge_base, head, base, crates)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
