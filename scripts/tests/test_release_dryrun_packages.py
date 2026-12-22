#!/usr/bin/env python3
"""Tests for scripts/release_dryrun_packages.py: the sdist and npm checks.

Each check is a pure function over the archive's member list or the npm pack
report; the seeded violations are the canaries (a dropped skill, a dropped
path dependency, a platform package whose name and os/cpu disagree). The
assembly itself (maturin, twine, npm) runs in the CI lane.

Run: python3 scripts/tests/test_release_dryrun_packages.py
"""

from __future__ import annotations

import shutil
import sys
import unittest

from script_loader import ROOT, load

mod = load("release_dryrun_packages", ROOT / "scripts" / "release_dryrun_packages.py")

TOP = "relate_db-1.0.0"
SDIST = [f"{TOP}/{n}" for n in (
    "LICENSE", "README.md", "Cargo.toml", "Cargo.lock", "pyproject.toml",
    "python/relate/.agents/skills/relate/SKILL.md", "relate/relate-core/Cargo.toml",
)]


class SdistProblems(unittest.TestCase):
    def test_a_complete_sdist_has_none(self):
        self.assertEqual(mod.sdist_problems(SDIST, ["relate/relate-core"]), [])

    def test_a_missing_skill_is_named(self):
        names = [n for n in SDIST if "SKILL" not in n]
        self.assertTrue(any("library skill" in p for p in mod.sdist_problems(names, [])))

    def test_a_missing_path_dependency_is_named(self):
        problems = mod.sdist_problems(SDIST, ["relate/relate-core", "relate/relate-gone"])
        self.assertEqual(problems, ["workspace member relate/relate-gone is not in the sdist"])

    def test_a_missing_licence_is_named(self):
        names = [n for n in SDIST if not n.endswith("LICENSE")]
        self.assertEqual(mod.sdist_problems(names, []), ["missing LICENSE"])


def pack(*paths: str) -> dict:
    return {"files": [{"path": p} for p in paths]}


PKG = {"files": ["index.js"], "optionalDependencies": {"@relate/relate-linux-x64": "file:platforms/linux-x64"}}
PLATFORM = {"@relate/relate-linux-x64": {"name": "@relate/relate-linux-x64", "os": ["linux"], "cpu": ["x64"]}}
GOOD_PACK = pack("index.js", mod.SKILL_SUFFIX)


class NpmProblems(unittest.TestCase):
    def test_a_complete_package_has_none(self):
        self.assertEqual(mod.npm_problems(GOOD_PACK, PKG, PLATFORM), [])

    def test_a_listed_file_missing_from_the_tarball_is_named(self):
        problems = mod.npm_problems(pack(mod.SKILL_SUFFIX), PKG, PLATFORM)
        self.assertEqual(problems, ["files entry index.js is not in the tarball"])

    def test_a_missing_skill_is_named(self):
        self.assertTrue(any("library skill" in p for p in mod.npm_problems(pack("index.js"), PKG, PLATFORM)))

    def test_a_platform_whose_cpu_disagrees_with_its_name_is_named(self):
        bad = {"@relate/relate-linux-x64": {"name": "@relate/relate-linux-x64", "os": ["linux"], "cpu": ["arm64"]}}
        self.assertTrue(any("does not match its name" in p for p in mod.npm_problems(GOOD_PACK, PKG, bad)))

    def test_an_optional_dependency_with_no_package_directory_is_named(self):
        self.assertTrue(any("no package.json" in p for p in mod.npm_problems(GOOD_PACK, PKG, {})))

    def test_no_optional_dependencies_is_named(self):
        problems = mod.npm_problems(GOOD_PACK, {"files": ["index.js"]}, {})
        self.assertTrue(any("no platform package" in p for p in problems))


NPM_PRESENT = shutil.which("npm") is not None
if not NPM_PRESENT:
    print(
        "SKIPPING RealRepo: npm is not on PATH. The release-dryrun lane installs it and runs "
        "scripts/release_dryrun_packages.py directly, where its absence fails.",
        file=sys.stderr,
    )


@unittest.skipUnless(NPM_PRESENT, "needs npm on PATH")
class RealRepo(unittest.TestCase):
    def test_the_npm_leg_passes_on_the_repo(self):
        self.assertTrue(all(not c.problems for c in mod.check_npm()))


if __name__ == "__main__":
    unittest.main()
