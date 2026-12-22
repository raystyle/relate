#!/usr/bin/env python3
"""scripts/zizmor_ratchet.py: new findings fail, resolved ones do not, lines do not matter.

Run: python3 scripts/tests/test_zizmor_ratchet.py
"""
from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "zizmor_ratchet.py"
BASELINE = ROOT / ".github" / "zizmor-baseline.json"
SEEDED = ROOT / "scripts" / "tests" / "fixtures" / "zizmor-seeded" / "seeded.yml"


def finding(ident: str, path: str, *route, row: int = 1) -> dict:
    steps = [{"Key": k} if isinstance(k, str) else {"Index": k} for k in route]
    return {
        "ident": ident,
        "locations": [{
            "symbolic": {"key": {"Local": {"verbatim_path": path}}, "route": {"route": steps}},
            "concrete": {"location": {"start_point": {"row": row, "column": 0}}},
        }],
    }


def self_repository(path: str, uses: str, *route) -> dict:
    """zizmor's `self-repository` finding: the second location is the `uses` value."""
    found = finding("self-repository", path, *route)
    found["locations"].append({
        "symbolic": found["locations"][0]["symbolic"],
        "concrete": {"location": {"start_point": {"row": 1, "column": 0}}, "feature": uses},
    })
    return found


class RatchetCase(unittest.TestCase):
    def run_script(self, command: str, findings: list[dict], baseline: Path) -> subprocess.CompletedProcess:
        document = Path(self.tmp.name) / "findings.json"
        document.write_text(json.dumps(findings))
        return subprocess.run(
            [sys.executable, str(SCRIPT), command, "--input", str(document), "--baseline", str(baseline)],
            capture_output=True, text=True,
        )

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.baseline = Path(self.tmp.name) / "baseline.json"
        self.a = finding("artipacked", ".github/workflows/a.yml", "jobs", "build", "steps", 0)
        self.run_script("update", [self.a], self.baseline)


class Ratchet(RatchetCase):
    def test_the_same_findings_pass_whatever_their_lines(self):
        moved = finding("artipacked", ".github/workflows/a.yml", "jobs", "build", "steps", 0, row=99)
        done = self.run_script("check", [moved], self.baseline)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_new_finding_fails_and_is_named(self):
        new = finding("template-injection", ".github/workflows/b.yml", "jobs", "x", "steps", 2)
        done = self.run_script("check", [self.a, new], self.baseline)
        self.assertEqual(done.returncode, 1)
        self.assertIn("template-injection|.github/workflows/b.yml|jobs/x/steps/[2]", done.stderr)

    def test_a_second_occurrence_of_an_accepted_identity_fails(self):
        done = self.run_script("check", [self.a, self.a], self.baseline)
        self.assertEqual(done.returncode, 1)
        self.assertIn("now 2, allowed 1", done.stderr)

    def test_a_resolved_finding_passes_and_says_so(self):
        done = self.run_script("check", [], self.baseline)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("resolved", done.stdout)

    def test_update_shrinks_the_baseline_so_the_gain_is_held(self):
        self.run_script("update", [], self.baseline)
        done = self.run_script("check", [self.a], self.baseline)
        self.assertEqual(done.returncode, 1)

    def test_an_unknown_baseline_version_refuses(self):
        self.baseline.write_text(json.dumps({"version": 99, "findings": []}))
        done = self.run_script("check", [], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("unknown baseline version", done.stderr)

    def test_a_key_that_looks_like_an_index_is_a_different_identity(self):
        by_key = finding("artipacked", ".github/workflows/a.yml", "jobs", "build", "steps", "0")
        done = self.run_script("check", [by_key], self.baseline)
        self.assertEqual(done.returncode, 1, done.stdout)

    def test_an_unknown_route_step_refuses(self):
        odd = finding("artipacked", ".github/workflows/a.yml", "jobs")
        odd["locations"][0]["symbolic"]["route"]["route"].append({"Mystery": 1})
        done = self.run_script("check", [odd], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("unknown route step", done.stderr)

    def test_a_finding_of_an_unrecognised_shape_refuses_with_a_message(self):
        done = self.run_script("check", [{"ident": "x"}], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("unrecognised shape", done.stderr)
        self.assertNotIn("Traceback", done.stderr)

    def test_a_malformed_baseline_entry_refuses_with_a_message(self):
        self.baseline.write_text(json.dumps({"version": 1, "findings": [{"id": "a", "count": "two"}]}))
        done = self.run_script("check", [], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("positive integer count", done.stderr)
        self.assertNotIn("Traceback", done.stderr)

    def test_the_committed_baseline_is_well_formed_and_sorted(self):
        document = json.loads(BASELINE.read_text())
        ids = [entry["id"] for entry in document["findings"]]
        self.assertEqual(ids, sorted(ids))
        self.assertEqual(len(ids), len(set(ids)))
        self.assertTrue(all(entry["count"] >= 1 for entry in document["findings"]))


class Exemption(RatchetCase):
    """Local-action `self-repository` findings are not counted; nothing else is."""

    def test_a_new_job_using_a_local_action_passes(self):
        new_job = self_repository(".github/workflows/ci.yml", "./.github/actions/setup-rust-ci", "jobs", "fresh", "steps", 1)
        done = self.run_script("check", [self.a, new_job], self.baseline)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_self_repository_finding_of_an_unknown_shape_is_refused(self):
        odd = finding("self-repository", ".github/workflows/ci.yml", "jobs", "fresh", "steps", 1)
        done = self.run_script("check", [self.a, odd], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("unrecognised shape", done.stderr)

    def test_a_uses_value_that_is_not_a_string_is_refused(self):
        odd = self_repository(".github/workflows/ci.yml", "x", "jobs", "fresh", "steps", 1)
        odd["locations"][1]["concrete"]["feature"] = None
        done = self.run_script("check", [self.a, odd], self.baseline)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("unrecognised shape", done.stderr)

    def test_a_new_reusable_workflow_reference_still_fails(self):
        reusable = self_repository(".github/workflows/ci.yml", "./.github/workflows/other.yml", "jobs", "fresh")
        done = self.run_script("check", [self.a, reusable], self.baseline)
        self.assertEqual(done.returncode, 1)
        self.assertIn("self-repository", done.stderr)

    def test_a_new_unpinned_third_party_action_still_fails(self):
        unpinned = finding("unpinned-uses", ".github/workflows/ci.yml", "jobs", "fresh", "steps", 1)
        done = self.run_script("check", [self.a, unpinned], self.baseline)
        self.assertEqual(done.returncode, 1)
        self.assertIn("unpinned-uses", done.stderr)


class Recall(unittest.TestCase):
    """The pinned zizmor still reports every seeded defect, by rule id and step.

    The ratchet only ever sees what zizmor reports, so a zizmor release that
    quietly stops reporting a rule would read as a clean tree. The fixture
    (never run, and outside .github/, so the ratchet's scan never sees it)
    seeds one instance of each pattern the repository relies on zizmor for.
    ZIZMOR names the command (the CI job's pinned one); without it, or a
    `zizmor` on PATH, the test skips, unless ZIZMOR_REQUIRED=1 (CI) makes
    that a failure.
    """

    # (rule id, step index, why the repository relies on it)
    EXPECTED = [
        ("template-injection", 2, "a PR title expanded into `run`"),
        ("dangerous-triggers", None, "a pull_request_target workflow (here with a head checkout)"),
        ("unpinned-uses", 1, "an unpinned third-party action"),
        ("artipacked", 0, "persist-credentials left at its default"),
    ]

    def findings(self) -> list[tuple[str, int | None]]:
        command = os.environ.get("ZIZMOR") or ("zizmor" if shutil.which("zizmor") else None)
        if command is None:
            if os.environ.get("ZIZMOR_REQUIRED") == "1":
                self.fail("ZIZMOR_REQUIRED=1 but no zizmor command: set ZIZMOR or put zizmor on PATH")
            self.skipTest("no zizmor command (set ZIZMOR, e.g. `uvx zizmor@1.33.1`)")
        done = subprocess.run(
            [*shlex.split(command), "--offline", "--format", "json", str(SEEDED.relative_to(ROOT))],
            cwd=ROOT, capture_output=True, text=True, check=False,
        )
        found = []
        for item in json.loads(done.stdout):
            route = item["locations"][0]["symbolic"]["route"]["route"]
            steps = [list(step.values())[0] for step in route]
            index = steps[steps.index("steps") + 1] if "steps" in steps else None
            found.append((item["ident"], index))
        return found

    def test_every_seeded_defect_is_reported(self):
        found = self.findings()
        for rule, index, why in self.EXPECTED:
            with self.subTest(rule=rule):
                hit = [f for f in found if f[0] == rule and (index is None or f[1] == index)]
                self.assertTrue(hit, f"zizmor no longer reports {rule} ({why}); it reported {sorted(set(found))}")


if __name__ == "__main__":
    unittest.main()
