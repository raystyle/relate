#!/usr/bin/env python3
"""Guard: an Actions cache entry is saved from the default branch only.

An entry saved from a pull request is scoped to that PR (`refs/pull/N/merge`):
no other run can read it, and it still counts against the repository's 10 GB
pool, where it evicts the entries `main` saved. "PRs read, main writes"
(ADR-0331, docs/testing/build-caches.md). This scans every workflow and
composite action under .github/ for the cache steps and refuses:

  * a `Swatinem/rust-cache` step with no `save-if` that names the default
    branch (`default_branch` or `refs/heads/main`);
  * an `actions/cache/save` step with no `if` that names it;
  * a combined `actions/cache` step (it restores and saves) in a workflow a
    pull request triggers: split it into restore + a main-only save.

Usage: check_cache_save_main_only.py [ROOT]   (ROOT defaults to the repo root)
Exit 0 clean, 1 with one line per finding on stderr.
"""
import glob
import os
import re
import sys
import remediation

STEP_USES = re.compile(r"^(\s*)(?:- )?uses:\s*(Swatinem/rust-cache|actions/cache(?:/(?:save|restore))?)@")
NAMES_MAIN = re.compile(r"default_branch|refs/heads/main")
PR_TRIGGER = re.compile(r"^\s{2}pull_request(?:_target)?:|^on:\s*\[?.*pull_request", re.M)


def steps(text):
    """Yield (line_no, kind, block) for each cache step: the step's own lines."""
    lines = text.split("\n")
    for i, line in enumerate(lines):
        m = STEP_USES.match(line)
        if not m:
            continue
        key_indent = len(m.group(1)) + (2 if re.match(r"^\s*- ", line) else 0)
        start = i
        # the step starts at its `- ` line: walk back to it
        while start > 0 and not re.match(r"^\s*- ", lines[start]):
            start -= 1
        end = i + 1
        while end < len(lines):
            cur = lines[end]
            if cur.strip():
                indent = len(cur) - len(cur.lstrip())
                if indent < key_indent:
                    break
            end += 1
        yield i + 1, m.group(2), "\n".join(lines[start:end])


def findings(root):
    out = []
    paths = sorted(
        glob.glob(os.path.join(root, ".github/workflows/*.y*ml"))
        + glob.glob(os.path.join(root, ".github/actions/**/action.y*ml"), recursive=True)
    )
    for path in paths:
        text = open(path).read()
        rel = os.path.relpath(path, root)
        pr = bool(PR_TRIGGER.search(text.split("\njobs:")[0]))
        for line_no, kind, block in steps(text):
            where = f"{rel}:{line_no}"
            if kind == "Swatinem/rust-cache":
                save = re.search(r"^\s*save-if:(.*)$", block, re.M)
                if not (save and NAMES_MAIN.search(save.group(1))):
                    out.append(f"{where}: rust-cache has no save-if limited to the default branch")
            elif kind == "actions/cache/save":
                cond = re.search(r"^\s*(?:- )?if:(.*)$", block, re.M)
                if not (cond and NAMES_MAIN.search(cond.group(1))):
                    out.append(f"{where}: actions/cache/save has no `if` limited to the default branch")
            elif kind == "actions/cache" and pr:
                out.append(
                    f"{where}: combined actions/cache in a pull-request workflow saves from the PR; "
                    "use actions/cache/restore plus a default-branch-only actions/cache/save"
                )
    return out


def main(argv):
    root = argv[1] if len(argv) > 1 else os.path.join(os.path.dirname(__file__), "..")
    found = findings(os.path.abspath(root))
    for line in found:
        print(line, file=sys.stderr)
    if found:
        remediation.emit(
            "cache saves from the default branch only",
            "docs/testing/build-caches.md: a pull-request cache entry is unreadable by main and evicts main's entries.",
            "Make the cache step save only on the default branch (`save-if: ${{ github.ref == 'refs/heads/main' }}` or the action's equivalent), or restore read-only.",
            None,
        )
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
