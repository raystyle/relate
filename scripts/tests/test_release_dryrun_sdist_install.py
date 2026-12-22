#!/usr/bin/env python3
"""Seeded-failure proof for scripts/release_dryrun_sdist_install.sh (ADR-0971).

The script builds an sdist with maturin, installs it into a clean venv and
answers one query. The engine compile is the lane's job; what is proved here
is that the script goes red, with a named message, when it should: the
installed package answers the wrong rows, the sdist lacks a build input (the
backend fails inside pip), the package does not import, or maturin leaves
zero or two sdists. A positive control prints ok.

Hermetic: a stub `maturin` first on PATH writes prepared sdists that carry an
in-tree stdlib-only PEP 517 backend, and PIP_NO_INDEX=1 keeps pip offline.
Needs bash and a python3 whose venv bundles pip; without them the suite skips
loudly, and RELATE_REQUIRE_TOOLS=1 (set by the release dry-run lanes) turns
the skip into a failure.

Run: python3 scripts/tests/test_release_dryrun_sdist_install.py
"""

from __future__ import annotations

import io
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import unittest
from pathlib import Path

from child_env import child_env
from script_loader import ROOT

SCRIPT = ROOT / "scripts" / "release_dryrun_sdist_install.sh"
REQUIRE = os.environ.get("RELATE_REQUIRE_TOOLS") == "1"

BACKEND = '''\
import zipfile
from pathlib import Path

NAME, VERSION = "relate", "0.0.1"
HERE = Path(__file__).resolve().parent.parent


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    # The build input a real sdist must carry; absent, the build fails here.
    source = (HERE / "build_input" / "relate_init.py").read_text()
    wheel = f"{NAME}-{VERSION}-py3-none-any.whl"
    dist = f"{NAME}-{VERSION}.dist-info"
    with zipfile.ZipFile(Path(wheel_directory) / wheel, "w") as z:
        z.writestr(f"{NAME}/__init__.py", source)
        z.writestr(f"{dist}/METADATA", f"Metadata-Version: 2.1\\nName: {NAME}\\nVersion: {VERSION}\\n")
        z.writestr(f"{dist}/WHEEL", "Wheel-Version: 1.0\\nGenerator: stub\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n")
        z.writestr(f"{dist}/RECORD", "")
    return wheel
'''

PYPROJECT = """\
[build-system]
requires = []
build-backend = "stubbackend"
backend-path = ["backend"]
"""

GOOD_MODULE = '''\
class _Conn:
    def __init__(self):
        self.names = []

    def execute(self, query, params=None):
        if query.startswith("CREATE"):
            self.names.append(params["name"])
            return []
        return [{"name": n} for n in self.names]

    def close(self):
        pass


def connect(path):
    return _Conn()
'''

WRONG_ROWS_MODULE = GOOD_MODULE.replace(
    'return [{"name": n} for n in self.names]', 'return [{"name": "Bob"}]'
)
UNIMPORTABLE_MODULE = "import relate_native_extension_that_was_never_built\n"

# `python3 -m venv` needs ensurepip (Debian splits it into python3-venv).
try:
    import ensurepip  # noqa: F401
    import venv  # noqa: F401

    TOOLS_MISSING = "" if shutil.which("bash") else "bash is not on PATH"
except ImportError as exc:
    TOOLS_MISSING = f"python3 cannot create a venv with pip ({exc})"

if TOOLS_MISSING and not REQUIRE:
    print(
        f"SKIPPING sdist-install seeded failures: {TOOLS_MISSING}. The release dry-run lanes "
        "have it and set RELATE_REQUIRE_TOOLS=1, where absence fails.",
        file=sys.stderr,
    )


def build_sdist(path: Path, module: str, with_build_input: bool = True) -> None:
    files = {"pyproject.toml": PYPROJECT, "backend/stubbackend.py": BACKEND}
    if with_build_input:
        files["build_input/relate_init.py"] = module
    top = "relate-0.0.1"
    with tarfile.open(path, "w:gz") as tar:
        for name, text in files.items():
            data = text.encode()
            info = tarfile.TarInfo(f"{top}/{name}")
            info.size = len(data)
            info.mtime = 0
            tar.addfile(info, io.BytesIO(data))


class Run:
    def __init__(self, out: str, status: int, seconds: float):
        self.out, self.status, self.seconds = out, status, seconds


@unittest.skipIf(bool(TOOLS_MISSING) and not REQUIRE, TOOLS_MISSING)
class SdistInstallLeg(unittest.TestCase):
    def setUp(self):
        if TOOLS_MISSING:
            self.fail(f"RELATE_REQUIRE_TOOLS=1 but {TOOLS_MISSING}")
        self.box = Path(tempfile.mkdtemp(prefix="sdist-install-test."))
        self.addCleanup(shutil.rmtree, self.box, ignore_errors=True)
        (self.box / "scripts").mkdir()
        shutil.copy(SCRIPT, self.box / "scripts" / SCRIPT.name)
        shutil.copy(ROOT / "scripts" / "remediation.sh", self.box / "scripts" / "remediation.sh")
        (self.box / "surfaces" / "relate-python").mkdir(parents=True)
        self.prepared = self.box / "prepared"
        self.prepared.mkdir()
        self.bin = self.box / "bin"
        self.bin.mkdir()
        # The stub copies every prepared sdist to the `--out` directory.
        stub = self.bin / "maturin"
        stub.write_text(
            textwrap.dedent(
                f"""\
                #!/bin/sh
                [ "$1" = sdist ] && [ "$2" = --out ] || {{ echo "maturin stub: unexpected args: $*" >&2; exit 2; }}
                mkdir -p "$3" && cp {self.prepared}/*.tar.gz "$3"/ 2>/dev/null
                exit 0
                """
            )
        )
        stub.chmod(0o755)

    def run_leg(self) -> Run:
        env = child_env(overrides={
            "DRYRUN_SDIST_WORK": None,
            "PATH": os.pathsep.join((str(self.bin), os.environ["PATH"])),
            "PIP_NO_INDEX": "1",
            "PIP_DISABLE_PIP_VERSION_CHECK": "1",
        })
        start = time.monotonic()
        proc = subprocess.run(
            ["bash", str(self.box / "scripts" / SCRIPT.name)],
            env=env, capture_output=True, text=True, timeout=240, cwd=self.box,
        )
        return Run(proc.stdout + proc.stderr, proc.returncode, time.monotonic() - start)

    def assert_red(self, run: Run, needle: str) -> None:
        self.assertNotEqual(run.status, 0, run.out)
        self.assertIn(needle, run.out)
        # Every red exit ends with the remediation block (why, fix, escalation).
        self.assertIn("How to fix:", run.out)
        self.assertIn("Escalate when:", run.out)
        self.assertNotIn("release-dryrun-sdist: ok", run.out)

    def seed(self, name: str, module: str, **kw) -> None:
        build_sdist(self.prepared / f"{name}.tar.gz", module, **kw)

    def test_positive_control_prints_ok(self):
        self.seed("relate-0.0.1", GOOD_MODULE)
        run = self.run_leg()
        self.assertEqual(run.status, 0, run.out)
        self.assertIn("release-dryrun-sdist: ok", run.out)

    def test_wrong_rows_are_red(self):
        self.seed("relate-0.0.1", WRONG_ROWS_MODULE)
        run = self.run_leg()
        self.assert_red(run, "release-dryrun-sdist: the installed sdist answered")

    def test_a_build_input_missing_from_the_archive_is_red(self):
        self.seed("relate-0.0.1", GOOD_MODULE, with_build_input=False)
        run = self.run_leg()
        self.assert_red(run, "relate_init.py")

    def test_a_package_that_does_not_import_is_red(self):
        self.seed("relate-0.0.1", UNIMPORTABLE_MODULE)
        run = self.run_leg()
        self.assert_red(run, "ModuleNotFoundError: No module named 'relate_native_extension_that_was_never_built'")

    def test_zero_sdists_are_red(self):
        run = self.run_leg()
        self.assert_red(run, "release-dryrun-sdist: expected exactly one sdist, found 0")

    def test_two_sdists_are_red(self):
        self.seed("relate-0.0.1", GOOD_MODULE)
        self.seed("relate-0.0.2", GOOD_MODULE)
        run = self.run_leg()
        self.assert_red(run, "release-dryrun-sdist: expected exactly one sdist, found 2")


if __name__ == "__main__":
    unittest.main()
