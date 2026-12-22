#!/usr/bin/env python3
"""Release dry-run, package legs: the Python sdist and the npm packages.

Assembles what the release would upload for PyPI (the `relate-db` sdist) and
npm (`@relate/relate` plus its five platform packages) and checks the
contents, without publishing and without compiling the engine:

  sdist  `maturin sdist`, `twine check`, then the archive must carry the
         library skill, LICENSE and README, and every path dependency of
         relate-python (taken from the repo's cargo metadata, not from the
         sdist), and `cargo metadata` must resolve the unpacked workspace
         (an sdist that omits a path dependency cannot build, which pip only
         finds at install time)
  npm    `npm pack --dry-run --json` of the main package: every file its
         `files` list names plus the library skill is in the tarball; every
         `optionalDependencies` entry points at a directory whose
         package.json carries that name and an os/cpu pair matching it

Usage: python3 scripts/release_dryrun_packages.py [sdist|npm|all]
Env:   CARGO (default `cargo`; the unpacked sdist has no toolchain pin, so
       the caller's default must be the repo's). Needs python3, maturin, twine, cargo (sdist) and npm (npm) on
       PATH. Output is TAP-style, one line per check.
Covers release-pipeline bugs of the packaging stage (a published artifact
missing a file or a path dependency).
"""

from __future__ import annotations

import json
import remediation
import os
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from typing import NamedTuple

ROOT = Path(__file__).resolve().parent.parent
PY_DIR = ROOT / "surfaces" / "relate-python"
JS_DIR = ROOT / "clients" / "javascript"
SKILL_SUFFIX = ".agents/skills/relate/SKILL.md"
SDIST_REQUIRED = ("LICENSE", "README.md", "Cargo.toml", "Cargo.lock", "pyproject.toml")
CARGO = os.environ.get("CARGO", "cargo")


class Check(NamedTuple):
    name: str
    problems: list[str]


def run(cmd: list[str], cwd: Path) -> str:
    done = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    if done.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)} failed: {done.stderr.strip()[-400:]}")
    return done.stdout


def sdist_top(names: list[str]) -> str:
    """The archive's one top-level directory; an empty archive is a failure."""
    if not names:
        raise RuntimeError("the sdist is empty")
    return names[0].split("/")[0]


def sdist_problems(names: list[str], workspace_members: list[str]) -> list[str]:
    """What an sdist's member list lacks. `names` carry the archive's top directory."""
    top = sdist_top(names)
    present = set(names)
    problems = [f"missing {need}" for need in SDIST_REQUIRED if f"{top}/{need}" not in present]
    if not any(n.endswith(SKILL_SUFFIX) for n in names):
        problems.append(f"missing the library skill ({SKILL_SUFFIX})")
    for member in workspace_members:
        if f"{top}/{member}/Cargo.toml" not in present:
            problems.append(f"workspace member {member} is not in the sdist")
    return problems


def python_closure_dirs() -> list[str]:
    """Repo-relative directories of relate-python and every path dependency it
    builds against (normal and build edges, transitively), from the repo's own
    cargo metadata: what the sdist must carry for pip to build it."""
    meta = json.loads(run([CARGO, "metadata", "--no-deps", "--format-version", "1"], ROOT))
    by_dir = {str(Path(p["manifest_path"]).parent): p for p in meta["packages"]}
    todo = [str(PY_DIR)]
    seen: set[str] = set()
    while todo:
        directory = todo.pop()
        if directory in seen:
            continue
        seen.add(directory)
        if directory not in by_dir:
            raise RuntimeError(f"path dependency {directory} is outside the workspace")
        for dep in by_dir[directory]["dependencies"]:
            if dep.get("path") and dep.get("kind") != "dev":
                todo.append(dep["path"])
    return sorted(str(Path(d).relative_to(ROOT)) for d in seen)


def check_sdist(work: Path) -> list[Check]:
    out = work / "sdist"
    run(["maturin", "sdist", "--out", str(out)], PY_DIR)
    archive = next(out.glob("*.tar.gz"))
    run(["twine", "check", "--strict", str(archive)], work)  # a non-zero exit raises
    checks = [Check("twine check --strict accepts the sdist", [])]
    with tarfile.open(archive) as tar:
        names = tar.getnames()
        tar.extractall(work / "unpacked", filter="data")
    top = work / "unpacked" / sdist_top(names)
    members = python_closure_dirs()
    problems = sdist_problems(names, members)
    checks.append(Check("the sdist carries the skill, licence, lockfile and every path dependency of relate-python", problems))
    try:
        run([CARGO, "metadata", "--format-version", "1", "--manifest-path", str(top / "Cargo.toml")], work)
        resolved: list[str] = []
    except RuntimeError as err:
        resolved = [str(err)]
    checks.append(Check("cargo resolves the unpacked sdist workspace, path dependencies included", resolved))
    return checks


def npm_problems(pack: dict, package_json: dict, platforms: dict[str, dict]) -> list[str]:
    """What the main npm tarball and its platform packages lack."""
    problems: list[str] = []
    packed = {f["path"] for f in pack["files"]}
    for entry in package_json.get("files", []):
        if entry not in packed:
            problems.append(f"files entry {entry} is not in the tarball")
    if SKILL_SUFFIX not in packed:
        problems.append(f"missing the library skill ({SKILL_SUFFIX})")
    optional = package_json.get("optionalDependencies", {})
    if not optional:
        problems.append("no optionalDependencies: no platform package would install")
    for name in optional:
        meta = platforms.get(name)
        if meta is None:
            problems.append(f"{name}: its directory has no package.json carrying that name")
            continue
        suffix = name.rsplit("-", 2)
        want_os, want_cpu = suffix[-2], suffix[-1]
        if meta.get("os") != [want_os] or meta.get("cpu") != [want_cpu]:
            problems.append(f"{name}: os/cpu {meta.get('os')}/{meta.get('cpu')} does not match its name")
    return problems


def check_npm() -> list[Check]:
    pack = json.loads(run(["npm", "pack", "--dry-run", "--json"], JS_DIR))[0]
    package_json = json.loads((JS_DIR / "package.json").read_text())
    platforms: dict[str, dict] = {}
    for name, spec in package_json.get("optionalDependencies", {}).items():
        manifest = JS_DIR / spec.removeprefix("file:") / "package.json"
        if manifest.is_file():
            meta = json.loads(manifest.read_text())
            if meta.get("name") == name:
                platforms[name] = meta
    return [Check("the @relate/relate tarball and its five platform packages are complete", npm_problems(pack, package_json, platforms))]


def main(argv: list[str]) -> int:
    which = argv[1] if len(argv) > 1 else "all"
    if which not in ("sdist", "npm", "all"):
        print("usage: release_dryrun_packages.py [sdist|npm|all]", file=sys.stderr)
        return 2
    checks: list[Check] = []
    with tempfile.TemporaryDirectory(prefix="relate-dryrun-packages-") as tmp:
        try:
            if which in ("sdist", "all"):
                checks += check_sdist(Path(tmp))
            if which in ("npm", "all"):
                checks += check_npm()
        except RuntimeError as err:
            checks.append(Check("assembly", [str(err)]))
    failed = 0
    for n, check in enumerate(checks, 1):
        failed += bool(check.problems)
        print(f"{'not ok' if check.problems else 'ok'} {n} - {check.name}")
        for problem in check.problems:
            print(f"#   {problem}")
    print(f"1..{len(checks)}")
    print(f"# pass {len(checks) - failed}, fail {failed} (of {len(checks)})")
    if failed:
        remediation.emit(
            "release dry-run, package contents leg",
            "ADR-0970: the sdist and the npm tarballs must contain what users install; a missing file ships a broken package.",
            "Fix what the failing line names in the shipped artifact or the release pipeline (installer, package contents, sdist); the dry run exists so a broken release is found before the tag.",
            "a file that is meant to leave the package is an ADR-worthy change: ask the human driver; never trim the check.",
        )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
