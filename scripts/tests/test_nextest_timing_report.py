#!/usr/bin/env python3
"""scripts/nextest_timing_report.py: ranks binaries and tests from nextest's JUnit file.

Run: python3 scripts/tests/test_nextest_timing_report.py
"""
from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "nextest_timing_report.py"
JUNIT = """<testsuites>
  <testsuite name="crate-a::bin-a" tests="2"><testcase name="fast" time="0.1"/><testcase name="slow" time="9.0"/></testsuite>
  <testsuite name="crate-b::bin-b" tests="3"><testcase name="x" time="2.0"/><testcase name="y" time="2.0"/><testcase name="z" time="2.0"/></testsuite>
</testsuites>"""


class Report(unittest.TestCase):
    def run_report(self, xml: str, *extra: str) -> subprocess.CompletedProcess:
        with tempfile.NamedTemporaryFile("w", suffix=".xml", delete=False) as handle:
            handle.write(xml)
        return subprocess.run([sys.executable, str(SCRIPT), handle.name, *extra], capture_output=True, text=True)

    def test_binaries_rank_by_summed_seconds_and_tests_by_their_own(self):
        done = self.run_report(JUNIT, "--top", "1")
        self.assertEqual(done.returncode, 0, done.stderr)
        lines = done.stdout.splitlines()
        self.assertIn("2 test binaries, 5 tests", lines[0])
        # crate-b sums to 6.0, crate-a to 9.1: a leads the binaries; the slowest single test is a's `slow`.
        self.assertIn("crate-a::bin-a", lines[2])
        self.assertIn("crate-a::bin-a slow", lines[-1])

    def test_a_malformed_file_fails(self):
        done = self.run_report("<testsuites>")
        self.assertNotEqual(done.returncode, 0)


if __name__ == "__main__":
    unittest.main()
