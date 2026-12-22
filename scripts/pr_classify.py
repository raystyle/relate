#!/usr/bin/env python3
"""pr_classify: label a PR's Complexity, Risk, and changelog visibility with Fireworks' Rune decision model.

Every PR — drafts included — carries three labels: `complexity:low|medium|high`
(effort to verify correctness), `risk:low|medium|high|critical` (blast radius
if the change is wrong), and `changelog:none|internal|user-facing` (what a
release-notes reader needs told — ADR-0627's fragment kinds; AGENTS.md sends
a merging agent to this label before the flip).

Rune (`accounts/fireworks/models/rune`) is a System One decision model: it
reads one state document and answers typed questions with calibrated
probabilities in a single pass — no generated text, zero output tokens
(`POST /inference/v1/systemone`). The three labels come from Choice
questions; nine Noul evidence questions ride the same pass as an audit
trail and a cross-check: evidence-implied risk can raise the direct answer,
and a near-certain docs-only read lowers it to risk:low.

Four modules, one seam each, imported strictly downward: the model
contract (questions, inventory, threshold-carrying tier table, the
label-name spelling) in scripts/pr_classify_contract.py; the diff and
state-document layer (Section, the cut, the budget, the assembly — and
the family's typed error) in scripts/pr_classify_diff.py; the transport
(gh I/O, the model call, label writes) in scripts/pr_classify_io.py;
and this file — the composition policy and the CLI that wires the
layers together.

Policy lives in code, never in the model: a chosen option below
LOW_CONFIDENCE_P is flagged (the label is still set — labels are
informational, not gates); the changelog level is composed —
docs/tests-only and dependency-only diffs are settled by file shape alone,
otherwise the model's answer stands unless user-observable evidence raises
it.

Usage:
    FIREWORKS_API_KEY=... scripts/pr_classify.py --pr 123
                                        [--repo OWNER/NAME]
                                        [--dry-run] [--json] [--print-state]

Flags:
    --pr N        required; the pull request to classify
    --repo R      OWNER/NAME; default: the checkout's repository
    --dry-run     classify and print; touch nothing on GitHub
    --json        machine-readable result on stdout
    --print-state build the state document and print its size budget,
                  without calling the model (no API key needed)

Without --dry-run the script ensures every label in LABELS exists,
set-replaces the PR's complexity:*/risk:*/changelog:* labels (other labels
untouched), and appends a summary to $GITHUB_STEP_SUMMARY when running
under GitHub Actions.

Requires: gh (authenticated), python3, FIREWORKS_API_KEY in the environment
(unless --print-state).
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
from enum import Enum
from pathlib import Path
from typing import Any, NamedTuple

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)
_LIB_DIR = str(Path(_SCRIPTS_DIR) / "lib")
if _LIB_DIR not in sys.path:
    sys.path.insert(0, _LIB_DIR)

from gh import resolve_repo, strict_number  # noqa: E402 — the one gh policy (scripts/lib/gh.py)
from step_summary import append_step_summary  # noqa: E402 — the one Actions summary append
from pr_classify_contract import (  # noqa: E402 — the pinned model contract
    CHOICE_IDS,
    LABELS,
    LOW_CONFIDENCE_P,
    NO_P,
    NOUL_IDS,
    QUESTIONS,
    RISK_EVIDENCE_TIERS,
    RISK_ORDER,
    YES_P,
    label_name,
)
from pr_classify_diff import (  # noqa: E402 — the diff layer: the cut and the typed error
    ClassifyError,
    Section,
    split_sections,
)
from pr_classify_state import (  # noqa: E402 — the state-document layer: budget and assembly
    LOCKFILE_BASENAMES,
    MAX_STATE_CHARS,
    build_state,
)
from pr_classify_io import (  # noqa: E402 — the transport layer
    Pr,
    classify,
    collect_adrs,
    ensure_labels,
    fetch_changed_files,
    fetch_patch,
    fetch_pr,
    set_labels,
)


# Manifests whose whole-diff edits are dependency changes: a same-major
# version multiset across +/- lines is a routine bump, a changed major is
# a major jump (mechanical changelog levels — mechanical_changelog).
MANIFEST_BASENAMES = ("Cargo.toml", "package.json", *LOCKFILE_BASENAMES)
_MANIFEST_VERSION = re.compile(r'"[~^]?(\d+)\.')


class MechanicalMode(Enum):
    """The two mechanical verdict modes; the level each implies is the
    variant's own fact, never a second table."""

    SETTLES = "settles"  # changelog:none — absolute, nothing ships
    FLOOR = "floor"      # changelog:internal — raisable by evidence


class MechanicalChangelog(NamedTuple):
    """The file-shape verdict, its modes carried in the type:

    - SETTLES — the shape answers absolutely (`changelog:none`); no
      evidence raises it, because nothing ships
    - FLOOR — a major-version dependency jump (`changelog:internal`);
      user-observable evidence can still raise it
    - `None` — the shape answers nothing; the model's answer governs
    """

    mode: MechanicalMode
    note: str

    @property
    def level(self) -> str:
        """The changelog level the mode settles or floors at."""
        return "none" if self.mode is MechanicalMode.SETTLES else "internal"


_RISK_RANK = {level: index for index, level in enumerate(RISK_ORDER)}


def severer(a: str, b: str) -> str:
    """The severer of two risk levels — the one ranking spelling, consulted
    by evidence composition and evaluate alike."""
    return a if _RISK_RANK[a] >= _RISK_RANK[b] else b


def is_manifest(path: str) -> bool:
    return path.rsplit("/", 1)[-1] in MANIFEST_BASENAMES


def manifest_version_majors(patch: str) -> tuple[list[int], list[int]]:
    """Majors of every quoted dotted version on added/removed lines.

    A pure version bump keeps the multiset of majors identical; a
    major-version jump changes it. Unquoted lockfile headers (`version = 4`)
    never match, and base64/hex checksums cannot contain a digits-then-dot
    run right after a quote.
    """
    old: list[int] = []
    new: list[int] = []
    for line in patch.splitlines():
        if line.startswith(("+++", "---")) or not line.startswith(("+", "-")):
            continue
        match = _MANIFEST_VERSION.search(line[1:])
        if match:
            (new if line[0] == "+" else old).append(int(match.group(1)))
    return old, new


def is_documentation_or_test(path: str) -> bool:
    """Docs and test files — a diff made only of these ships nothing.

    One convention table over the repository's actual layout: the
    markdown/rst docs, per-crate tests/ directories, and the test-file
    suffixes. The testing/ workspace GROUP is deliberately absent — three
    of its four members are shipped tooling, and a group is a
    build-layout fact, not a test fact."""
    if path.endswith((".md", ".rst")):
        return True
    if "tests" in path.split("/"):
        return True
    return path.endswith(("tests.rs", "_test.go", ".spec.ts", ".test.ts", ".snap"))


def mechanical_changelog(sections: list[Section]) -> MechanicalChangelog | None:
    """Deterministic changelog level for shapes the section paths already
    answer. One parse of the diff, in the layer that already holds it:
    the caller passes the split sections, not the raw patch.

    None when the shape is not mechanical and the model's answer governs.
    Docs/tests-only and same-major dependency-bump diffs ship nothing
    observable — SETTLES. A major-version jump is FLOOR: evidence of
    observable change can still raise it.
    """
    if not sections:
        return None
    paths = {section.path for section in sections}
    if all(is_documentation_or_test(path) for path in paths):
        return MechanicalChangelog(
            MechanicalMode.SETTLES, "docs/tests-only diff — nothing ships"
        )
    if all(is_manifest(path) for path in paths):
        manifest_text = "".join(
            section.text for section in sections if is_manifest(section.path)
        )
        old, new = manifest_version_majors(manifest_text)
        if old and len(old) == len(new):
            if sorted(old) == sorted(new):
                return MechanicalChangelog(
                    MechanicalMode.SETTLES, "dependency bump, no major jump"
                )
            return MechanicalChangelog(
                MechanicalMode.FLOOR, "major-version dependency jump"
            )
    return None


def reads_yes(p: float) -> bool:
    """The one yes-boundary (the contract's YES_P): a Noul at or above it
    reads yes — the band and every policy threshold consult this, so the
    audit trail and the action cannot disagree at the boundary."""
    return p >= YES_P


def noul_band(p: float) -> str:
    if reads_yes(p):
        return "yes"
    if p <= NO_P:
        return "no"
    return "uncertain"


def evidence_risk(evidence: dict[str, dict[str, Any]]) -> str | None:
    """The risk tier the evidence implies, or None when it says nothing.

    The severest firing tier wins; each question's firing threshold rides
    its table entry (the lowering tier's near-certain bar included), so
    evaluate trusts a returned "low" without re-gating the question.
    """
    tier: str | None = None
    for qid, (implied, threshold) in RISK_EVIDENCE_TIERS.items():
        if evidence[qid]["p"] >= threshold:
            tier = implied if tier is None else severer(implied, tier)
    return tier


def _answer(answers: dict[str, Any], qid: str, key: str) -> dict[str, Any]:
    """The one presence guard: answers[qid] is an object carrying `key`."""
    answer = answers.get(qid)
    if not isinstance(answer, dict) or key not in answer:
        raise ClassifyError(f"missing {key} answer for {qid!r}")
    return answer


def _strict_prob(value: Any, question: str) -> float:
    """A probability in [0, 1]: the shared numeric strictness
    (gh.strict_number) plus the probability's own bound."""
    number = strict_number(
        value, error=ClassifyError, what=f"model answer for {question!r}"
    )
    if not 0.0 <= number <= 1.0:
        raise ClassifyError(
            f"model answer for {question!r} is outside [0, 1]: {value!r}"
        )
    return float(number)


def evaluate(
    payload: dict[str, Any], mechanical: MechanicalChangelog | None
) -> dict[str, Any]:
    """Answers → labels + flags. Evidence raises risk, near-certain
    docs-only lowers it; changelog is settled by file shape when it can
    be, else the model's answer stands unless user-observable evidence
    raises it. Every level move is a note on its dimension, one shape."""
    answers = payload["answers"]
    result: dict[str, Any] = {}
    for qid in CHOICE_IDS:
        answer = _answer(answers, qid, "choice")
        choice = answer["choice"]
        if choice not in QUESTIONS[qid]["criteria"]:
            raise ClassifyError(f"unknown choice for {qid!r}: {choice!r}")
        probabilities = answer.get("probabilities")
        if not isinstance(probabilities, dict) or choice not in probabilities:
            raise ClassifyError(f"missing probabilities for {qid!r}")
        p = _strict_prob(probabilities[choice], qid)
        result[qid] = {
            "level": choice,
            "p": p,
            "probabilities": probabilities,
            "low_confidence": p < LOW_CONFIDENCE_P,
            "notes": [],
        }
    evidence: dict[str, dict[str, Any]] = {}
    for qid in NOUL_IDS:
        answer = _answer(answers, qid, "noul")
        p = _strict_prob(answer["noul"], qid)
        evidence[qid] = {"p": p, "band": noul_band(p)}
    result["evidence"] = evidence
    derived = evidence_risk(evidence)
    direct = result["risk"]["level"]
    if derived is not None and derived != direct:
        if severer(derived, direct) == derived:
            result["risk"]["level"] = derived
            result["risk"]["notes"].append(
                ("evidence", f"raised {direct}→{derived} by evidence")
            )
        else:  # the one lowering tier, already gated at its own threshold
            result["risk"]["level"] = "low"
            result["risk"]["notes"].append(
                ("evidence", f"lowered {direct}→low by docs_or_tests_only evidence")
            )
    if mechanical is not None and mechanical.mode is MechanicalMode.SETTLES:
        result["changelog"]["level"] = mechanical.level
        result["changelog"]["notes"].append(("file-shape", mechanical.note))
    else:
        if (
            mechanical is not None
            and mechanical.mode is MechanicalMode.FLOOR
            and result["changelog"]["level"] == "none"
        ):
            result["changelog"]["level"] = mechanical.level
            result["changelog"]["notes"].append(("file-shape", mechanical.note))
        observable = evidence["changes_user_observable_behavior"]["p"]
        if reads_yes(observable) and result["changelog"]["level"] != "user-facing":
            result["changelog"]["notes"].append(
                (
                    "evidence",
                    f"raised {result['changelog']['level']}→user-facing by "
                    "changes_user_observable_behavior evidence",
                )
            )
            result["changelog"]["level"] = "user-facing"
    result["usage"] = payload.get("usage")
    return result


def wanted_labels(result: dict[str, Any]) -> list[str]:
    return [
        label_name(dimension, result[dimension]["level"])
        for dimension in LABELS
    ]


def render(result: dict[str, Any], pr: Pr, dry_run: bool) -> str:
    lines = [f'PR #{pr.number} "{pr.title}"' + (" [draft]" if pr.is_draft else "")]
    for dimension in LABELS:
        entry = result[dimension]
        flags = []
        if entry["low_confidence"]:
            flags.append(f"low-confidence (<{LOW_CONFIDENCE_P})")
        for kind, text in entry["notes"]:
            flags.append(text if kind == "evidence" else f"{kind}: {text}")
        suffix = f"  ({', '.join(flags)})" if flags else ""
        lines.append(
            f"{dimension}: {entry['level']}  p={entry['p']:.2f}{suffix}"
        )
    lines.append("evidence:")
    for qid, entry in result["evidence"].items():
        lines.append(f"  {qid}  {entry['p']:.2f}  {entry['band']}")
    if result["usage"]:
        lines.append(f"tokens: {json.dumps(result['usage'])}")
    labels = ", ".join(wanted_labels(result))
    lines.append(f"labels: {labels}" + ("  (dry run — nothing set)" if dry_run else ""))
    return "\n".join(lines)


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--pr", type=int, required=True, help="pull request number")
    parser.add_argument("--repo", help="OWNER/NAME; default: the checkout's repo")
    parser.add_argument("--dry-run", action="store_true", help="print, touch nothing")
    parser.add_argument("--json", action="store_true", help="machine-readable output")
    parser.add_argument(
        "--print-state",
        action="store_true",
        help="build the state document, print its budget, skip the model",
    )
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    repo = args.repo if args.repo is not None else resolve_repo(error=ClassifyError)
    files = fetch_changed_files(repo, args.pr)
    pr = fetch_pr(repo, args.pr, files)
    patch = fetch_patch(repo, pr, files)
    if not patch.strip():
        print(f"PR #{args.pr}: no diff yet — nothing to classify")
        return 0
    sections = split_sections(patch)
    adrs = collect_adrs(repo, pr, sections)
    state = build_state(repo, pr, sections, adrs)
    if args.print_state:
        sizes = {key: len(json.dumps(value)) for key, value in state.items()}
        total = sum(sizes.values())
        print(f"state: {total} chars (budget {MAX_STATE_CHARS})")
        for key, size in sorted(sizes.items(), key=lambda kv: -kv[1]):
            print(f"  {key}: {size}")
        for note in state["omitted"]:
            print(f"  omitted: {note}")
        print("preview: " + json.dumps(state)[:800] + "…")
        return 0
    api_key = os.environ.get("FIREWORKS_API_KEY")
    if not api_key:
        raise ClassifyError("FIREWORKS_API_KEY is not set")
    result = evaluate(classify(state, api_key), mechanical_changelog(sections))
    text = render(result, pr, args.dry_run)
    if args.json:
        print(json.dumps(result, indent=2))
    else:
        print(text)
    if not args.dry_run:
        ensure_labels(repo)
        set_labels(repo, args.pr, wanted_labels(result))
        append_step_summary(text)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except ClassifyError as error:
        print(f"pr_classify: {error}", file=sys.stderr)
        sys.exit(1)
