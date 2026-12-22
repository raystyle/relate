"""Tests for the accepted-before-merge gate in adr_merge_gate.py.

The merge gate suite of the ADR number checker (AGENTS.md §1): an
implementation change — one touching any path outside the prose
surface — may co-land or cite an ADR only already agreed (`accepted`
or `superseded`). Each test builds the same scratch fixture repo as
the checker suite, through the shared adr_fixtures.AdrFixture and
FixtureTestBase. The status-to-outcome rules are table-driven — the
co-land and title-citation outcomes differ only in the status literal,
so each table is one method and the case list is the model of the
rule; the genuinely distinct shapes (absent number, no title,
prose-only) stay their own methods.

Run directly, like every scripts/tests/ suite:

    python3 scripts/tests/test_check_adr_merge_gate.py
"""

import unittest

from adr_fixtures import FixtureTestBase, adr_body


class MergeGateTests(FixtureTestBase):
    """The accepted-before-merge gate (AGENTS.md §1): an implementation
    change may co-land or cite an ADR only already agreed."""

    def commit_implementation(self) -> None:
        """One implementation file on feature — the gate's trigger."""
        self.fx.commit(
            "feature", {"relate/relate-core/src/lib.rs": "// fixture\n"}
        )

    def seed_existing(self, status: str) -> None:
        """Rewrite the seeded ADR with frontmatter carrying status."""
        self.fx.commit(
            "feature",
            {
                "docs/adr/0001-existing-decision.md": adr_body(
                    "0001", None, status=status
                )
            },
        )

    def test_co_landing_outcomes_by_status(self) -> None:
        """The co-land rule is the status alone: one table, one setup.

        Each case re-commits the same ADR file with the next status —
        the fixture repo carries the implementation and the claim once,
        and the case list is the whole rule."""
        claim = self.fx.claim("0300")
        self.commit_implementation()
        cases: list[tuple[str | None, int, tuple[str, ...]]] = [
            ("proposed", 1, ("governing ADR accepted",)),
            ("accepted", 0, ()),
            ("superseded", 0, ()),
            (None, 1, ("status missing",)),
        ]
        for status, returncode, needles in cases:
            with self.subTest(status=status):
                self.fx.commit(
                    "feature",
                    {
                        "docs/adr/0300-fixture-decision.md": adr_body(
                            "0300", claim, status=status
                        )
                    },
                )
                result = self.fx.run("--base", "main")
                self.assertEqual(result.returncode, returncode, result.stderr)
                for needle in needles:
                    self.assertIn(needle, result.stderr)

    def test_title_citation_outcomes_by_status(self) -> None:
        """The title rule is the status alone: one table, one setup."""
        self.commit_implementation()
        for status, returncode, needles in [
            ("proposed", 1, ("governing ADR accepted",)),
            ("accepted", 0, ()),
            ("superseded", 0, ()),
        ]:
            with self.subTest(status=status):
                self.seed_existing(status)
                result = self.fx.run(
                    "--base", "main", "--pr-title", "fix(engine): widget (ADR-0001)"
                )
                self.assertEqual(result.returncode, returncode, result.stderr)
                for needle in needles:
                    self.assertIn(needle, result.stderr)

    def test_prose_only_change_may_land_a_proposed_adr(self) -> None:
        claim = self.fx.claim("0300")
        self.fx.commit(
            "feature",
            {"docs/adr/0300-fixture-decision.md": adr_body("0300", claim)},
        )
        result = self.fx.run("--base", "main")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_root_markdown_is_prose_not_implementation(self) -> None:
        claim = self.fx.claim("0300")
        self.fx.commit(
            "feature",
            {
                "AGENTS.md": "prose\n",
                "docs/adr/0300-fixture-decision.md": adr_body("0300", claim),
            },
        )
        result = self.fx.run("--base", "main")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_implementation_without_added_adrs_is_untouched_by_the_gate(
        self,
    ) -> None:
        self.commit_implementation()
        result = self.fx.run("--base", "main")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_title_citing_an_adr_with_no_number_in_the_tree_fails(self) -> None:
        self.commit_implementation()
        result = self.fx.run(
            "--base", "main", "--pr-title", "fix(engine): widget (ADR-0099)"
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("no ADR with that number", result.stderr)

    def test_title_rule_is_skipped_without_a_title(self) -> None:
        self.commit_implementation()
        self.seed_existing("proposed")
        result = self.fx.run("--base", "main")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_title_rule_is_skipped_on_prose_only_changes(self) -> None:
        self.seed_existing("proposed")
        result = self.fx.run(
            "--base", "main", "--pr-title", "docs: note (ADR-0001)"
        )
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
    unittest.main()
