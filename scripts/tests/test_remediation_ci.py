#!/usr/bin/env python3
"""The lint and dependency gates that live in CI configuration end their
failure with why / how to fix / escalation. The all-features lint is run
against a failing `cargo`; the stage and workflow text is asserted in place."""
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def text(rel):
    return (ROOT / rel).read_text()


class CiRemediation(unittest.TestCase):
    def test_a_failing_all_features_lint_prints_the_block(self):
        with tempfile.TemporaryDirectory() as tmp:
            stub = Path(tmp) / "cargo"
            real = subprocess.run(["which", "cargo"], capture_output=True, text=True, check=True).stdout.strip()
            # Only the lint run fails; `cargo metadata` (the feature list) is real.
            stub.write_text(f'#!/bin/sh\n[ "$1" = clippy ] && exit 101\nexec "{real}" "$@"\n')
            stub.chmod(stub.stat().st_mode | stat.S_IXUSR)
            env = dict(os.environ, PATH=f"{tmp}:{os.environ['PATH']}")
            run = subprocess.run(["bash", str(ROOT / "scripts/clippy-all-features.sh")], cwd=ROOT, env=env, capture_output=True, text=True)
        self.assertEqual(run.returncode, 101)
        for part in ("lint (all features) failed", "ADR-0963", "How to fix:", "Escalate when:"):
            self.assertIn(part, run.stderr)

    def test_the_wasm_stage_prints_the_block_and_still_fails(self):
        stage = text(".sonic/ci.yml")
        for part in ("lint (wasm32 target) failed", "ADR-0988", "How to fix:", "Escalate when:", "exit 1; }"):
            self.assertIn(part, stage)

    def test_cargo_deny_sources_prints_the_block(self):
        wf = text(".github/workflows/cargo-deny.yml")
        for part in ("cargo deny (sources) failed", "ADR-0989", "How to fix:", "Escalate when:", "exit 1"):
            self.assertIn(part, wf)

    def test_introduced_advisory_prints_the_block(self):
        src = text("scripts/advisories_new.py")
        for part in ("advisory introduced by this change) failed", "ADR-0989", "How to fix:", "Escalate when:"):
            self.assertIn(part, src)


if __name__ == "__main__":
    unittest.main()
