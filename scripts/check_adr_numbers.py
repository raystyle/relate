#!/usr/bin/env python3
"""Fail when the current change introduces a conflicting or unproven ADR
number, or an internal reference — into ``docs/adr/``, or as
proposal-detail markers anywhere in the tree.

ADR files are ``docs/adr/NNNN-*.md`` with a four-digit, never-reused
prefix (docs/adr-vault.md). A change conflicts when it adds a file whose
prefix is already present on the base ref, or when it adds two files
sharing one prefix — both ways two PRs end up claiming the same number.
One carve-out: a prefix the change itself deletes is a rename slot, so
deleting ``NNNN-old-slug.md`` beside adding ``NNNN-new-slug.md`` re-slots
one decision instead of conflicting (the claim proof still binds the
added file to the number's mint).

A change must also prove every number it adds was minted: each added
file's frontmatter — the YAML block between the ``---`` fence that
opens the file and its close, the vault form every ADR carries
(ADR-0406) — holds a ``claim:`` key whose value is the 40-hex sha of
the commit on the ledger branch (``adr_lib.COUNTER_BRANCH``) that
claimed this file's number — the commit ``scripts/adr_mint.py``
pushes, whose subject ``adr_lib.claim_subject`` formats. A claim line
anywhere in the body proves nothing: only the frontmatter key is
read. The claim is checked twice: the commit must be an ancestor of
the ledger tip, and its subject must name this file's own number.

A change may not add a markdown file under ``docs/adr/`` without the
``NNNN-`` prefix: the claim proof reads numbered names only.

The change must also keep ``docs/adr/`` public-record clean (AGENTS.md
§1): any line it adds under ``docs/adr/`` carrying an internal
reference — a Linear ticket id (``LABS-N``/``REL8-N``, including
inside linear.app links), a CIP proposal id (``CIP-N``), or a
linear.app tracker link — fails with its file and line. The scan counts only
added lines, so ADRs that already carry internal references stay
editable (removing one is a fix, never a failure), and a same-number
re-slot is diffed against its deleted pre-image — the number rule's
own rename policy. Person names and sensitive information are review
rules there, not mechanically checkable patterns.

The same no-internal-references principle also covers the whole tree:
any tracked line, in any file, that ties a CIP proposal id to
proposal-internal detail — quoted grammar, a rule, section or
deviation label, a NOTES.md pointer (a quoted section title after the
document name included), an attribution phrase, an approval fact, a
quoted proposal title, an eval-corpus name — fails wherever it sits,
existing lines included: unlike the docs/adr rule this scan is not
diff-aware, because the detail shapes leak the proposal document
whether or not this change introduced them. Only the detail-bearing
shapes fail; a bare proposal id outside ``docs/adr/`` (nothing but
the id) does not. The check's own fixture suites
(``scripts/tests/test_check_adr_numbers.py``,
``scripts/tests/test_adr_mint.py``) keep their id-bearing text: it is
the input their tests must reject, so the scan exempts exactly those
two paths.

The scan's line granularity: each line is searched as the head of a
two-line window, the line joined to its successor by a newline, and
a failure reports at the line its matched text begins on. The join
exists for ``split-line-pair``, the pattern built to cross it: a
citation the line break split — the proposal id ends one line, the
citation's rule or section label opens the next (after the comment
marker), and the citation's closing parenthesis follows the label.
Neighboring lines of running prose are not a pair; the closing
parenthesis is what marks the second line as the citation's own
continuation. Two atoms admit the joining newline as a side effect
and can carry a match onto the successor line: the notes pointer's
leading non-slash character — a ``NOTES.md`` opening a line still
ties to an id above it — and the quoted-title body of ``cip-title``,
which runs from the opening quote to the closing one. Every other
atom stops at the newline, so every other match is exactly the
per-line one.

The accepted-before-merge gate (AGENTS.md §1, enforced by
``scripts/adr_merge_gate.py``): an implementation
change — one touching any path outside the prose surface, that is
outside ``docs/`` and ``.changes/`` and other than a root-level
``.md`` file — merges only with its governing ADR agreed. Two forms
are mechanically checkable. The co-land form: such a change that adds
an ADR must add it already agreed — ``status: accepted`` or ``status:
superseded``, the two statuses a decision reaches through maintainer
agreement; ``proposed`` means not yet agreed and never rides to
``main`` beside the code that implements it. The title form: with
``--pr-title``, every ``ADR-NNNN`` the pull request title cites must
name an ADR that exists in the tree under review and is agreed — the
trailing-parenthetical tracking convention of docs/pr-descriptions.md.
A prose-only change may still land a ``proposed`` ADR: the mint-ahead
flow, where the ADR lands alone and the later implementation PR flips
it to ``accepted`` — a flip that change must then carry, a review rule
this check cannot map and so does not pretend to.

    python3 scripts/check_adr_numbers.py [--base REF] [--pr-title TITLE]

``--base`` defaults to ``origin/main``. Added files are computed with
the triple-dot merge-base form (``git diff --name-only --diff-filter=A
<base>...HEAD -- docs/adr/``), so only files the change itself adds
count, not files that landed on the base after the fork point. The
script anchors itself to the repository root (``git rev-parse
--show-toplevel``), so it works from any directory inside the repo.

The ledger is resolved as ``adr_lib.COUNTER_REF``: the ``adr-numbers``
CI job fetches that branch before this script runs, and a local run
needs ``git fetch origin <COUNTER_BRANCH>`` first. When the ref is
unresolvable every added ADR fails — without the ledger nothing can
prove a number was minted.

Exit codes: 0 when no conflict, every added number is proven and no
internal reference is added; 1 on a conflict, a missing or unproven
claim, an absent ledger, an internal reference on an added
``docs/adr/`` line (the number failures name the offending number and
point at scripts/adr_mint.py to mint a fresh one), a proposal-detail
marker on any tracked line, or an unagreed ADR riding an
implementation change; 2 on a usage error
such as an unresolvable base ref.
"""

from __future__ import annotations

import argparse
import re
import sys
import remediation
from collections import defaultdict
from collections.abc import Iterator
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from adr_lib import (
    ADR_DIR,
    COUNTER_BRANCH,
    COUNTER_REF,
    adr_entries,
    adr_path_number,
    anchor_repo_root,
    benign_rc1,
    checked_git,
    claim_subject,
    die,
    diff_path_names,
    frontmatter_value,
    git,
    list_adr_paths,
    nul_split,
)
from adr_merge_gate import merge_gate_failures

PROGRAM = "check_adr_numbers"
MINT_HINT = "mint a fresh number with scripts/adr_mint.py"
# Case-folded suffixes that make a docs/adr file markdown for the naming rule.
MARKDOWN_SUFFIXES = (".md", ".markdown")
# The mint-proof key in an ADR's frontmatter (ADR-0406): `claim:` with
# the 40-hex sha of the claim commit on the ledger branch. The codec's
# emitter writes the sha as a plain scalar, double-quoted only when a
# plain one would re-resolve (an all-digit sha reads as a number), so
# both spellings are admitted.
CLAIM_KEY = re.compile(r"^claim:[ \t]*\"?([0-9a-fA-F]{40})\"?[ \t]*$")
# AGENTS.md §1: ADRs are public records, so no internal references. The
# three mechanically-precise internal-reference forms in this repository:
# the Linear ticket id (LABS-N/REL8-N — the renamed workspace's spelling
# and its former one — including inside linear.app links), the CIP
# proposal id (CIP-N), and the tracker link itself. Person names and
# sensitive information are review rules there, not patterns a checker
# can pin down.
INTERNAL_REFERENCE = re.compile(r"\b(?:LABS-\d+|REL8-\d+|CIP-\d+|linear\.app)\b")

# A rule, section or deviation label as proposal documents cite them: a
# numbered rule, a deviation pointer (``#N`` or ``DN``, the quoted
# section-title spelling included), a bracket pointer (chained, or
# word-adjacent — a spaced ``Name [N]`` is a public TCK scenario index,
# never a pointer), a lettered requirement id, a section number, or a
# numbered example. Both orders of the rule-section-label marker below
# cite this one vocabulary.
_RULE_LABELS = (
    r"[Rr]ule [0-9]|[\w`]\[[0-9]+\]|\[[0-9]+\]\[[0-9]+\]"
    r"|\b(?:NE|FE|PAGTE|PE|ME|SGTE)[0-9]+(?:\.[0-9]+)?\b"
    r"|\bO[0-9]+\.[0-9]+\b|GQ[0-9]+[,)]"
    r"|\b(?:B|D|F|R|S)[0-9]+(?:\.[0-9]+)?\b|\bAp[0-9]+\b"
    r"|\bSection [0-9]+(?:\.[0-9]+)*\b|[Ee]xamples? [0-9]+"
    r"|Deviations?\"? [D#][0-9]+"
)
# A NOTES.md pointer as a document reference, either side of the id —
# a quoted section title after the document name points into it too.
_NOTES_POINTER = r"((?:^|[^/])NOTES\.md([^ \n]| .|$))"
# An attribution phrase about a proposal, either side of the id.
_ATTRIBUTION_PHRASE = r"the CIP'?s'? own|the CIPs' own"
# An approval or gating fact about a proposal, either side of the id.
_PROCESS_FACT = (
    r"(approved (?:on |[0-9])|approved CIPs|\bunreleased\b|CLG-[0-9]"
    r"|ships in a release|Deleted when a release|graduated)"
)
# An eval-corpus name, either side of the id.
_CORPUS_DIR = r"cip-eval/|cip-eval\.json"


def _either_order(detail: str) -> str:
    """The both-orders disjunction the detail markers share: the id
    before the detail, or the detail before the id."""
    return r"CIP-[0-9]+.*(" + detail + r")|(" + detail + r").*CIP-[0-9]+"

# The proposal-detail markers, scanned across every tracked file in the
# tree (the no-internal-references rule beyond docs/adr/): each pattern
# ties a proposal id to proposal-internal detail — quoted grammar, a
# rule, section or deviation label, a NOTES.md pointer, an attribution
# phrase, an approval fact, a quoted title, or an eval-corpus name. A
# bare id carries none of that detail and only fails under the
# added-line docs/adr rule above. No atom's text crosses a newline
# except three: ``split-line-pair``'s explicit pair join, which
# matches a citation the line break split; the notes pointer's
# leading non-slash character; and the quoted-title body of
# ``cip-title``. The scan joins each line with its successor
# (``marker_hits`` below) so those atoms can see past the join;
# every other atom stops at the newline, keeping its matches exactly
# per-line.
INTERNAL_MARKERS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("grammar-production", re.compile(
        r"CIP-[0-9]+[:';/]? ?(?:[a-z0-9]{1,7}:? ){0,2}"
        r"(?:`[^`\n]*<[^`\n]*>`|`[A-Z][^a-z`\n]* [^a-z`\n]*`)"
    )),
    ("rule-section-label", re.compile(
        _either_order(_RULE_LABELS)
    )),
    # A citation the line break split: the id ends one line, the label
    # opens the next (after the comment marker), and the citation's
    # closing parenthesis follows the label.
    ("split-line-pair", re.compile(
        r"CIP-[0-9]+[ \t]*\n[ \t]*(?://[/!]*[ \t]*)?(?:" + _RULE_LABELS + r")"
        r"[ \t]*\)"
    )),
    ("notes-md-pointer", re.compile(
        _either_order(_NOTES_POINTER)
    )),
    ("attribution-phrase", re.compile(
        _either_order(_ATTRIBUTION_PHRASE)
        + r"|CIP-[0-9]+'s own|CIP-[0-9]+ examples?"
        r"|CIP-[0-9]+'s prose|CIP-[0-9]+'s text|CIP-[0-9]+'s wording"
        r"|CIP-[0-9]+ doc's|CIP-[0-9]+ worked example"
    )),
    ("approval-process-fact", re.compile(
        _either_order(_PROCESS_FACT)
        + r"|CIP-[0-9]+-superseded"
    )),
    ("cip-title", re.compile(r'CIP-[0-9]+\*{0,2} \(\"[^\"]+\"')),
    ("harness-corpus-dir", re.compile(
        _either_order(_CORPUS_DIR)
        + r"|CIP-[0-9]+-[a-z][a-zA-Z0-9-]*/"
        + r"|`CIP-[0-9]+-[a-z][a-zA-Z0-9-]*`"
    )),
)

# The scan's own fixtures: both suites' id-bearing lines are the inputs
# their tests must reject, so the repo-wide scan skips exactly these
# two paths — any other exemption would be a hole the scan cannot see.
MARKER_EXEMPT_PATHS = frozenset({
    "scripts/tests/test_check_adr_numbers.py",
    "scripts/tests/test_adr_mint.py",
})

# A unified-diff hunk header: the new-file start line is the only line
# number source the added-line scan needs.
HUNK_HEADER = re.compile(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@")


def base_ref(base: str) -> str:
    """argparse type for --base: an existing ref, never a dashed option.

    argparse routes an ArgumentTypeError to parser.error, so both rejections
    keep the usage-error policy (exit 2) at the single argparse path.
    """
    if base.startswith("-"):
        raise argparse.ArgumentTypeError(f"--base must not begin with '-': {base!r}")
    # An unresolvable --base is the caller's error, not an infrastructure
    # failure, so it keeps the usage-error policy (exit 2).
    result = git("rev-parse", "--verify", "--quiet", f"{base}^{{commit}}")
    if result.returncode != 0:
        raise argparse.ArgumentTypeError(f"cannot resolve base ref {base!r}")
    return base


def deleted_adrs(base: str) -> list[tuple[str, str]]:
    """(number, path) pairs for ADR files the change deletes, sorted by path."""
    return changed_adrs(base, "D")


def diff_adr_paths(base: str, filter_: str) -> list[str]:
    """Paths of docs/adr files the change touches, per --diff-filter."""
    return diff_path_names(PROGRAM, base, filter_, (ADR_DIR,))


def changed_adrs(base: str, filter_: str) -> list[tuple[str, str]]:
    """(number, path) pairs for ADR files the change adds or deletes."""
    return sorted(adr_entries(diff_adr_paths(base, filter_)))


def unnumbered_failures(added_paths: list[str]) -> list[str]:
    """Failures for added docs/adr markdown files with no NNNN- prefix: the
    number, clash and claim checks read numbered names only, so such a
    file would sit beside the decision log unminted."""
    return [
        f"{path} is a markdown file under {ADR_DIR} that is not named "
        f"NNNN-<slug>.md; name it that way ({MINT_HINT} when it has no number)"
        for path in added_paths
        if path.lower().endswith(MARKDOWN_SUFFIXES)
        and adr_path_number(path) is None
    ]


def base_numbers(base: str) -> set[str]:
    """The ADR numbers present on the base ref."""
    return {number for number, _ in adr_entries(list_adr_paths(PROGRAM, base))}


def counter_tip() -> str | None:
    """The fetched ledger tip as a commit, or None when the ref is absent.

    rev-parse --verify --quiet answers an absent ref with the benign
    rc-1 negative (benign_rc1, the shared triage); any other failure
    (broken repo, missing git) is an infrastructure die, never
    "no ledger".
    """
    result = git("rev-parse", "--verify", "--quiet", f"{COUNTER_REF}^{{commit}}")
    if benign_rc1(PROGRAM, f"cannot resolve {COUNTER_REF}", result):
        return None
    return result.stdout.strip()


def claim_sha(path: str) -> str | None:
    """The ``claim:`` sha from the added file's frontmatter, or None."""
    return frontmatter_value(PROGRAM, path, CLAIM_KEY, "added ADR")


def missing_claim_failure(number: str, path: str) -> str:
    """The failure for an added ADR whose frontmatter carries no claim."""
    return (
        f"{path}: no 'claim: <40-hex>' key in the frontmatter "
        f"proving {number} was minted; {MINT_HINT}"
    )


def missing_ledger_failure(number: str, path: str) -> str:
    """The failure for an added ADR when the ledger branch is unresolvable."""
    return (
        f"{path}: cannot prove ADR number {number} was minted: no ledger "
        f"branch {COUNTER_REF} (fetch it with "
        f"'git fetch origin {COUNTER_BRANCH}'); {MINT_HINT}"
    )


def verify_claim(number: str, path: str, sha: str, ledger: str) -> str | None:
    """None when <sha> proves <number> was minted on the ledger, else a failure.

    Both legs are required: the claim commit must sit on the ledger branch
    (an ancestor of its tip), and its subject must name exactly this
    file's number — a claim commit for another number proves nothing
    about this one. Each leg answers its probe's benign rc 1 (benign_rc1,
    the triage counter_tip shares) with the user-facing failure; any
    other nonzero rc is an infrastructure die — never a misreported mint.
    """
    known = git("rev-parse", "--verify", "--quiet", f"{sha}^{{commit}}")
    if benign_rc1(PROGRAM, f"cannot resolve the frontmatter claim {sha}", known):
        return (
            f"{path}: frontmatter claim: {sha} does not name a commit in "
            f"this repository; {MINT_HINT}"
        )
    ancestor = git("merge-base", "--is-ancestor", sha, ledger)
    if benign_rc1(PROGRAM, f"cannot test {sha} against {COUNTER_REF}", ancestor):
        return (
            f"{path}: frontmatter claim: {sha} is not on the ledger branch "
            f"{COUNTER_REF} (the commit that minted {number}); {MINT_HINT}"
        )
    subject = checked_git(
        PROGRAM,
        f"cannot read the subject of claim commit {sha}",
        "log",
        "-1",
        "--format=%s",
        sha,
    ).stdout.strip()
    expected = claim_subject(int(number))
    if subject != expected:
        return (
            f"{path}: frontmatter claim: {sha} records {subject!r}, not "
            f"{expected!r} for ADR number {number}; {MINT_HINT}"
        )
    return None


def changed_adr_paths(base: str) -> list[str]:
    """Paths of the docs/adr files whose added lines the scan reads.

    Added and modified only (``AM``, the explicit include list — not
    "everything except deletions", which would let unrelated record
    types through): a deleted file has no added lines, and renames
    cannot appear (the shared query runs ``--no-renames``). Unlike
    ``changed_adrs``, no ``adr_entries`` filtering — the public-record
    rule covers every file under docs/adr, numbered or not.
    """
    return sorted(diff_adr_paths(base, "AM"))


def adr_number(path: str) -> str | None:
    """The NNNN prefix an ADR path carries, or None when it has none.

    The same name grammar ``changed_adrs`` filters by (``adr_entries``),
    read for one path — the content rule pairs re-slots by number, so a
    non-numbered file under docs/adr simply has no pairing.
    """
    entries = adr_entries([path])
    return entries[0][0] if entries else None


def added_lines(
    base: str, path: str, pre_image: str | None
) -> Iterator[tuple[int, str]]:
    """(line number, text) for each line this change adds to path.

    ``pre_image`` is the deleted file of a same-number re-slot, or None
    for a plain addition or modification. A plain change diffs
    ``base...HEAD``; a re-slot diffs the deleted file's blob against the
    added file's, sharing the number rule's rename policy — a pure
    rename contributes no added lines, an edited one exactly its edits.

    One file per diff keeps the walk simple: a file's ``+++`` header
    always precedes its first hunk, so pre-hunk lines are headers and
    every ``+`` line after an ``@@`` header is body content — an added
    line that itself begins with ``++`` (say ``++ b/LABS-9``, a
    byte-for-byte header lookalike) can never be mistaken for one. The
    pathspec is ``:(literal)``: an ADR named ``0300-[x].md`` must not
    act as a glob character class. ``--text`` reads blobs git would
    classify as binary (a NUL byte) like any other file. Lines split on
    ``\\n`` only — ``str.splitlines`` would also tear a body line apart
    at a Unicode line separator and drop the tail unread. Every body
    line must classify as ``+``, ``-`` or the no-newline marker or the
    walk dies, fail-closed like the hunk-header leg. ``--unified=0``
    leaves the hunk header (the one header this walk does parse, for
    its line number) as the only line-number source: each ``+`` body
    line is one new-file line, counting from the hunk's ``+<start>``.
    """
    if pre_image is None:
        # Each arm supplies only its ref pair; the one diff call below
        # carries the flags, so the two arms cannot drift apart.
        revisions = (f"{base}...HEAD", "--", f":(literal){path}")
    else:
        old = checked_git(
            PROGRAM,
            f"cannot resolve the deleted {pre_image!r} on {base!r}",
            "rev-parse",
            f"{base}:{pre_image}",
        ).stdout.strip()
        new = checked_git(
            PROGRAM,
            f"cannot resolve the added {path!r} on HEAD",
            "rev-parse",
            f"HEAD:{path}",
        ).stdout.strip()
        revisions = (old, new)
    result = checked_git(
        PROGRAM,
        f"git diff for {path!r} failed",
        "diff",
        "--no-renames",
        "--unified=0",
        "--text",
        *revisions,
    )
    lines = result.stdout.split("\n")
    if lines and lines[-1] == "":
        # split's artifact after the output's final newline — not a diff
        # line. Every line below must classify, or the walk dies.
        lines.pop()
    line = 0
    in_hunk = False
    for raw in lines:
        if raw.startswith("diff --git "):
            # File boundary: the one-file contract restated as state, so
            # a pathspec that ever expands wider still parses per file.
            in_hunk = False
            continue
        if raw.startswith("@@ "):
            match = HUNK_HEADER.match(raw)
            if match is None:
                die(PROGRAM, f"cannot parse diff hunk header: {raw!r}")
            line = int(match.group(1))
            in_hunk = True
            continue
        if not in_hunk:
            # The file header block (diff --git, index, ---, +++): the
            # path already came exact from changed_adr_paths, so none of
            # it is parsed for structure.
            continue
        if raw.startswith("+"):
            yield line, raw[1:]
            line += 1
            continue
        if raw.startswith("-") or raw.startswith("\\"):
            # '-' body lines and the '\ No newline at end of file'
            # marker add no new-file line.
            continue
        die(PROGRAM, f"unrecognized diff body line: {raw!r}")


def internal_reference_failures(
    base: str, deleted: list[tuple[str, str]]
) -> list[str]:
    """Failures for internal references on lines the change adds to docs/adr/.

    Diff-aware on purpose: only added lines count, so the ADRs already
    carrying internal references stay editable (removing one is a fix,
    never a failure), while a "Later references" note that itself adds a
    reference still fails. Re-slots — ``deleted`` pairs whose number an
    added file shares — are diffed against their pre-image, the number
    rule's own rename policy rather than a second one. Paths come exact
    from ``-z`` names and line text from one ``--unified=0`` diff per
    file — no file header is parsed (the hunk header supplies only the
    line number), so no header-mimicking content line can evade the
    scan.
    """
    re_slots = {number: path for number, path in deleted}
    failures: list[str] = []
    for path in changed_adr_paths(base):
        number = adr_number(path)
        pre_image = re_slots.get(number) if number is not None else None
        for line, text in added_lines(base, path, pre_image):
            found = INTERNAL_REFERENCE.search(text)
            if found is not None:
                failures.append(
                    f"{path}:{line}: internal reference "
                    f"{found.group(0)!r} on an added line — ADRs are "
                    f"public records (AGENTS.md §1); cite ADR-NNNN or a "
                    f"public link instead"
                )
    return failures


def marker_hits(lines: list[str]) -> Iterator[tuple[int, str, str]]:
    """(line, kind, matched text) for every marker beginning on each line.

    The docstring's line granularity as one walk: each line is searched
    as the head of a two-line window — the line joined to its successor
    by a newline — and only a match beginning on the head line is
    yielded; a match beginning on the joined tail is yielded when that
    line becomes a head itself, so every marker is reported exactly
    once, at the line its matched text begins on. The join exists for
    ``split-line-pair``, the pattern built to cross it; the notes
    pointer's leading non-slash character and the quoted-title body
    of ``cip-title`` admit the newline as a side effect, and every
    other atom stops there, so every other match is exactly the
    per-line one.
    """
    for line, content in enumerate(lines, start=1):
        window = content if line >= len(lines) else content + "\n" + lines[line]
        for kind, pattern in INTERNAL_MARKERS:
            found = pattern.search(window)
            if found is not None and found.start() < len(content):
                yield line, kind, found.group(0)


def internal_marker_failures() -> list[str]:
    """Failures for proposal-detail markers on tracked lines, repo-wide.

    The complement of ``internal_reference_failures``: that rule reads
    the change's added docs/adr lines; this one reads the whole tracked
    tree, every line of it, so a marker sitting on the base fails too —
    the detail shapes name the proposal document, not the language, and
    are wrong wherever they live, not only where a change introduces
    them. Files come from one ``ls-files -z`` walk (the tracked set,
    root-relative after the anchor, so the exempt-path spellings match
    verbatim) and are read from the working tree, the copy under
    review, the same read ``claim_sha`` gives an added ADR. A tracked
    path that is not a regular file carries no content of its own — a
    symlink's blob is the pointer text, and its target, when tracked,
    is scanned under its own path — so only regular files are read; a
    tracked regular file that cannot be read is an infrastructure
    failure, never a silent skip. Lines split on ``\\n`` only (the
    added-line walk's own policy), matched through ``marker_hits``
    (the docstring's line-granularity policy), and ``errors=replace``
    reads what a strict decoder would refuse, its ``--text`` policy.
    """
    listed = checked_git(PROGRAM, "cannot list tracked files", "ls-files", "-z")
    failures: list[str] = []
    for path in sorted(nul_split(listed.stdout)):
        if path in MARKER_EXEMPT_PATHS:
            continue
        if not Path(path).is_file():
            continue
        try:
            text = Path(path).read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            die(PROGRAM, f"cannot read tracked file {path}: {exc}")
        for line, kind, matched in marker_hits(text.split("\n")):
            failures.append(
                f"{path}:{line}: internal spec reference "
                f"({kind}) {matched!r} — keep the "
                f"behavior, drop the proposal detail "
                f"(AGENTS.md §1); cite ADR-NNNN or the public "
                f"spec instead"
            )
    return failures


def main() -> int:
    # Anchor before parse_args: argparse applies the base_ref type to the
    # origin/main default too, and the type's rev-parse needs the repo root.
    anchor_repo_root(PROGRAM)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--base",
        default="origin/main",
        type=base_ref,
        help="base ref the change is diffed against (default: %(default)s)",
    )
    parser.add_argument(
        "--pr-title",
        default=None,
        help="the pull request's title when the check runs for one: every "
        "ADR-NNNN it cites must name an accepted or superseded ADR",
    )
    args = parser.parse_args()

    added_paths = diff_adr_paths(args.base, "A")
    added = sorted(adr_entries(added_paths))
    # A number this change deletes is a rename slot, not a conflict:
    # deleting ``0495-old-slug.md`` and adding ``0495-new-slug.md`` re-slots
    # one decision (same number, same claim) instead of claiming a second
    # one. The claim proof below still binds the added file to the number's
    # mint, so a rename can never smuggle in an unproven number.
    deleted = deleted_adrs(args.base)
    renamed = {number for number, _ in deleted}
    open_slots = base_numbers(args.base) - renamed

    failures: list[str] = []
    clashing = [(number, path) for number, path in added if number in open_slots]
    if clashing:
        numbers = ", ".join(sorted({number for number, _ in clashing}))
        files = ", ".join(path for _, path in clashing)
        failures.append(
            f"ADR number(s) {numbers} already exist on base {args.base!r} "
            f"(added: {files}); {MINT_HINT}"
        )
    by_number: dict[str, list[str]] = defaultdict(list)
    for number, path in added:
        by_number[number].append(path)
    for number, paths in sorted(by_number.items()):
        if len(paths) > 1:
            failures.append(
                f"ADR number {number} is added more than once in this change "
                f"({', '.join(paths)}); {MINT_HINT}"
            )

    failures.extend(unnumbered_failures(added_paths))

    # The mint proof: every added number must be backed by its own claim
    # commit on the ledger. Probing the ledger only when the change adds an
    # ADR keeps a no-ADR change independent of the branch.
    ledger = counter_tip() if added else None
    for number, path in added:
        if ledger is None:
            failures.append(missing_ledger_failure(number, path))
            continue
        sha = claim_sha(path)
        if sha is None:
            failures.append(missing_claim_failure(number, path))
            continue
        failure = verify_claim(number, path, sha, ledger)
        if failure is not None:
            failures.append(failure)

    # AGENTS.md §1: ADRs are public records. The mechanical subset of
    # that rule — internal ticket ids and tracker links on lines this
    # change adds under docs/adr/ — fails here; person names and
    # sensitive information stay review rules.
    failures.extend(internal_reference_failures(args.base, deleted))

    # The same principle, repo-wide: every tracked file, every line —
    # the proposal-detail markers fail wherever they sit.
    failures.extend(internal_marker_failures())

    # The accepted-before-merge gate (AGENTS.md §1): an implementation
    # change may co-land or cite an ADR only already agreed.
    failures.extend(
        merge_gate_failures(
            PROGRAM, args.base, [path for _, path in added], args.pr_title
        )
    )

    if failures:
        for failure in failures:
            print(f"{PROGRAM}: {failure}", file=sys.stderr)
        remediation.emit(
            "ADR number check",
            "ADR-0621 and docs/adr-vault.md: ADR numbers are minted once, carry a mint proof, and an implementation PR cites only accepted ADRs.",
            "Mint the number with `python3 scripts/adr_mint.py` after the text is written (same change as the file); cite only `accepted` or `superseded` ADRs in the title; land a `proposed` ADR alone.",
            None,
        )
        return 1
    print(
        f"ok: {len(added)} ADR file(s) added "
        f"({sum(1 for number, _ in added if number in renamed)} re-slotted "
        f"rename(s)), no number conflicts, every added number minted, "
        f"no internal references on added docs/adr/ lines, "
        f"no internal spec references on tracked lines"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
