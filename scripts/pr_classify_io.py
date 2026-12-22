"""The classifier's transport layer — every network and gh edge.

scripts/pr_classify.py names the seam this module honours: policy there,
transport here. The gh payload shapes (`Pr` with its `FileStat`, the
fetch results `AdrFetch` and its `AdrDocument`) live at this edge
because they are what the edges produce; the diff shapes (`Section`)
and the typed error (`ClassifyError`) come from the family's lowest
layer, scripts/pr_classify_diff.py, which every layer imports downward.
The one gh policy (scripts/lib/gh.py) and the one ADR-path policy
(scripts/adr_lib.py) are consulted, never re-spelled.
"""

from __future__ import annotations

import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any, NamedTuple

_SCRIPTS_DIR = str(Path(__file__).resolve().parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)
_LIB_DIR = str(Path(_SCRIPTS_DIR) / "lib")
if _LIB_DIR not in sys.path:
    sys.path.insert(0, _LIB_DIR)

from adr_lib import is_adr_path  # noqa: E402 — the one ADR-path policy (scripts/adr_lib.py)
from gh import (  # noqa: E402 — the one gh policy (scripts/lib/gh.py)
    FILE_STATUSES,
    decode_json,
    field,
    flatten_pages,
    gh_json,
    run_gh,
)
from pr_classify_contract import (  # noqa: E402 — the pinned model contract
    API_URL,
    LABELS,
    LABEL_DESCRIPTIONS,
    MODEL,
    QUESTIONS,
    label_name,
)
from pr_classify_diff import (  # noqa: E402 — the lowest layer: the typed error, the diff shapes and grammar
    ChangedFile,
    ClassifyError,
    Section,
    emit_patch,
)

REQUEST_TIMEOUT_S = 290  # the endpoint caps a request at 5 minutes


class FileStat(NamedTuple):
    """One changed file with its ± counts — gh's per-file shape."""

    path: str
    additions: int
    deletions: int


class Pr(NamedTuple):
    """The PR facts the state document needs (everything else is the patch)."""

    number: int
    title: str
    body: str
    is_draft: bool
    head_ref_oid: str
    files: list[FileStat]


class AdrDocument(NamedTuple):
    """One fetched ADR: its path and full (possibly capped) text — the
    typed shape `AdrFetch` carries; the wire dict exists only inside
    build_state's state document."""

    path: str
    content: str


class AdrFetch(NamedTuple):
    """The ADR texts a PR touches, full text — the state layer applies
    its own cap and states the omission — and deleted paths (named, not
    fetched)."""

    documents: list[AdrDocument]
    deleted: list[str]


def normalize_pr(payload: Any) -> Pr:
    """Pure payload→Pr conversion for a payload that carries its own
    `files` array (path/additions/deletions): the files are decoded here,
    the rest by `build_pr`."""
    files = [
        FileStat(
            path=field(f, "path", str, error=ClassifyError),
            additions=field(f, "additions", int, error=ClassifyError),
            deletions=field(f, "deletions", int, error=ClassifyError),
        )
        for f in field(payload, "files", list, error=ClassifyError)
    ]
    return build_pr(payload, files)


def build_pr(payload: Any, files: list[FileStat]) -> Pr:
    """The PR record from the `gh pr view` facts and already-typed files:
    strict fields via the shared gh field policy — no fabricated defaults,
    a bool never passes as an int, and an explicit null title/body becomes
    the empty string. Built with keyword arguments so field order is never
    load-bearing."""
    title = field(payload, "title", str, error=ClassifyError, optional=True)
    body = field(payload, "body", str, error=ClassifyError, optional=True)
    return Pr(
        number=field(payload, "number", int, error=ClassifyError),
        title="" if title is None else title,
        body="" if body is None else body,
        is_draft=field(payload, "isDraft", bool, error=ClassifyError),
        head_ref_oid=field(payload, "headRefOid", str, error=ClassifyError),
        files=files,
    )


# GitHub's diff endpoint (`gh pr diff`) refuses a PR of more than this many
# files with HTTP 406; the paginated list-files endpoint serves up to 3000.
DIFF_ENDPOINT_FILE_CAP = 300


def decode_changed_files(entries: list[Any]) -> list[ChangedFile]:
    """Decode raw list-files entries (`filename`, `status`, `additions`,
    `deletions`, optional `patch`, `previous_filename`) once, strictly: a
    status outside gh's vocabulary is refused, never read as a default."""
    files = []
    for entry in entries:
        status = field(entry, "status", str, error=ClassifyError)
        if status not in FILE_STATUSES:
            raise ClassifyError(f"unrecognized PR file status: {status!r}")
        path = field(entry, "filename", str, error=ClassifyError)
        previous = field(entry, "previous_filename", str, error=ClassifyError, optional=True)
        if status == "renamed" and not previous:
            raise ClassifyError(f"renamed PR file missing 'previous_filename': {path!r}")
        files.append(
            ChangedFile(
                path=path,
                additions=field(entry, "additions", int, error=ClassifyError),
                deletions=field(entry, "deletions", int, error=ClassifyError),
                status=status,
                previous_path=previous,
                patch=field(entry, "patch", str, error=ClassifyError, optional=True),
            )
        )
    return files


def fetch_changed_files(repo: str, number: int) -> list[ChangedFile]:
    """Every changed file through the paginated list-files API — the one
    read with no 300-file cap — decoded once into typed records."""
    pages = gh_json(
        [
            "gh", "api", "--paginate", "--slurp",
            f"repos/{repo}/pulls/{number}/files?per_page=100",
        ],
        error=ClassifyError,
    )
    return decode_changed_files(
        flatten_pages(pages, "pull request files", error=ClassifyError)
    )


def fetch_pr(repo: str, number: int, files: list[ChangedFile]) -> Pr:
    """Fetch and normalize the PR facts via the shared gh policy. The
    changed files are the decoded list-files records the caller read once
    (not `gh pr view --json files`), so a PR past the diff endpoint's cap
    still classifies."""
    payload = gh_json(
        [
            "gh", "pr", "view", str(number), "--repo", repo, "--json",
            "number,title,body,isDraft,headRefOid",
        ],
        error=ClassifyError,
    )
    if not isinstance(payload, dict):
        raise ClassifyError("pull request payload is not a JSON object")
    stats = [FileStat(f.path, f.additions, f.deletions) for f in files]
    return build_pr(payload, stats)


def patch_from_files(entries: list[Any]) -> str:
    """The patch rebuilt from raw list-files entries: decode, then the
    diff layer's one writer."""
    return emit_patch(decode_changed_files(entries))


def fetch_patch(repo: str, pr: Pr, files: list[ChangedFile]) -> str:
    """The PR's patch: `gh pr diff` while the PR fits the diff endpoint,
    rebuilt from the decoded list-files records already read beyond its
    file cap."""
    if len(files) > DIFF_ENDPOINT_FILE_CAP:
        return emit_patch(files)
    return run_gh(
        ["gh", "pr", "diff", str(pr.number), "--repo", repo], error=ClassifyError
    )


def collect_adrs(repo: str, pr: Pr, sections: list[Section]) -> AdrFetch:
    """Fetch the full text of every ADR the PR touches from its head;
    deleted ones are named, not fetched. One object answers both
    questions — each Section carries its path and its deletedness, and
    the ADR-path acceptance is adr_lib's `is_adr_path`, not re-spelled
    here."""
    documents: list[AdrDocument] = []
    deleted: list[str] = []
    for section in sections:
        if not is_adr_path(section.path):
            continue
        if section.deleted:
            deleted.append(section.path)
            continue
        content = run_gh(
            [
                "gh", "api",
                f"repos/{repo}/contents/{urllib.parse.quote(section.path)}"
                f"?ref={pr.head_ref_oid}",
                "-H", "Accept: application/vnd.github.raw",
            ],
            error=ClassifyError,
        )
        documents.append(AdrDocument(path=section.path, content=content))
    return AdrFetch(documents=documents, deleted=deleted)


def classify(state: dict[str, Any], api_key: str) -> dict[str, Any]:
    """One systemone pass: state + every question, probabilities back —
    the response decoded through the one typed refusal."""
    body = json.dumps(
        {"model": MODEL, "state": state, "questions": QUESTIONS}
    ).encode()
    request = urllib.request.Request(
        API_URL,
        data=body,
        method="POST",
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
        },
    )
    for attempt in (1, 2):
        try:
            with urllib.request.urlopen(request, timeout=REQUEST_TIMEOUT_S) as resp:
                payload = decode_json(resp.read().decode("utf-8"), error=ClassifyError)
            break
        except urllib.error.HTTPError as err:
            detail = err.read().decode("utf-8", "replace")[:400]
            if attempt == 1 and err.code in (429, 502, 503):
                retry_after = (err.headers or {}).get("Retry-After", "")
                time.sleep(min(float(retry_after) if retry_after.isdigit() else 30.0, 60.0))
                continue
            raise ClassifyError(f"fireworks {err.code}: {detail}") from err
        except urllib.error.URLError as err:
            raise ClassifyError(f"fireworks unreachable: {err.reason}") from err
    answers = payload.get("answers") if isinstance(payload, dict) else None
    if not isinstance(answers, dict):
        raise ClassifyError("fireworks response carries no answers object")
    return payload


def label_names(payload: Any, what: str) -> list[str]:
    """Label names out of a gh labels payload — strict on both shapes gh
    uses (`gh label list` answers a bare list, `gh pr view --json labels`
    wraps it in an object); every entry's refusal is the shared field
    policy's, never a duplicated container check."""
    labels = payload.get("labels") if isinstance(payload, dict) else payload
    if not isinstance(labels, list):
        raise ClassifyError(f"{what} payload is not a labels list")
    return [field(entry, "name", str, error=ClassifyError) for entry in labels]


def ensure_labels(repo: str) -> None:
    """Create any of the script's labels that do not exist yet (idempotent)."""
    existing = set(
        label_names(
            gh_json(
                ["gh", "label", "list", "--repo", repo, "--json", "name", "--limit", "300"],
                error=ClassifyError,
            ),
            "gh label list",
        )
    )
    for dimension, levels in LABELS.items():
        for level, color in levels.items():
            name = label_name(dimension, level)
            if name not in existing:
                run_gh(
                    [
                        "gh", "label", "create", name, "--repo", repo,
                        "--color", color, "--description", LABEL_DESCRIPTIONS[dimension],
                    ],
                    error=ClassifyError,
                )


def set_labels(repo: str, number: int, wanted: list[str]) -> None:
    """Set-replace the complexity:*/risk:*/changelog:* labels; other labels
    untouched."""
    current = label_names(
        gh_json(
            ["gh", "pr", "view", str(number), "--repo", repo, "--json", "labels"],
            error=ClassifyError,
        ),
        "gh pr view labels",
    )
    owned = tuple(label_name(dimension, "") for dimension in LABELS)
    stale = [
        name for name in current
        if name.startswith(owned) and name not in wanted
    ]
    to_add = [name for name in wanted if name not in current]
    if to_add or stale:
        args = ["gh", "pr", "edit", str(number), "--repo", repo]
        if to_add:
            args += ["--add-label", ",".join(to_add)]
        if stale:
            args += ["--remove-label", ",".join(stale)]
        run_gh(args, error=ClassifyError)
