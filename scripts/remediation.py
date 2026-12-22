"""The one remediation block a failing gate prints (stdlib only).

A gate that can fail a PR or main says what failed (its own output), then
this block: why the rule exists, how to fix it, and where to escalate when
the fix is not the author's call. `scripts/remediation.sh` prints the same
shape for shell gates. Nothing here decides a verdict.
"""
import sys

GATES_DOC = "docs/testing/verification-gates.md"


def block(gate: str, rule: str, fix: str, escalate: str | None) -> str:
    """The text only, so a test can assert on it."""
    lines = [
        "",
        f"---- {gate} failed ----",
        f"Why it is a rule: {rule}",
        f"How to fix: {fix}",
        f"Escalate when: {escalate}" if escalate else "Escalation: none; fix the finding.",
        f"All gates: {GATES_DOC}",
    ]
    return "\n".join(lines) + "\n"


def emit(gate: str, rule: str, fix: str, escalate: str | None) -> None:
    sys.stderr.write(block(gate, rule, fix, escalate))
