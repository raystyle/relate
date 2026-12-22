#!/usr/bin/env python3
"""The accepted-before-merge gate (AGENTS.md §1), one orthogonal rule
in its own module beside the number checker.

An implementation change — one touching any path outside the prose
surface (outside ``docs/`` and ``.changes/`` and other than a
root-level ``.md`` file) — merges only with its governing ADR agreed.
Two forms are mechanically checkable, and both live here:

- The co-land form: such a change that adds an ADR must add it already
  agreed — ``status: accepted`` or ``status: superseded``, the two
  statuses a decision reaches through maintainer agreement
  (docs/adr-vault.md); ``proposed`` means not yet agreed and never
  rides to ``main`` beside the code that implements it.
- The title form: every ``ADR-NNNN`` the pull request title cites must
  name an ADR that exists in the tree under review and is agreed — the
  trailing-parenthetical tracking convention of
  docs/pr-descriptions.md. The checker passes the title through
  ``--pr-title``; the CI job feeds it from the ``pull_request``
  context, and an absent or empty title skips the leg.

A prose-only change may still land a ``proposed`` ADR: the mint-ahead
flow, where the ADR lands alone and the later implementation PR flips
it to ``accepted`` — a flip that change must then carry, a review rule
this gate cannot map and so does not pretend to.

The shared plumbing — the changed-path query, the frontmatter scalar
extractor, the git runners — lives in adr_lib; this module holds only
the gate's own vocabulary, predicates and reporting. The caller names
the invoked script throughout (``program``), so every failure line a
run emits carries the one identity the user invoked.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from adr_lib import (
    adr_entries,
    diff_path_names,
    frontmatter_value,
    list_adr_paths,
)

# The prose surface: a change confined to it may still land a
# `proposed` ADR — the mint-ahead flow. Everything outside it is
# implementation: the four crate groups, scripts, clients, CI,
# manifests, any root file that is not plain markdown.
PROSE_PREFIXES = ("docs/", ".changes/")

# The statuses a decision reaches through maintainer agreement
# (docs/adr-vault.md); `proposed` means not yet agreed, so it never
# co-lands with the change implementing it.
AGREED_STATUSES = frozenset({"accepted", "superseded"})

# The frontmatter `status:` key in the vault form's own spelling
# (ADR-0406): one bare lowercase token.
STATUS_KEY = re.compile(r"^status:[ \t]*([^\s]+)[ \t]*$")

# Every ADR a pull request title cites — the trailing-parenthetical
# tracking convention of docs/pr-descriptions.md ("(ADR-0537)").
TITLE_ADR_REF = re.compile(r"\bADR-(\d{4})\b")


def is_prose_path(path: str) -> bool:
    """True when path is the prose surface: under ``docs/`` or
    ``.changes/``, or a root-level markdown file.

    A root-level ``.md`` (AGENTS.md, README.md, the findings records)
    is prose: nothing executes from it.
    """
    return path.startswith(PROSE_PREFIXES) or (
        "/" not in path and path.endswith(".md")
    )


def status_value(program: str, path: str) -> str | None:
    """The ``status:`` key from an ADR's frontmatter, or None."""
    return frontmatter_value(program, path, STATUS_KEY, "ADR")


def unagreed_failures(program: str, path: str, remedy: str) -> list[str]:
    """The agreement failure for path — empty when its ADR is agreed.

    The gate's single policy site: it reads the status once, tests
    AGREED_STATUSES once and renders the one message template; the
    named constructors below pass only their remedy sentence and the
    callers extend with the result, like every other check family.
    """
    status = status_value(program, path)
    if status in AGREED_STATUSES:
        return []
    return [
        f"{path}: status {status or 'missing'} — an implementation "
        f"change merges only with its governing ADR accepted "
        f"(AGENTS.md §1); {remedy}"
    ]


def co_land_failures(program: str, path: str) -> list[str]:
    """The failure for an ADR the implementation change itself adds."""
    return unagreed_failures(
        program,
        path,
        "land this ADR accepted in the PR, or land it alone as "
        "proposed first",
    )


def title_citation_failures(program: str, path: str, number: str) -> list[str]:
    """The failure for an ADR the implementation PR's title cites."""
    return unagreed_failures(
        program,
        path,
        f"cited in the title as ADR-{number}; flip it to accepted in "
        f"this PR",
    )


def title_absent_failure(number: str) -> str:
    """The failure for a title citation naming no ADR in the tree."""
    return (
        f"the title cites ADR-{number} but no ADR with that number "
        f"exists in the tree — an implementation change merges only "
        f"with its governing ADR accepted (AGENTS.md §1)"
    )


def merge_gate_failures(
    program: str, base: str, added_paths: list[str], title: str | None
) -> list[str]:
    """Failures for the accepted-before-merge gate (AGENTS.md §1).

    The gate bites only implementation changes — a change whose every
    path is prose may still land a ``proposed`` ADR (the mint-ahead
    flow). Two forms then: an ADR the change adds must already be
    agreed (``accepted`` or ``superseded``), and every ``ADR-NNNN``
    the title cites must exist in the tree under review and be agreed.
    """
    if all(is_prose_path(path) for path in diff_path_names(program, base)):
        return []
    failures: list[str] = []
    for path in added_paths:
        failures.extend(co_land_failures(program, path))
    if title:
        by_number = dict(adr_entries(list_adr_paths(program, "HEAD")))
        for number in sorted(set(TITLE_ADR_REF.findall(title))):
            path = by_number.get(number)
            if path is None:
                failures.append(title_absent_failure(number))
                continue
            failures.extend(title_citation_failures(program, path, number))
    return failures
