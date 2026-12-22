#!/usr/bin/env python3
"""Shared plumbing for the ADR scripts.

`adr_mint.py` (claims the next ADR number on the shared counter
branch), `check_adr_numbers.py` (PR check that a change introduces no
conflicting ADR number) and `adr_merge_gate.py` (the accepted-before-
merge gate the checker calls) all run git subprocesses, anchor
themselves to the repository root, match ADR file names, list
docs/adr/ and read ADR frontmatter. Those definitions live here so
the scripts cannot drift:

- one git runner (`git`) and its checked variant (`checked_git`) with a
  single failure policy: a failed checked command dies exit 1 — a mid-run
  infrastructure failure — through the one die-with-git-stderr rendering
  (`die_with_git_stderr`). Caller-side usage errors keep exit 2 through
  argparse at the call site (a `type=` callable raising ArgumentTypeError,
  or parser.error), not through this module;
- `benign_rc1`, the one return-code triage for probe calls whose
  exit 1 is an expected negative answer, not a failure — an
  unresolvable `rev-parse --verify --quiet`, a `merge-base
  --is-ancestor` no: True for the benign rc 1, an infrastructure
  die for any other nonzero rc, so no probe re-derives which exit
  codes mean what;
- `anchor_repo_root`, so docs/adr pathspecs ignore the invocation cwd;
- the single ADR-filename acceptance (`adr_number`), matched against the
  basename: ``NNNN-<slug>.md`` with a non-empty slug;
- `list_adr_paths`, a NUL-safe (`-z`) ls-tree of docs/adr/ on a rev;
- `adr_entries`, the one parse-and-filter that turns a NUL-split git path
  list into (number, path) ADR entries, dropping non-matches;
- `frontmatter_lines`, the one reader of the vault frontmatter fence
  (ADR-0406): the lines between the file's opening ``---`` and its
  close, so a body line can never open it;
- `frontmatter_value`, the one scalar extractor for a frontmatter key
  (claim, status), reading the working-tree copy under review;
- `diff_path_names`, the one changed-path query (`--name-only -z
  --no-renames <base>...HEAD`, per --diff-filter, under a pathspec)
  the scripts read — with the rename decomposition the re-slot rule
  depends on;
- the ledger identity (`COUNTER_BRANCH`, `COUNTER_REF`) and the one
  claim-commit subject format (`claim_subject`), so the mint, the checker
  and the fixture suites cannot drift on where claims live or what a
  claim commit's subject looks like.
"""

from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path, PurePosixPath
from typing import NoReturn

ADR_DIR = "docs/adr/"
ADR_NAME = re.compile(r"^(\d{4})-.+\.md$")

# The shared ledger branch scripts/adr_mint.py claims numbers on and
# scripts/check_adr_numbers.py proves claims against, plus the
# remote-tracking ref the checker reads (the CI job fetches the branch
# under that ref before the check runs; the checker never talks to the
# network itself).
COUNTER_BRANCH = "ADR-NUMBER-MINT-DO-NOT-DELETE"
COUNTER_REF = f"origin/{COUNTER_BRANCH}"


def claim_subject(number: int) -> str:
    """The ledger commit subject for a claimed number: 'claim NNNN'."""
    return f"claim {number:04d}"


def git(*args: str, input_text: str | None = None) -> subprocess.CompletedProcess[str]:
    """Run one git command in the current directory; never raises."""
    return subprocess.run(
        ["git", *args],
        input=input_text,
        text=True,
        capture_output=True,
        check=False,
    )


def die(program: str, message: str) -> NoReturn:
    """Exit 1 with '<program>: <message>' on stderr: infrastructure failure."""
    raise SystemExit(f"{program}: {message}")


def die_with_git_stderr(
    program: str,
    message: str,
    result: subprocess.CompletedProcess[str],
) -> NoReturn:
    """Die with the caller's message and git's stderr: the one rendering
    of a failed git command's exit-1 die, shared by `checked_git` and
    `benign_rc1` — the caller's message first, git's stripped stderr
    appended after a ': ' when the command produced any.
    """
    detail = result.stderr.strip()
    die(program, f"{message}: {detail}" if detail else message)


def checked_git(
    program: str,
    message: str,
    *args: str,
    input_text: str | None = None,
) -> subprocess.CompletedProcess[str]:
    """Run one git command; on failure die exit 1 with message and git stderr.

    This is the mid-run infrastructure failure path: the git subprocess
    itself could not do what the script needed. Caller-side usage errors
    keep exit 2 through argparse at the call site (a `type=` callable
    raising ArgumentTypeError, or parser.error) and never reach here.
    """
    result = git(*args, input_text=input_text)
    if result.returncode != 0:
        die_with_git_stderr(program, message, result)
    return result


def benign_rc1(
    program: str,
    message: str,
    result: subprocess.CompletedProcess[str],
) -> bool:
    """True when <result> is the benign rc-1 negative, False when rc 0.

    The one return-code triage for git probes whose exit 1 is an
    expected negative answer, not a failure: `rev-parse --verify
    --quiet` on a name that does not resolve, `merge-base
    --is-ancestor` on an unrelated pair. The caller answers its
    user-facing question when True and proceeds when False; any other
    nonzero rc is a mid-run infrastructure failure, checked_git's own
    policy, and dies exit 1 with <message> and git's stderr — never a
    misreported negative.
    """
    if result.returncode == 1:
        return True
    if result.returncode != 0:
        die_with_git_stderr(program, message, result)
    return False


def anchor_repo_root(program: str) -> None:
    """cd to the repo root so docs/adr pathspecs ignore the invocation cwd."""
    result = checked_git(
        program, "cannot resolve the repository root", "rev-parse", "--show-toplevel"
    )
    os.chdir(result.stdout.strip())


def adr_number(path: str) -> str | None:
    """The NNNN prefix of a docs/adr/NNNN-<slug>.md path, else None.

    Matches the basename only, so the same acceptance applies to full
    paths from ls-tree and to relative paths from diff.
    """
    match = ADR_NAME.match(PurePosixPath(path).name)
    return match.group(1) if match else None


def nul_split(text: str) -> list[str]:
    """Paths from -z git output: NUL-terminated, never C-quoted."""
    return [field for field in text.split("\0") if field]


def adr_path_number(path: str) -> str | None:
    """The ADR number a full path carries under ADR_DIR, or None when the
    path is not an ADR — the one membership decision, returning the parse
    so callers never re-parse: `is_adr_path` derives from it and
    `adr_entries` appends the value it read."""
    if not path.startswith(ADR_DIR):
        return None
    return adr_number(path)


def is_adr_path(path: str) -> bool:
    """One path acceptance: an ADR path iff `adr_path_number` finds its
    number — derived, never a second parse."""
    return adr_path_number(path) is not None


def adr_entries(paths: list[str]) -> list[tuple[str, str]]:
    """(number, path) pairs for the ADR files in a NUL-split git path list.

    Consults `adr_path_number` once per path — the one membership
    decision, the parse kept — so the policy exists exactly once for
    every caller.
    """
    pairs = []
    for path in paths:
        number = adr_path_number(path)
        if number is not None:
            pairs.append((number, path))
    return pairs


def list_adr_paths(program: str, rev: str) -> list[str]:
    """Full paths under docs/adr/ on <rev>, listed NUL-safe with -z."""
    result = checked_git(
        program,
        f"cannot list {ADR_DIR} on {rev}",
        "ls-tree",
        "--name-only",
        "-z",
        rev,
        "--",
        ADR_DIR,
    )
    return nul_split(result.stdout)


def frontmatter_lines(text: str) -> list[str]:
    """The lines between the file's opening ``---`` fence and its close.

    The vault frontmatter form (ADR-0406) every ADR carries: the fence
    opens the file, the keys follow, the closing fence ends the block —
    so a body line can never open it. A file with no opening fence, or
    one whose fence never closes, has no frontmatter to read; the
    caller reports the missing key, never a crash.
    """
    lines = text.split("\n")
    if lines[0] != "---":
        return []
    for index in range(1, len(lines)):
        if lines[index] == "---":
            return lines[1:index]
    return []


def frontmatter_value(
    program: str, path: str, key: re.Pattern[str], what: str
) -> str | None:
    """The first ``key`` match's value in an ADR's frontmatter, or None.

    The one scalar extractor every frontmatter read goes through
    (claim, status). The file is read from the working tree — the copy
    under review; ``what`` names it in the unreadable-file failure. A
    file with no frontmatter, an unclosed fence, or no such key is
    None (the caller reports it); an unreadable file is an
    infrastructure failure.
    """
    try:
        text = Path(path).read_text(encoding="utf-8")
    except OSError as exc:
        die(program, f"cannot read {what} {path}: {exc}")
    for line in frontmatter_lines(text):
        match = key.match(line)
        if match is not None:
            return match.group(1)
    return None


def diff_path_names(
    program: str,
    base: str,
    filter_: str | None = None,
    pathspec: tuple[str, ...] = (),
) -> list[str]:
    """Paths of the change's files, per --diff-filter, under pathspec.

    The one changed-path query the ADR scripts read (numbers, claims,
    content, the merge gate's implementation probe). ``-z`` keeps the
    names exact — a tab or a glob character in a filename survives
    verbatim. ``--no-renames`` is load-bearing: with rename detection
    on, git reports a similarity-detected re-slot as one ``R`` record
    that BOTH ``A`` and ``D`` filters drop, so the renamed file would
    slip past the conflict check and the claim proof entirely.
    Decomposing every rename into its A+D pair keeps the re-slot rule
    deterministic — never a function of git's similarity threshold. A
    None ``filter_`` passes no --diff-filter at all; an empty
    ``pathspec`` (the default) reads the whole change, the merge
    gate's implementation probe.
    """
    args = ["diff", "--name-only", "-z", "--no-renames"]
    if filter_ is not None:
        args.append(f"--diff-filter={filter_}")
    args.append(f"{base}...HEAD")
    if pathspec:
        args.append("--")
        args.extend(pathspec)
    result = checked_git(program, f"git diff against {base!r} failed", *args)
    return nul_split(result.stdout)
