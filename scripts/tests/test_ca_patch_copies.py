#!/usr/bin/env python3
"""The eMudhra CA workaround's post-condition (CVE-2026-111943).

The step is spelled once in .github/actions/ca-certificates-patch/action.yml
and inline in the workflows that must patch before checkout (a local action
needs the workspace on disk, so those cannot call it). Two guarantees:

- every copy of the post-condition is the same text, and none matches on
  file names (the roots are emSign roots whose subject says eMudhra; no file
  name contains it, so a name match can never fire);
- the check fails closed: run exactly as a workflow step runs it (bash -e -o
  pipefail) against a store holding a certificate whose subject names
  eMudhra, it exits 1, however early in the store that certificate sits (the
  fixtures are not named after it, so a file-name match cannot pass), an
  empty store fails too, and a store without one passes.

Run: python3 scripts/tests/test_ca_patch_copies.py   (needs openssl)
"""
from __future__ import annotations

import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ACTION = ROOT / ".github" / "actions" / "ca-certificates-patch" / "action.yml"
CHECK = re.compile(r"(?m)^ *ls /etc/ssl/certs/\*\.pem.*?\n *fi\n", re.S)
STORE = "/etc/ssl/certs"
ERROR = "eMudhra root still trusted after CA rebuild"


def action_block() -> str:
    found = CHECK.search(ACTION.read_text())
    assert found, f"{ACTION}: the post-condition block is gone or no longer matches CHECK"
    return found.group(0)


def normalized(block: str) -> str:
    return "\n".join(line.strip() for line in block.strip().splitlines())


def workflow_files() -> list[Path]:
    """Every workflow plus the composite actions (the action is the canonical copy)."""
    return sorted((ROOT / ".github").rglob("*.yml"))


class Copies(unittest.TestCase):
    def test_every_copy_is_the_actions_check(self):
        want = normalized(action_block())
        seen = 0
        for path in workflow_files():
            text = path.read_text()
            for block in CHECK.findall(text):
                seen += 1
                self.assertEqual(normalized(block), want, f"{path}: the post-condition drifted from the action's")
        self.assertGreater(seen, 1, "no inline copies found: the guard would pass vacuously")

    def test_no_error_message_without_the_check(self):
        for path in workflow_files():
            text = path.read_text()
            self.assertEqual(len(CHECK.findall(text)), text.count(f'"::error::{ERROR}'), f"{path}: the error message and the check blocks disagree")

    def test_no_copy_matches_file_names(self):
        # the class of construct, not one spelling: any find/ls/glob test on a name containing the token
        by_name = re.compile(r"(?i)\b(find|ls)\b[^\n]*emudhra|-i?name\s+\S*emudhra")
        for path in workflow_files():
            self.assertIsNone(by_name.search(path.read_text()), path)


OPENSSL = shutil.which("openssl")
# Steps run under bash or, on some release jobs, a POSIX sh (dash): the check must hold in both.
SHELLS = [["bash", "-e", "-o", "pipefail"], ["dash", "-e"]]
SHELLS_PRESENT = all(shutil.which(shell[0]) for shell in SHELLS)


@unittest.skipUnless(OPENSSL and SHELLS_PRESENT, "needs openssl and dash: the POSIX-sh leg cannot be faked with another sh")
class FailsClosed(unittest.TestCase):
    @staticmethod
    def make_cert(directory: Path, name: str, org: str) -> None:
        subprocess.run(
            ["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
             "-days", "1", "-subj", f"/O={org}/CN={name}", "-keyout", str(directory / f"{name}.key"),
             "-out", str(directory / f"{name}.pem")],
            check=True, capture_output=True,
        )

    def run_check(self, store: Path, shell: list[str]) -> subprocess.CompletedProcess:
        block = action_block().replace(STORE, str(store))
        self.assertNotIn(STORE, block, "the store retarget did not take effect: the test would read the host's store")
        return subprocess.run([*shell, "-c", block], capture_output=True, text=True)

    def test_a_store_with_emudhra_fails_wherever_it_sits(self):
        for shell in SHELLS:
            for first in ("a-root", "z-root"):
                with self.subTest(shell=shell[0], position=first), tempfile.TemporaryDirectory() as d:
                    store = Path(d)
                    for i in range(12):
                        self.make_cert(store, f"m-other-{i:02d}", "Other CA")
                    self.make_cert(store, first, "eMudhra Technologies Limited")
                    done = self.run_check(store, shell)
                    self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                    self.assertIn(ERROR, done.stdout)

    def test_an_empty_store_fails_instead_of_passing_vacuously(self):
        for shell in SHELLS:
            with self.subTest(shell=shell[0]), tempfile.TemporaryDirectory() as d:
                done = self.run_check(Path(d), shell)
                self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                self.assertIn("no CA certificates", done.stdout)

    def test_a_missing_openssl_fails_instead_of_passing(self):
        # With no openssl every subject read fails silently; that must not read as "no eMudhra".
        for shell in SHELLS:
            with self.subTest(shell=shell[0]), tempfile.TemporaryDirectory() as d, tempfile.TemporaryDirectory() as tools:
                store = Path(d)
                self.make_cert(store, "ca-0", "Other CA")
                for tool in ("ls", "grep"):
                    (Path(tools) / tool).symlink_to(shutil.which(tool))
                block = action_block().replace(STORE, str(store))
                done = subprocess.run([shutil.which(shell[0]), *shell[1:], "-c", block],
                                      capture_output=True, text=True, env={"PATH": tools})
                self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
                self.assertIn("no CA certificate subject", done.stdout)

    def test_a_store_without_it_passes(self):
        for shell in SHELLS:
            with self.subTest(shell=shell[0]), tempfile.TemporaryDirectory() as d:
                store = Path(d)
                for i in range(3):
                    self.make_cert(store, f"ca-{i}", "Other CA")
                done = self.run_check(store, shell)
                self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == "__main__":
    if not (OPENSSL and SHELLS_PRESENT):
        print("SKIPPING FailsClosed: openssl and every shell in SHELLS are required", file=sys.stderr)
    unittest.main()
