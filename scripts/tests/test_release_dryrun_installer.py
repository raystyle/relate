#!/usr/bin/env python3
"""Tests for scripts/release_dryrun_installer.py: the patched-installer guard.

The dry-run's installer copy must differ from the shipped file in exactly the
SIGNING_KEY line. These cases pin that guard (the seeded violations are the
canaries) and run the real installer scenarios end to end.

Run: python3 scripts/tests/test_release_dryrun_installer.py
"""

from __future__ import annotations

import shutil
import sys
import unittest

from script_loader import ROOT, load

mod = load("release_dryrun_installer", ROOT / "scripts" / "release_dryrun_installer.py")

PUB = "ssh-ed25519 AAAATEST relate-release"
LINE = "SIGNING_KEY='ssh-ed25519 AAAAOLD relate-release'"


class DerivePatched(unittest.TestCase):
    def test_swaps_exactly_the_signing_key_line(self):
        shipped = f"#!/bin/sh\n{LINE}\necho hi\n"
        patched = mod.derive_patched(shipped, PUB, mod.SH)
        self.assertEqual(patched, f"#!/bin/sh\nSIGNING_KEY='{PUB}'\necho hi\n")

    def test_no_matching_line_fails(self):
        with self.assertRaises(mod.DryRunError):
            mod.derive_patched("#!/bin/sh\necho hi\n", PUB, mod.SH)

    def test_two_matching_lines_fail(self):
        with self.assertRaises(mod.DryRunError):
            mod.derive_patched(f"{LINE}\n{LINE}\n", PUB, mod.SH)

    def test_a_reformatted_line_does_not_match(self):
        with self.assertRaises(mod.DryRunError):
            mod.derive_patched('SIGNING_KEY="ssh-ed25519 AAAAOLD relate-release"\n', PUB, mod.SH)

    def test_the_shipped_installer_has_exactly_one_pinned_key(self):
        shipped = mod.read_exact(mod.SH.installer)
        mod.assert_one_line_diff(shipped, mod.derive_patched(shipped, PUB, mod.SH), mod.SH)


class OneLineDiff(unittest.TestCase):
    def test_accepts_the_one_line_swap(self):
        shipped = f"a\n{LINE}\nb\n"
        mod.assert_one_line_diff(shipped, mod.derive_patched(shipped, PUB, mod.SH), mod.SH)

    def test_rejects_a_second_changed_line(self):
        shipped = f"a\n{LINE}\nb\n"
        patched = mod.derive_patched(shipped, PUB, mod.SH).replace("a\n", "changed\n", 1)
        with self.assertRaises(mod.DryRunError):
            mod.assert_one_line_diff(shipped, patched, mod.SH)

    def test_rejects_an_identical_copy(self):
        shipped = f"a\n{LINE}\nb\n"
        with self.assertRaises(mod.DryRunError):
            mod.assert_one_line_diff(shipped, shipped, mod.SH)


class Ps1Flavor(unittest.TestCase):
    PS1 = mod.ps1("pwsh")
    LINE = "$RelateSigningKey = 'ssh-ed25519 AAAAOLD relate-release'"

    def test_the_shipped_ps1_has_exactly_one_pinned_key(self):
        shipped = mod.read_exact(self.PS1.installer)
        patched = mod.derive_patched(shipped, PUB, self.PS1)
        mod.assert_one_line_diff(shipped, patched, self.PS1)

    def test_crlf_endings_survive_the_swap(self):
        shipped = f"a\r\n{self.LINE}\r\nb\r\n"
        patched = mod.derive_patched(shipped, PUB, self.PS1)
        self.assertEqual(patched, f"a\r\n$RelateSigningKey = '{PUB}'\r\nb\r\n")
        mod.assert_one_line_diff(shipped, patched, self.PS1)

    def test_a_second_changed_line_is_rejected(self):
        shipped = f"a\n{self.LINE}\nb\n"
        patched = mod.derive_patched(shipped, PUB, self.PS1).replace("a\n", "changed\n", 1)
        with self.assertRaises(mod.DryRunError):
            mod.assert_one_line_diff(shipped, patched, self.PS1)

    def test_the_sh_pattern_does_not_match_ps1_text(self):
        with self.assertRaises(mod.DryRunError):
            mod.derive_patched(f"{self.LINE}\n", PUB, mod.SH)


TOOLS_PRESENT = bool(shutil.which("openssl") and shutil.which("ssh-keygen"))
if not TOOLS_PRESENT:
    print(
        "SKIPPING EndToEnd: openssl and ssh-keygen are not both on PATH. The release-dryrun lane "
        "installs them and runs scripts/release_dryrun_installer.py directly, where their absence fails.",
        file=sys.stderr,
    )


@unittest.skipUnless(TOOLS_PRESENT, "needs openssl and ssh-keygen on PATH")
class EndToEnd(unittest.TestCase):
    def test_all_scenarios_pass(self):
        self.assertEqual(mod.main([]), 0)


if __name__ == "__main__":
    unittest.main()
