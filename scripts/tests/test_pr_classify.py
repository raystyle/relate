"""Tests for pr_classify.py — the PR change classifier's policy.

Covers the composed-label contract: the mechanical changelog verdicts
(their three modes — settles, floor, defer — carried in the type), the
manifest version-major reader (quoted dotted versions only — unquoted
lockfile headers and base64 checksums never match), the one yes-boundary
(reads_yes — the band and every policy threshold agree at 0.7/0.3),
evidence risk composition through the threshold-carrying tier table
(raise on solid evidence, lower only on a near-certain docs-only read),
the low-confidence flag, changelog evidence raise, level-move notes (one
shape for every "why this label moved"), the strict payload edges
(bools, numeric strings, out-of-range probabilities, off-criteria
choices, malformed label entries — including both gh label payload
shapes, the pr-view wrapper having crashed the first CI run), patch
budgeting (generated drops, per-file caps, stated omissions), and the
structural section cut (real header lines only — quoted markers in hunk
content never cut; paths and deletedness parse at cut time). No network,
no gh — the transport lives in pr_classify_io.py with the workflow as
its only caller.
"""

import sys
import unittest
from pathlib import Path
from script_loader import load

SUBJECT = load(
    "pr_classify", Path(__file__).resolve().parents[2] / "scripts" / "pr_classify.py"
)
# The contract and transport modules the subject itself imported — read
# back from sys.modules so the test asserts against the very instances
# the policy shares (script_loader would re-execute parallel copies and
# class identity would break).
CONTRACT = sys.modules["pr_classify_contract"]
IO = sys.modules["pr_classify_io"]
DIFF = sys.modules["pr_classify_diff"]
ClassifyError = IO.ClassifyError
FileStat = IO.FileStat
Pr = IO.Pr
Section = SUBJECT.Section
MechanicalChangelog = SUBJECT.MechanicalChangelog
MechanicalMode = SUBJECT.MechanicalMode
evidence_risk = SUBJECT.evidence_risk
evaluate = SUBJECT.evaluate
manifest_version_majors = SUBJECT.manifest_version_majors
mechanical_changelog = SUBJECT.mechanical_changelog
noul_band = SUBJECT.noul_band
render = SUBJECT.render
severer = SUBJECT.severer
split_sections = SUBJECT.split_sections
wanted_labels = SUBJECT.wanted_labels
normalize_pr = IO.normalize_pr
label_names = IO.label_names

NO_MECHANICAL = None
SETTLES = MechanicalChangelog(
    MechanicalMode.SETTLES, "docs/tests-only diff — nothing ships"
)
FLOOR = MechanicalChangelog(
    MechanicalMode.FLOOR, "major-version dependency jump"
)
CHOICE_IDS = CONTRACT.CHOICE_IDS
NOUL_IDS = CONTRACT.NOUL_IDS


def pr(files, **kwargs):
    """A Pr over file paths — the shape every pure policy consumes."""
    stats = [FileStat(path, 1, 1) for path in files]
    fields = {
        "number": 1,
        "title": "t",
        "body": "",
        "is_draft": False,
        "head_ref_oid": "sha",
        "files": stats,
    }
    fields.update(kwargs)
    return Pr(**fields)


def sections_of(*paths):
    """Sections over bare paths — the mechanical rule's input shape."""
    return [Section(path, "text\n", False) for path in paths]


def choice_answer(choice, p):
    return {
        "type": "choice",
        "choice": choice,
        "probabilities": {choice: p, "other": round(1.0 - p, 2)},
        "confidence": p,
    }


def noul_answers(**overrides):
    answers = {qid: {"type": "noul", "noul": 0.0} for qid in NOUL_IDS}
    answers.update(
        {qid: {"type": "noul", "noul": p} for qid, p in overrides.items()}
    )
    return answers


def answers(complexity="low", risk="low", changelog="none", nouls=None):
    merged = {
        "complexity": choice_answer(complexity, 0.9),
        "risk": choice_answer(risk, 0.9),
        "changelog": choice_answer(changelog, 0.9),
    }
    merged.update(noul_answers(**(nouls or {})))
    return merged


def payload(answers_override=None, **kwargs):
    return {
        "answers": answers_override if answers_override is not None else answers(**kwargs),
        "usage": {"input_tokens": 1},
    }


class MechanicalChangelogTests(unittest.TestCase):
    """File-shape verdicts: settles / floor / defer, carried in the type."""

    def test_docs_only_adr_diff_settles(self):
        verdict = mechanical_changelog(sections_of("docs/adr/0768-closed-expression.md"))
        self.assertIs(verdict.mode, MechanicalMode.SETTLES)
        self.assertEqual(verdict.note, "docs/tests-only diff — nothing ships")

    def test_tests_only_diff_settles(self):
        verdict = mechanical_changelog(
            sections_of("relate/relate/tests/integration/order.rs")
        )
        self.assertIs(verdict.mode, MechanicalMode.SETTLES)

    def test_rust_test_module_file_settles(self):
        verdict = mechanical_changelog(
            sections_of("relate/relate-executor/src/ops_tests.rs")
        )
        self.assertIs(verdict.mode, MechanicalMode.SETTLES)

    def test_testing_group_tooling_is_model_governed(self):
        """The testing/ workspace group is build layout, not test code —
        three of its four members are shipped tooling."""
        self.assertIsNone(
            mechanical_changelog(sections_of("testing/xtask/src/main.rs"))
        )
        self.assertIsNone(
            mechanical_changelog(sections_of("testing/relate-datasets/src/main.rs"))
        )

    def test_code_plus_adr_is_model_governed(self):
        self.assertIsNone(
            mechanical_changelog(
                sections_of("relate/relate-model/src/lib.rs", "docs/adr/0772-float16.md")
            )
        )

    def test_workflow_only_diff_is_model_governed(self):
        self.assertIsNone(
            mechanical_changelog(sections_of(".github/workflows/pr-classify.yml"))
        )

    def test_no_sections_is_model_governed(self):
        self.assertIsNone(mechanical_changelog([]))

    def test_same_major_dependency_bump_settles(self):
        patch = (
            'diff --git a/Cargo.toml b/Cargo.toml\n-regex = "1.13.1"\n'
            '+regex = "1.13.2"\ndiff --git a/Cargo.lock b/Cargo.lock\n'
            '-version = "1.13.1"\n+version = "1.13.2"\n'
        )
        verdict = mechanical_changelog(split_sections(patch))
        self.assertIs(verdict.mode, MechanicalMode.SETTLES)
        self.assertEqual(verdict.note, "dependency bump, no major jump")

    def test_major_jump_is_a_floor(self):
        patch = (
            'diff --git a/Cargo.toml b/Cargo.toml\n-rustyline = "14.0.0"\n'
            '+rustyline = "19.0.0"\ndiff --git a/Cargo.lock b/Cargo.lock\n'
            '-version = "14.0.0"\n+version = "19.0.0"\n'
        )
        verdict = mechanical_changelog(split_sections(patch))
        self.assertIs(verdict.mode, MechanicalMode.FLOOR)
        self.assertEqual(verdict.note, "major-version dependency jump")

    def test_manifest_without_version_delta_is_model_governed(self):
        patch = "diff --git a/Cargo.toml b/Cargo.toml\n+[features]\n+extra = []\n"
        self.assertIsNone(mechanical_changelog(split_sections(patch)))


class ManifestVersionMajorsTests(unittest.TestCase):
    """Quoted dotted versions on +/- lines, and only those."""

    def test_bump_lines_split_by_sign(self):
        old, new = manifest_version_majors('-regex = "1.13.1"\n+regex = "1.13.2"\n')
        self.assertEqual(old, [1])
        self.assertEqual(new, [1])

    def test_unquoted_lockfile_header_never_matches(self):
        old, new = manifest_version_majors(
            '+version = 4\n+regex = "1.13.2"\n-version = 3\n-regex = "1.13.1"\n'
        )
        self.assertEqual(old, [1])
        self.assertEqual(new, [1])

    def test_workspace_dep_object_form_matches(self):
        old, new = manifest_version_majors(
            '-regex = { version = "1.13.1", features = ["unicode"] }\n'
            '+regex = { version = "1.13.2", features = ["unicode"] }\n'
        )
        self.assertEqual(old, [1])
        self.assertEqual(new, [1])

    def test_base64_checksum_never_matches(self):
        old, new = manifest_version_majors(
            '+ checksum = "3f2a9b64c1d5e80aa"\n- checksum = "9d8c7b6a5f4e3d2c1b0a"\n'
        )
        self.assertEqual(old, [])
        self.assertEqual(new, [])

    def test_diff_headers_are_skipped(self):
        old, new = manifest_version_majors(
            '--- a/Cargo.lock\n+++ b/Cargo.lock\n+regex = "1.13.2"\n'
        )
        self.assertEqual(old, [])
        self.assertEqual(new, [1])


class NoulBandTests(unittest.TestCase):
    """The one yes-boundary: 0.7 reads yes, 0.3 reads no — the band and
    the policy thresholds agree (reads_yes)."""

    def test_bands(self):
        self.assertEqual(noul_band(0.71), "yes")
        self.assertEqual(noul_band(0.7), "yes")
        self.assertEqual(noul_band(0.69), "uncertain")
        self.assertEqual(noul_band(0.31), "uncertain")
        self.assertEqual(noul_band(0.3), "no")
        self.assertEqual(noul_band(0.29), "no")


class SevererTests(unittest.TestCase):
    def test_severer_picks_the_severer_level(self):
        self.assertEqual(severer("low", "critical"), "critical")
        self.assertEqual(severer("critical", "low"), "critical")
        self.assertEqual(severer("medium", "medium"), "medium")
        self.assertEqual(severer("high", "medium"), "high")


class EvidenceRiskTests(unittest.TestCase):
    """The threshold-carrying tier table: severest firing tier wins; the
    lowering tier needs near-certainty."""

    def ev(self, **overrides):
        return {qid: {"p": overrides.get(qid, 0.0), "band": "yes"} for qid in NOUL_IDS}

    def test_durability_implies_critical(self):
        self.assertEqual(
            evidence_risk(self.ev(touches_durability_format=0.9)), "critical"
        )

    def test_auth_at_yes_boundary_implies_critical(self):
        self.assertEqual(evidence_risk(self.ev(touches_auth_or_trust=0.7)), "critical")

    def test_public_contract_at_yes_boundary_implies_high(self):
        self.assertEqual(evidence_risk(self.ev(touches_public_contract=0.7)), "high")

    def test_ci_gates_and_dependency_imply_high(self):
        self.assertEqual(evidence_risk(self.ev(touches_ci_or_gates=0.8)), "high")
        self.assertEqual(evidence_risk(self.ev(adds_dependency=0.75)), "high")

    def test_low_tier_needs_near_certainty(self):
        self.assertEqual(evidence_risk(self.ev(docs_or_tests_only=0.9)), "low")
        self.assertIsNone(evidence_risk(self.ev(docs_or_tests_only=0.89)))
        self.assertIsNone(evidence_risk(self.ev(docs_or_tests_only=0.7)))

    def test_durability_outranks_contract(self):
        self.assertEqual(
            evidence_risk(
                self.ev(touches_durability_format=0.7, touches_public_contract=0.95)
            ),
            "critical",
        )


class EvaluateRiskTests(unittest.TestCase):
    """Risk composition: low-confidence flag, evidence raise, docs-only lowering."""

    def test_low_confidence_flag_below_threshold(self):
        custom = answers()
        custom["complexity"] = choice_answer("low", 0.45)
        result = evaluate(payload(answers_override=custom), NO_MECHANICAL)
        self.assertTrue(result["complexity"]["low_confidence"])
        self.assertFalse(result["risk"]["low_confidence"])

    def test_evidence_raises_direct_answer(self):
        result = evaluate(
            payload(risk="medium", nouls={"touches_durability_format": 0.9}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["risk"]["level"], "critical")
        self.assertIn(
            ("evidence", "raised medium→critical by evidence"),
            result["risk"]["notes"],
        )

    def test_near_certain_docs_only_lowers(self):
        result = evaluate(
            payload(risk="medium", nouls={"docs_or_tests_only": 0.95}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["risk"]["level"], "low")
        self.assertIn(
            ("evidence", "lowered medium→low by docs_or_tests_only evidence"),
            result["risk"]["notes"],
        )

    def test_yes_band_docs_only_below_lowering_bar_stays(self):
        result = evaluate(
            payload(risk="medium", nouls={"docs_or_tests_only": 0.8}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["risk"]["level"], "medium")
        self.assertEqual(result["risk"]["notes"], [])

    def test_higher_evidence_beats_docs_only_lowering(self):
        result = evaluate(
            payload(
                risk="medium",
                nouls={"docs_or_tests_only": 0.95, "touches_public_contract": 0.8},
            ),
            NO_MECHANICAL,
        )
        self.assertEqual(result["risk"]["level"], "high")


class EvaluateChangelogTests(unittest.TestCase):
    """Changelog composition: mechanical settle, major-jump floor, evidence raise."""

    def test_settles_overrides_model_and_evidence(self):
        result = evaluate(
            payload(
                changelog="user-facing",
                nouls={"changes_user_observable_behavior": 0.95},
            ),
            SETTLES,
        )
        self.assertEqual(result["changelog"]["level"], "none")
        self.assertIn(
            ("file-shape", "docs/tests-only diff — nothing ships"),
            result["changelog"]["notes"],
        )
        self.assertFalse(
            any(kind == "evidence" for kind, _ in result["changelog"]["notes"])
        )

    def test_floor_lifts_a_none_answer(self):
        result = evaluate(
            payload(changelog="none", nouls={"changes_user_observable_behavior": 0.2}),
            FLOOR,
        )
        self.assertEqual(result["changelog"]["level"], "internal")
        self.assertIn(
            ("file-shape", "major-version dependency jump"),
            result["changelog"]["notes"],
        )

    def test_floor_yields_to_observable_evidence(self):
        result = evaluate(
            payload(changelog="none", nouls={"changes_user_observable_behavior": 0.9}),
            FLOOR,
        )
        self.assertEqual(result["changelog"]["level"], "user-facing")
        notes = result["changelog"]["notes"]
        self.assertIn(("file-shape", "major-version dependency jump"), notes)
        self.assertIn(
            (
                "evidence",
                "raised internal→user-facing by "
                "changes_user_observable_behavior evidence",
            ),
            notes,
        )

    def test_observable_evidence_raises_model_answer(self):
        result = evaluate(
            payload(changelog="internal", nouls={"changes_user_observable_behavior": 0.9}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["changelog"]["level"], "user-facing")
        self.assertIn(
            (
                "evidence",
                "raised internal→user-facing by "
                "changes_user_observable_behavior evidence",
            ),
            result["changelog"]["notes"],
        )

    def test_model_user_facing_needs_no_raise(self):
        result = evaluate(
            payload(changelog="user-facing", nouls={"changes_user_observable_behavior": 0.9}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["changelog"]["level"], "user-facing")
        self.assertEqual(result["changelog"]["notes"], [])

    def test_uncertain_observable_leaves_model_answer(self):
        result = evaluate(
            payload(changelog="none", nouls={"changes_user_observable_behavior": 0.5}),
            NO_MECHANICAL,
        )
        self.assertEqual(result["changelog"]["level"], "none")


class StrictModelPayloadTests(unittest.TestCase):
    """The model-answer boundary keeps the gh edge's strictness."""

    def answers_with(self, qid, answer):
        base = answers()
        base[qid] = answer
        return base

    def test_noul_numeric_string_fails_loud(self):
        with self.assertRaises(ClassifyError):
            evaluate(
                payload(answers_override=self.answers_with(
                    "touches_durability_format", {"type": "noul", "noul": "0.9"}
                )),
                NO_MECHANICAL,
            )

    def test_noul_bool_fails_loud(self):
        with self.assertRaises(ClassifyError):
            evaluate(
                payload(answers_override=self.answers_with(
                    "touches_durability_format", {"type": "noul", "noul": True}
                )),
                NO_MECHANICAL,
            )

    def test_noul_out_of_range_fails_loud(self):
        with self.assertRaises(ClassifyError):
            evaluate(
                payload(answers_override=self.answers_with(
                    "touches_durability_format", {"type": "noul", "noul": 1.7}
                )),
                NO_MECHANICAL,
            )

    def test_choice_probability_string_fails_loud(self):
        answer = {
            "type": "choice",
            "choice": "low",
            "probabilities": {"low": "0.9", "other": 0.1},
        }
        with self.assertRaises(ClassifyError):
            evaluate(
                payload(answers_override=self.answers_with("complexity", answer)),
                NO_MECHANICAL,
            )

    def test_off_criteria_choice_fails_loud(self):
        answer = {
            "type": "choice",
            "choice": "extreme",
            "probabilities": {"extreme": 0.9},
        }
        with self.assertRaises(ClassifyError):
            evaluate(
                payload(answers_override=self.answers_with("risk", answer)),
                NO_MECHANICAL,
            )


class NormalizePrTests(unittest.TestCase):
    """Strict fields via the shared gh policy — never a fabricated default."""

    def well_formed(self):
        return {
            "number": 5,
            "title": "fix(cli): x",
            "body": None,
            "isDraft": True,
            "headRefOid": "abc",
            "files": [{"path": "a.rs", "additions": 2, "deletions": 1}],
        }

    def test_fields_normalize_null_title_and_body(self):
        payload = self.well_formed()
        payload["title"] = None
        record = normalize_pr(payload)
        self.assertEqual(record.title, "")
        self.assertEqual(record.body, "")
        self.assertTrue(record.is_draft)
        self.assertEqual(record.files, [FileStat("a.rs", 2, 1)])

    def test_missing_files_key_fails_loud(self):
        payload = self.well_formed()
        del payload["files"]
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)

    def test_file_missing_additions_fails_loud(self):
        payload = self.well_formed()
        del payload["files"][0]["additions"]
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)

    def test_non_int_additions_fails_loud(self):
        payload = self.well_formed()
        payload["files"][0]["additions"] = "2"
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)

    def test_bool_additions_fails_loud(self):
        payload = self.well_formed()
        payload["files"][0]["additions"] = True
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)

    def test_string_isdraft_fails_loud(self):
        payload = self.well_formed()
        payload["isDraft"] = "false"
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)

    def test_falsy_non_string_title_fails_loud(self):
        payload = self.well_formed()
        payload["title"] = 0
        with self.assertRaises(ClassifyError):
            normalize_pr(payload)


class LabelNamesTests(unittest.TestCase):
    """Both gh label payload shapes decode strictly — the first CI run
    crashed iterating the pr-view wrapper as if it were the list."""

    def test_bare_label_list(self):
        payload = [{"name": "bug"}, {"name": "dependencies"}]
        self.assertEqual(
            label_names(payload, "gh label list"), ["bug", "dependencies"]
        )

    def test_wrapped_pr_view_labels(self):
        payload = {"labels": [{"name": "complexity:low"}]}
        self.assertEqual(
            label_names(payload, "gh pr view labels"), ["complexity:low"]
        )

    def test_malformed_entry_fails_loud(self):
        with self.assertRaises(ClassifyError):
            label_names(["bug"], "gh label list")

    def test_entry_missing_name_fails_loud(self):
        with self.assertRaises(ClassifyError):
            label_names([{"color": "ffffff"}], "gh label list")

    def test_non_list_fails_loud(self):
        with self.assertRaises(ClassifyError):
            label_names({"labels": "bug"}, "gh pr view labels")


class RenderTests(unittest.TestCase):
    def test_labels_and_notes_render(self):
        result = evaluate(
            payload(
                changelog="none",
                nouls={"changes_user_observable_behavior": 0.9},
            ),
            SETTLES,
        )
        text = render(result, pr(["docs/adr/x.md"]), dry_run=True)
        self.assertIn("labels: complexity:low, risk:low, changelog:none", text)
        self.assertIn("file-shape: docs/tests-only diff", text)
        self.assertIn("(dry run — nothing set)", text)

    def test_draft_marker_and_wanted_labels(self):
        result = evaluate(payload(), NO_MECHANICAL)
        text = render(result, pr(["src/a.rs"], is_draft=True), dry_run=False)
        self.assertIn("[draft]", text)
        self.assertEqual(
            wanted_labels(result),
            ["complexity:low", "risk:low", "changelog:none"],
        )


class CrossModuleTests(unittest.TestCase):
    """The family shares one inventory and one typed error — identity,
    not value equality, so a re-derived copy fails here."""

    def test_policy_shares_the_contract_not_a_copy(self):
        self.assertIs(SUBJECT.LABELS, CONTRACT.LABELS)
        self.assertIs(SUBJECT.QUESTIONS, CONTRACT.QUESTIONS)
        self.assertIs(SUBJECT.RISK_EVIDENCE_TIERS, CONTRACT.RISK_EVIDENCE_TIERS)

    def test_policy_uses_the_shared_shapes(self):
        self.assertIs(SUBJECT.Section, DIFF.Section)
        self.assertIs(SUBJECT.ClassifyError, DIFF.ClassifyError)

    def test_io_shares_the_lowest_layer(self):
        self.assertIs(IO.Section, DIFF.Section)
        self.assertIs(IO.ClassifyError, DIFF.ClassifyError)
        self.assertIs(IO.LABELS, CONTRACT.LABELS)
        self.assertIs(IO.QUESTIONS, CONTRACT.QUESTIONS)


if __name__ == "__main__":
    unittest.main()
