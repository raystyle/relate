"""The classifier's model contract — the pinned facts the policy consults.

Everything sent to, or answered by, the model lives here as literal data:
the dimension inventory (severity-ordered levels with their label
colors), the three Choice questions, the nine evidence Nouls, and the
evidence-tier table with each tier's firing threshold.
scripts/pr_classify.py holds only policy — how answers compose into
labels — and imports this module; the split is the repo's contract/engine
separation (the stellar structure pass pre-announced the seam). The test
suite pins every cross-reference: criteria keys match label keys, tier
keys match the noul inventory with the tierless set spelled out, and the
order tuples derive from the inventory.
"""

from __future__ import annotations

from typing import Any

API_URL = "https://api.fireworks.ai/inference/v1/systemone"
MODEL = "accounts/fireworks/models/rune"

# The one yes-boundary: a Noul at or above YES_P reads yes, at or below
# NO_P no, between them uncertain — reads_yes consults this, so the band
# and every policy threshold agree at the boundary.
YES_P = 0.7
NO_P = 0.3
# Lowering risk needs near-certainty; raising does not.
DOCS_ONLY_LOWER_P = 0.9
# A chosen option below this is flagged (the label is still set — labels
# are informational, not gates).
LOW_CONFIDENCE_P = 0.5

# The one inventory (the code-shape rule: no parallel tables over one
# vocabulary): severity-ordered levels per dimension, each with its label
# color. LABELS, CHOICE_IDS, RISK_ORDER, and CHANGELOG_ORDER derive from
# this table, and StructureTests pins it against the question criteria.
DIMENSIONS: dict[str, tuple[tuple[str, str], ...]] = {
    "complexity": (
        ("low", "#2ea043"),
        ("medium", "#d29922"),
        ("high", "#f85149"),
    ),
    "risk": (
        ("low", "#2ea043"),
        ("medium", "#d29922"),
        ("high", "#ffa657"),
        ("critical", "#f85149"),
    ),
    "changelog": (
        ("none", "#8b949e"),
        ("internal", "#58a6ff"),
        ("user-facing", "#bc8cff"),
    ),
}
LABELS: dict[str, dict[str, str]] = {
    dimension: dict(levels) for dimension, levels in DIMENSIONS.items()
}
CHOICE_IDS = tuple(DIMENSIONS)
RISK_ORDER = tuple(level for level, _ in DIMENSIONS["risk"])
CHANGELOG_ORDER = tuple(level for level, _ in DIMENSIONS["changelog"])
LABEL_DESCRIPTIONS = {
    "complexity": "Reviewer effort to verify correctness (set by pr_classify)",
    "risk": "Blast radius if the change is wrong (set by pr_classify)",
    "changelog": "Release-notes visibility; the fragment kind to file (set by pr_classify)",
}

# The risk tier each evidence question implies, with the probability it
# must read before firing: the raising tiers at YES_P, the one lowering
# tier at DOCS_ONLY_LOWER_P — near-certainty — so evaluate trusts a
# returned "low" without re-gating the question. StructureTests pins the
# keys against the noul inventory, tierless questions included.
RISK_EVIDENCE_TIERS: dict[str, tuple[str, float]] = {
    "touches_durability_format": ("critical", YES_P),
    "touches_auth_or_trust": ("critical", YES_P),
    "touches_public_contract": ("high", YES_P),
    "touches_ci_or_gates": ("high", YES_P),
    "adds_dependency": ("high", YES_P),
    "docs_or_tests_only": ("low", DOCS_ONLY_LOWER_P),
}


def _noul(statement: str, when_true: str, when_false: str) -> dict[str, Any]:
    return {
        "type": "noul",
        "instructions": statement,
        "criteria": {"true": when_true, "false": when_false},
    }


QUESTIONS: dict[str, Any] = {
    "complexity": {
        "type": "choice",
        "instructions": (
            "How much effort does a competent reviewer of this repository need "
            "to verify this pull request is correct? Judge from `title`, "
            "`description`, `adr_documents`, `files`, and `patch`."
        ),
        "criteria": {
            "low": (
                "Verifiable from the diff alone: docs, comments, tests, "
                "formatting, single-file mechanical edits, or a copy of an "
                "existing pattern. No new concepts."
            ),
            "medium": (
                "One concern across several files or crates, following an "
                "existing pattern; needs familiarity with one subsystem's "
                "internals; new tests in an existing harness."
            ),
            "high": (
                "Cross-crate or cross-layer reasoning, a new concept (executor "
                "operator, protocol message, storage format, public API "
                "surface), concurrency or lifetimes, or lands/updates an ADR."
            ),
        },
    },
    "risk": {
        "type": "choice",
        "instructions": (
            "If this pull request ships and is wrong, what is the worst "
            "realistic blast radius? Judge from what the diff changes, not "
            "the directory it lives in (`patch`, `files`, `adr_documents`)."
            "A large diff of generated or vendored files is not risky by "
            "itself. Risk follows what ships: documentation and ADR text "
            "ship no runtime behavior."
        ),
        "criteria": {
            "low": (
                "No shipped runtime behavior changes: documentation (landing "
                "or updating an ADR included — it records a decision, ships "
                "nothing), test-only, comments, formatting."
            ),
            "medium": (
                "Internal runtime behavior, guarded by existing tests and "
                "gates; a revert fully heals."
            ),
            "high": (
                "A public contract or gate surface: public Rust API, C ABI, "
                "Python wheel, Bolt/HTTP/MCP protocol, CLI flags or help, "
                "dependency manifests, anything CI executes or gates on, "
                "agent-instruction surfaces."
            ),
            "critical": (
                "A bug could lose or corrupt persisted data or grant "
                "unauthorized access: WAL/log/snapshot/Parquet formats, auth "
                "or token handling, extension install/trust tiers, "
                "upgrade/migration paths."
            ),
        },
    },
    "changelog": {
        "type": "choice",
        "instructions": (
            "When this pull request ships, who is affected differently? "
            "Judge what the patch ships, not what the text describes: the "
            "PR body and `adr_documents` may describe effects this patch "
            "does not land — only changes present in `patch` count. A user "
            "of the product (CLI user, client developer, operator) "
            "observing different output, results, errors, performance, "
            "footprint, or defaults is user-facing even when the whole "
            "diff is engine-internal; only maintainers changing how they "
            "work is internal; nothing observable changing is none."
        ),
        "criteria": {
            "none": (
                "Nothing observable changes: internal mechanics, mechanical "
                "refactors with identical behavior, docs or test-only "
                "changes, routine dependency bumps."
            ),
            "internal": (
                "Maintainers must know or do something different while "
                "users observe nothing: tooling or CI migrations, baseline "
                "policy, changed conventions, a major-version dependency "
                "jump, consolidation campaigns. Not for behavior users can "
                "see (user-facing) or routine hygiene (none)."
            ),
            "user-facing": (
                "A user sees or does something different: CLI output, "
                "flags, or help, query results or error text, client API "
                "or protocol behavior, real-workload performance, storage "
                "footprint, a changed default — wherever the code lives. "
                "Not for refactors that keep behavior identical (internal)."
            ),
        },
    },
    "touches_durability_format": _noul(
        "This pull request's patch changes how data is durably stored or "
        "encoded: WAL, log format, snapshot or Parquet codecs, or on-disk "
        "vector precision.",
        "A durable-storage or encoding format is changed.",
        "No durable-storage or encoding format is changed.",
    ),
    "touches_auth_or_trust": _noul(
        "This pull request's patch changes authentication, token handling, "
        "or extension install/trust verification.",
        "Authentication, token, or trust-tier code is changed.",
        "No authentication, token, or trust-tier code is changed.",
    ),
    "touches_public_contract": _noul(
        "This pull request's patch changes a client-facing contract: public "
        "Rust API, the C ABI, the Python wheel, Bolt/HTTP/MCP wire behavior, "
        "or CLI flags/help text.",
        "A client-facing contract is changed.",
        "No client-facing contract is changed.",
    ),
    "touches_ci_or_gates": _noul(
        "This pull request's patch changes anything CI executes or gates on: "
        ".github/workflows, gate scripts, committed baselines.",
        "A CI or gate surface is changed.",
        "No CI or gate surface is changed.",
    ),
    "adds_dependency": _noul(
        "This pull request's patch adds or upgrades a dependency, beyond "
        "lockfile churn.",
        "A dependency is added or upgraded.",
        "No dependency changes.",
    ),
    "docs_or_tests_only": _noul(
        "This pull request's patch alters no shipped runtime behavior: only "
        "documentation (ADRs included), comments, tests, or formatting. Code "
        "that runs when the product runs is runtime behavior even if the "
        "diff also carries tests and docs.",
        "Only docs, comments, tests, or formatting change.",
        "The patch alters shipped runtime behavior.",
    ),
    "cross_group_change": _noul(
        "This pull request's patch changes files in two or more of the "
        "workspace groups relate/, surfaces/, testing/, extensions/, "
        "clients/.",
        "Files change in two or more workspace groups.",
        "The patch stays within one workspace group or non-code paths.",
    ),
    "lands_adr": _noul(
        "This pull request's patch adds or updates a decision record under "
        "docs/adr/.",
        "An ADR is added or updated.",
        "No ADR is added or updated.",
    ),
    "changes_user_observable_behavior": _noul(
        "The patch's code changes what a user of the product observes when "
        "running it: output, results, error text, performance, storage "
        "footprint, or a default. Judge the shipped code only — effects "
        "described in the PR body or ADR documents that the patch does not "
        "land do not count.",
        "Shipped code changes something a user observes.",
        "Shipped code changes nothing a user observes.",
    ),
}

# The noul half of the question inventory, declared once beside CHOICE_IDS
# — evaluate iterates it instead of re-filtering the tagged table.
NOUL_IDS = tuple(
    qid for qid, spec in QUESTIONS.items() if spec["type"] != "choice"
)


def label_name(dimension: str, level: str) -> str:
    """The one spelling of a label name over this inventory; the
    owned-label prefixes derive from it (label_name(dimension, "") is
    the prefix)."""
    return f"{dimension}:{level}"
