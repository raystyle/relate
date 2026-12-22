"""Tests for pr_classify_state.py — the state-document layer.

The context budget (generated drops first, per-file caps, hard cap —
every cut stated and marked in the text) and the assembled document's
bound: the patch fits into whatever the rest of the document leaves of
MAX_STATE_CHARS, and ADR text runs through the same one cap policy.
"""

import json
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))

import pr_classify_diff as DIFF  # noqa: E402
import pr_classify_io as IO  # noqa: E402
import pr_classify_state as STATE  # noqa: E402

Section = DIFF.Section
build_state = STATE.build_state
budget_sections = STATE.budget_sections


def section(path, body):
    """A Section whose text is exactly the body the budget sees — no
    fabricated diff chrome the policy never reads."""
    return Section(path, body, False)


class BudgetSectionsTests(unittest.TestCase):
    """Over-budget text: generated drops first, per-file caps, hard cap."""

    def test_under_budget_passes_through(self):
        sections = [section("src/a.rs", "x" * 40)]
        budgeted, omitted = budget_sections(sections, 200)
        self.assertEqual(budgeted, "x" * 40)
        self.assertEqual(omitted, [])

    def test_over_budget_drops_generated_first(self):
        sections = [
            section("Cargo.lock", "L" * 300),
            section("src/a.rs", "y" * 300),
        ]
        budgeted, omitted = budget_sections(sections, 400)
        self.assertEqual(budgeted, "y" * 300)
        self.assertTrue(any("Cargo.lock" in note for note in omitted))

    def test_over_budget_caps_each_file(self):
        """Two files over the per-file cap, under a budget their capped
        forms fit: the per-file rung fires, the hard cap does not."""
        sections = [
            section("src/a.rs", "y" * 30_000),
            section("src/b.rs", "z" * 30_000),
        ]
        budgeted, omitted = budget_sections(sections, 40_000)
        self.assertIn("(src/a.rs truncated)", budgeted)
        self.assertIn("(src/b.rs truncated)", budgeted)
        self.assertNotIn("(patch truncated)", budgeted)
        self.assertTrue(
            any("src/a.rs: capped at" in note for note in omitted)
        )

    def test_hard_cap_after_per_file_caps(self):
        sections = [
            section("src/a.rs", "y" * 300),
            section("src/b.rs", "y" * 300),
        ]
        budgeted, omitted = budget_sections(sections, 150)
        self.assertLessEqual(len(budgeted), 150)
        self.assertIn("(patch truncated)", budgeted)
        self.assertTrue(any("patch: capped at 150" in note for note in omitted))

    def test_marker_fits_inside_the_limit(self):
        """The in-text marker rides inside the cap, never past it."""
        sections = [section("src/big.rs", "y" * 400)]
        budgeted, _ = budget_sections(sections, 100)
        self.assertLessEqual(len(budgeted), 100)


class BuildStateTests(unittest.TestCase):
    """The assembled document: ADR caps through the one policy, and the
    whole document bounded by MAX_STATE_CHARS."""

    @staticmethod
    def pr(description=""):
        return IO.Pr(
            number=1,
            title="t",
            body=description,
            is_draft=False,
            head_ref_oid="sha",
            files=[IO.FileStat("src/a.rs", 1, 1)],
        )

    def test_adr_cap_marks_the_text_and_states_the_omission(self):
        adrs = IO.AdrFetch(
            documents=[
                IO.AdrDocument(
                    path="docs/adr/0772-float16.md", content="y" * 150
                )
            ],
            deleted=[],
        )
        with mock.patch.object(STATE, "ADR_MAX_CHARS", 100):
            state = build_state("relatedb/relate", self.pr(), [], adrs)
        content = state["adr_documents"][0]["content"]
        self.assertLessEqual(len(content), 100)
        self.assertIn("(docs/adr/0772-float16.md truncated)", content)
        self.assertIn(
            "docs/adr/0772-float16.md: capped at 100 chars", state["omitted"]
        )

    def test_the_whole_document_stays_inside_the_budget(self):
        """A giant description plus many small files still assembles
        inside MAX_STATE_CHARS: the rest reserves its share, the patch is
        hard-capped into what is left, and the cut is stated. The files
        stay under the per-file cap so the hard cap is the rung that
        fires."""
        description = "d" * 100_000
        sections = [section(f"src/f{i}.rs", "y" * 18_000) for i in range(50)]
        state = build_state(
            "relatedb/relate", self.pr(description), sections, IO.AdrFetch([], [])
        )
        self.assertLessEqual(len(json.dumps(state)), STATE.MAX_STATE_CHARS)
        self.assertTrue(any("patch: capped at" in note for note in state["omitted"]))

    def test_unbudgeted_state_passes_through(self):
        sections = [section("src/a.rs", "x" * 40)]
        adrs = IO.AdrFetch(
            documents=[IO.AdrDocument(path="docs/adr/1.md", content="z" * 40)],
            deleted=[],
        )
        state = build_state("relatedb/relate", self.pr(), sections, adrs)
        self.assertEqual(state["patch"], "x" * 40)
        self.assertEqual(state["adr_documents"][0]["content"], "z" * 40)
        self.assertEqual(state["omitted"], [])


if __name__ == "__main__":
    unittest.main()
