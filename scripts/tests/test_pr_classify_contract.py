"""Tests for pr_classify_contract.py — the pinned model contract.

Every cross-reference that must not drift: the choice/noul partition, the
criteria keys against the label inventory, the evidence-tier table (its
keys, its tiers, and each tier's firing threshold), the order tuples
derived from the inventory, and the one label-name spelling. Drift
breaks loudly here, never in production.
"""

import unittest
from pathlib import Path

from script_loader import load

CONTRACT = load(
    "pr_classify_contract",
    Path(__file__).resolve().parents[2] / "scripts" / "pr_classify_contract.py",
)

CHOICE_IDS = CONTRACT.CHOICE_IDS
NOUL_IDS = CONTRACT.NOUL_IDS

# The noul inventory pinned as literals — the derivation must not be
# re-run to produce its own expectation.
PINNED_NOUL_IDS = (
    "touches_durability_format",
    "touches_auth_or_trust",
    "touches_public_contract",
    "touches_ci_or_gates",
    "adds_dependency",
    "docs_or_tests_only",
    "cross_group_change",
    "lands_adr",
    "changes_user_observable_behavior",
)

TIERLESS = {
    "cross_group_change",
    "lands_adr",
    "changes_user_observable_behavior",
}


class QuestionInventoryTests(unittest.TestCase):
    def test_twelve_questions_split_three_and_nine(self):
        self.assertEqual(len(CONTRACT.QUESTIONS), 12)
        choices = [
            qid for qid, spec in CONTRACT.QUESTIONS.items() if spec["type"] == "choice"
        ]
        self.assertEqual(tuple(choices), CHOICE_IDS)
        self.assertEqual(NOUL_IDS, PINNED_NOUL_IDS)

    def test_criteria_match_label_inventory(self):
        for dimension in CHOICE_IDS:
            self.assertEqual(
                set(CONTRACT.QUESTIONS[dimension]["criteria"]),
                set(CONTRACT.LABELS[dimension]),
                dimension,
            )

    def test_label_inventory(self):
        self.assertEqual(
            {dim: len(levels) for dim, levels in CONTRACT.LABELS.items()},
            {"complexity": 3, "risk": 4, "changelog": 3},
        )

    def test_orders_derive_from_the_inventory(self):
        self.assertEqual(CONTRACT.RISK_ORDER, tuple(CONTRACT.LABELS["risk"]))
        self.assertEqual(
            CONTRACT.CHANGELOG_ORDER, tuple(CONTRACT.LABELS["changelog"])
        )


class EvidenceTierTests(unittest.TestCase):
    def test_tiers_cover_the_noul_inventory(self):
        self.assertEqual(
            set(CONTRACT.RISK_EVIDENCE_TIERS) | TIERLESS, set(NOUL_IDS)
        )
        self.assertFalse(set(CONTRACT.RISK_EVIDENCE_TIERS) & TIERLESS)

    def test_every_tier_is_a_risk_level(self):
        for qid, (tier, _) in CONTRACT.RISK_EVIDENCE_TIERS.items():
            self.assertIn(tier, CONTRACT.RISK_ORDER, qid)

    def test_thresholds_ride_the_table(self):
        for qid, (tier, threshold) in CONTRACT.RISK_EVIDENCE_TIERS.items():
            expected = (
                CONTRACT.DOCS_ONLY_LOWER_P if tier == "low" else CONTRACT.YES_P
            )
            self.assertEqual(threshold, expected, qid)


class LabelNameTests(unittest.TestCase):
    def test_one_spelling(self):
        self.assertEqual(CONTRACT.label_name("risk", "critical"), "risk:critical")
        self.assertEqual(CONTRACT.label_name("risk", ""), "risk:")


if __name__ == "__main__":
    unittest.main()
