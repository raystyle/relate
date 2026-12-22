"""The one Actions step-summary append.

spec_harness_common.py owned this door for the spec-harness readers; the
PR classifier needed the same policy and a second copy had already
drifted on the separator — so the append lives here exactly once, and
both families call it.
"""

from __future__ import annotations

import os


def append_step_summary(text: str) -> None:
    """Append `text` to the job's step summary ($GITHUB_STEP_SUMMARY), and
    nowhere when the variable is unset. The write is an append, never a
    truncate — a lane that appends twice keeps both outputs."""
    step_summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if step_summary:
        with open(step_summary, "a", encoding="utf-8") as f:
            f.write(text + "\n\n")
