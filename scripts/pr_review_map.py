#!/usr/bin/env python3
"""Post or update a sticky Mermaid architecture review map comment on a PR.

Fetches the PR's changed files via `gh api --paginate --slurp`, projects
them onto the checked-out workspace Cargo graph (`pr_review_map_workspace.py`
+ `pr_review_map_graph.py`), renders a Mermaid flowchart + collapsible
tables (`pr_review_map_render.py`), and upserts one sticky bot comment
(`<!-- relate:review-map -->`).

For docs/CI-only PRs (zero workspace crates touched), no comment is
posted — and any stale bot review-map comment from an earlier push is
deleted.

Usage:
  python3 scripts/pr_review_map.py --pr 1447 --dry-run
  python3 scripts/pr_review_map.py --pr 1447 --repo relatedb/relate --head-sha abc1234
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path
from typing import Any

_SCRIPTS_DIR = Path(__file__).resolve().parent
if str(_SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(_SCRIPTS_DIR))

from lib.gh import field, flatten_pages, gh_json, resolve_repo as gh_resolve_repo, run_gh  # noqa: E402
from pr_review_map_graph import build_review_map  # noqa: E402
from pr_review_map_model import ChangeKind, PrFile, ReviewMapError, ZoomLevel  # noqa: E402
from pr_review_map_render import MARKER, render_review_map  # noqa: E402
from pr_review_map_workspace import load_workspace  # noqa: E402

BOT_LOGIN = "github-actions[bot]"
_REPO_SEGMENT_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]*")

GITHUB_FILE_STATUS: dict[str, ChangeKind] = {
    "added": ChangeKind.ADDED,
    "modified": ChangeKind.MODIFIED,
    "changed": ChangeKind.MODIFIED,
    "copied": ChangeKind.ADDED,
    "removed": ChangeKind.REMOVED,
    "renamed": ChangeKind.RENAMED,
}


def validate_repo(repo: str) -> str:
    """Validate `owner/name` so a bad argument can never traverse API paths."""
    parts = repo.split("/")
    if len(parts) != 2 or not all(_REPO_SEGMENT_RE.fullmatch(p) for p in parts):
        raise ReviewMapError(f"invalid repository name: {repo!r}")
    return repo


def resolve_repo() -> str:
    return validate_repo(gh_resolve_repo(error=ReviewMapError))


def fetch_pr_files(repo: str, pr: int) -> list[PrFile]:
    payload = gh_json(
        ["gh", "api", "--paginate", "--slurp", f"repos/{repo}/pulls/{pr}/files?per_page=100"],
        error=ReviewMapError,
    )
    return normalize_pr_files(payload)


def normalize_pr_files(payload: Any) -> list[PrFile]:
    """Validate `--slurp` pages from `/pulls/{pr}/files` into typed `PrFile` records."""
    entries = flatten_pages(payload, "pull request files", error=ReviewMapError)
    files: list[PrFile] = []
    for entry in entries:
        raw_status = field(entry, "status", str, error=ReviewMapError)
        status = GITHUB_FILE_STATUS.get(raw_status)
        if status is None:
            raise ReviewMapError(f"unrecognized PR file status: {raw_status!r}")
        path = field(entry, "filename", str, error=ReviewMapError)
        patch = field(entry, "patch", str, error=ReviewMapError, optional=True)
        prev = field(entry, "previous_filename", str, error=ReviewMapError, optional=True)
        if status is ChangeKind.RENAMED and not prev:
            raise ReviewMapError(f"renamed PR file missing 'previous_filename': {path!r}")
        files.append(
            PrFile(
                path=path,
                status=status,
                additions=field(entry, "additions", int, error=ReviewMapError),
                deletions=field(entry, "deletions", int, error=ReviewMapError),
                patch=patch,
                previous_path=prev,
            )
        )
    return files


def fetch_pr_head_sha(repo: str, pr: int) -> str:
    payload = gh_json(["gh", "api", f"repos/{repo}/pulls/{pr}"], error=ReviewMapError)
    head = field(payload, "head", dict, error=ReviewMapError)
    return field(head, "sha", str, error=ReviewMapError)


def find_bot_comment_id(payload: Any) -> int | None:
    """Return the newest review-map comment ID authored by `BOT_LOGIN`, or `None`.

    Author filtering prevents another user's comment containing `MARKER`
    from ever being edited or deleted by the workflow.
    """
    comments = flatten_pages(payload, "issue comments", error=ReviewMapError)
    matched_id: int | None = None
    for comment in comments:
        user = field(comment, "user", dict, error=ReviewMapError)
        login = field(user, "login", str, error=ReviewMapError)
        if login != BOT_LOGIN:
            continue
        body = field(comment, "body", str, error=ReviewMapError, optional=True)
        if body is not None and body.startswith(MARKER):
            matched_id = field(comment, "id", int, error=ReviewMapError)
    return matched_id


def upsert_comment(repo: str, pr: int, body: str | None) -> str:
    """Create, update, delete, or skip the sticky bot comment; returns action name."""
    comments_payload = gh_json(
        ["gh", "api", "--paginate", "--slurp", f"repos/{repo}/issues/{pr}/comments?per_page=100"],
        error=ReviewMapError,
    )
    existing_id = find_bot_comment_id(comments_payload)

    if body is None:
        if existing_id is None:
            return "skipped"
        run_gh(
            ["gh", "api", "-X", "DELETE", f"repos/{repo}/issues/comments/{existing_id}"],
            error=ReviewMapError,
        )
        return "deleted"

    if existing_id is not None:
        run_gh(
            [
                "gh",
                "api",
                "-X",
                "PATCH",
                f"repos/{repo}/issues/comments/{existing_id}",
                "-f",
                f"body={body}",
            ],
            error=ReviewMapError,
        )
        return "updated"

    run_gh(
        [
            "gh",
            "api",
            "-X",
            "POST",
            f"repos/{repo}/issues/{pr}/comments",
            "-f",
            f"body={body}",
        ],
        error=ReviewMapError,
    )
    return "created"


def _parse_args(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Render and upsert a sticky Mermaid PR architecture review map comment."
    )
    parser.add_argument("--pr", type=int, required=True, help="Pull request number.")
    parser.add_argument(
        "--repo",
        default=None,
        help="GitHub repository in owner/name form (defaults to current gh repo).",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=_SCRIPTS_DIR.parent,
        help="Workspace checkout root containing the root Cargo.toml.",
    )
    parser.add_argument(
        "--head-sha",
        default=None,
        help="PR head commit SHA to show in the footer (fetched via gh if omitted).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Print the rendered Markdown to stdout instead of posting to GitHub.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = _parse_args(argv)
    try:
        repo = validate_repo(args.repo) if args.repo is not None else resolve_repo()
        workspace = load_workspace(args.root)
        files = fetch_pr_files(repo, args.pr)
        review_map = build_review_map(workspace, files, root=args.root)
        head_sha = (
            args.head_sha
            if args.head_sha is not None or review_map.zoom is ZoomLevel.EMPTY
            else fetch_pr_head_sha(repo, args.pr)
        )
        rendered = render_review_map(review_map, head_sha=head_sha)
        if args.dry_run:
            if rendered is None:
                print("(no workspace crates touched — comment skipped)", file=sys.stderr)
            else:
                sys.stdout.write(rendered)
            return 0
        action = upsert_comment(repo, args.pr, rendered)
        print(f"pr-review-map: {action} comment on {repo}#{args.pr}", file=sys.stderr)
        return 0
    except ReviewMapError as err:
        print(f"pr-review-map: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
