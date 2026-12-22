#!/usr/bin/env python3
"""Helpers for the public-API stability gate (ADR-0960).

  api_gate.py packages --base REF
      Print, one per line, the published workspace crates that also exist at
      REF: the set `cargo semver-checks` can compare. A crate the PR adds has
      no baseline; a crate with `publish = false` is not a public API.

  api_gate.py packages --base REF --changed
      Same, narrowed to the crates the change since REF can affect: a crate
      whose files changed, plus every workspace crate that depends on one
      (normal or build edge; a dev edge cannot change an API). A change to
      the root Cargo.toml or rust-toolchain.toml affects every crate.

  api_gate.py approval --repo OWNER/NAME --pr N [--label NAME]
      Exit 0 when a maintainer other than the PR author holds the approval
      label on the PR right now and no earlier than the head's push, 1
      otherwise (a push after the approval revokes it). The label is the one escape
      hatch for an intentional break; an agent that opened the PR cannot
      apply it to itself because the author never counts.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
sys.path.insert(0, str(Path(__file__).resolve().parent))

import remediation  # noqa: E402
from gh import field, flatten_pages, gh_json  # noqa: E402 — the one gh policy (scripts/lib/gh.py)
from crates_publish_order import (  # noqa: E402
    CRATES_IO_REGISTRY,
    DependencyKind,
    PublishPolicy,
    manifest_publish_policy,
    parse_metadata,
    read_cargo_metadata,
)

APPROVAL_LABEL = "api-break-approved"
APPROVER_PERMISSIONS = frozenset({"admin", "maintain", "write"})


class ApiGateError(Exception):
    """A refusal the gate reports as one line and exit 2."""


@dataclass(frozen=True)
class BaseTree:
    """What the baseline commit holds, read once: its file set, the head paths
    that are renames of base paths, and the manifests it declares."""

    ref: str
    paths: frozenset[str]
    renames: dict[str, str]
    read: Callable[[str], str]

    def base_path(self, head_path: str) -> str | None:
        """Where `head_path` lived at the base, None when the base has no such file."""
        path = self.renames.get(head_path, head_path)
        return path if path in self.paths else None


def manifest_policy(manifest_toml: str, workspace: PublishPolicy, ctx: str) -> PublishPolicy:
    """One manifest's `publish` policy as the base declared it;
    `publish.workspace = true` takes the workspace's, resolved once by the caller."""
    value = tomllib.loads(manifest_toml).get("package", {}).get("publish")
    if isinstance(value, dict):
        if value != {"workspace": True}:
            raise ApiGateError(f"{ctx}: unrecognized publish key {value!r}")
        return workspace
    try:
        return manifest_publish_policy(value, ctx)
    except ValueError as e:
        raise ApiGateError(str(e)) from e


def workspace_policy(workspace_toml: str) -> PublishPolicy:
    """`[workspace.package].publish`, the value members inherit."""
    value = tomllib.loads(workspace_toml).get("workspace", {}).get("package", {}).get("publish")
    try:
        return manifest_publish_policy(value, "root Cargo.toml")
    except ValueError as e:
        raise ApiGateError(str(e)) from e


def packages_at_base(metadata_json: str, base: BaseTree, root: Path) -> list[str]:
    """Workspace crates the base published to crates-io. The set is decided by
    the base's manifests: a PR's own edit of a crate's `publish` key or
    directory never removes it from the comparison."""
    manifests = {p["name"]: p["manifest_path"] for p in json.loads(metadata_json)["packages"]}
    workspace = workspace_policy(base.read("Cargo.toml"))
    names = []
    for name in parse_metadata(metadata_json):
        rel = Path(manifests[name]).relative_to(root).as_posix()
        at_base = base.base_path(rel)
        if at_base is not None and manifest_policy(base.read(at_base), workspace, at_base).allows(CRATES_IO_REGISTRY):
            names.append(name)
    return sorted(names)


ALL_CRATES_FILES = frozenset({"Cargo.toml", "rust-toolchain.toml"})


def affected_packages(metadata_json: str, changed_paths: list[str], root: Path) -> set[str]:
    """Workspace crates whose public API the changed paths can alter: the
    crates owning a changed file and, transitively, their dependents."""
    manifests = {p["name"]: p["manifest_path"] for p in json.loads(metadata_json)["packages"]}
    pkgs = parse_metadata(metadata_json)
    if ALL_CRATES_FILES & set(changed_paths):
        return set(pkgs)
    dirs = {name: Path(manifests[name]).relative_to(root).parent.as_posix() for name in pkgs}
    changed: set[str] = set()
    for path in changed_paths:
        owners = [n for n, d in dirs.items() if d != "." and (path == d or path.startswith(d + "/"))]
        if owners:
            changed.add(max(owners, key=lambda n: len(dirs[n])))
    dependents: dict[str, set[str]] = {n: set() for n in pkgs}
    for name, pkg in pkgs.items():
        for dep in pkg.dependencies:
            if dep.kind is not DependencyKind.DEV and dep.name in dependents:
                dependents[dep.name].add(name)
    hit = set(changed)
    todo = list(changed)
    while todo:
        for user in dependents[todo.pop()]:
            if user not in hit:
                hit.add(user)
                todo.append(user)
    return hit


def approved(
    events: list[dict[str, Any]],
    *,
    pr_author: str,
    label: str,
    permission_of: Callable[[str], str],
    head_pushed_at: str,
) -> bool:
    """True when the latest event for `label` is an application by a
    maintainer who is neither the PR author nor a bot, made at or after
    the head's push (a push after the approval revokes it; ISO-8601 UTC
    timestamps compare as strings). A later removal supersedes it."""
    decisive = [e for e in events if e.get("event") in ("labeled", "unlabeled") and e.get("label", {}).get("name") == label]
    if not decisive:
        return False
    last = decisive[-1]
    created_at = field(last, "created_at", str, error=ApiGateError)
    actor = last.get("actor") or {}
    login = actor.get("login")
    return (
        last["event"] == "labeled"
        and actor.get("type") == "User"
        and bool(login)
        and login != pr_author
        and created_at >= head_pushed_at
        and permission_of(login) in APPROVER_PERMISSIONS
    )


def api(path: str, *extra: str) -> Any:
    return gh_json(["gh", "api", path, *extra], error=ApiGateError)


def git_out(*args: str) -> str:
    """A git command's stdout; any failure is one typed refusal naming the command."""
    proc = subprocess.run(["git", *args], capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise ApiGateError(f"git {' '.join(args)} failed: {proc.stderr.strip()}")
    return proc.stdout


def read_base_tree(base: str) -> tuple[BaseTree, list[str]]:
    """The baseline tree for `base` and the head paths changed since it, from
    one diff. `base` is the merge base of the ref and HEAD: never the ref's tip."""
    changes = [line.split("\t") for line in git_out("diff", "--name-status", "-M", base, "HEAD").splitlines()]
    renames = {cols[2]: cols[1] for cols in changes if cols[0].startswith("R") and len(cols) == 3}
    paths = frozenset(git_out("ls-tree", "-r", "--name-only", base).splitlines())
    tree = BaseTree(ref=base, paths=paths, renames=renames, read=lambda rel: git_out("show", f"{base}:{rel}"))
    return tree, [cols[-1] for cols in changes]


def cmd_packages(args: argparse.Namespace) -> int:
    base = git_out("merge-base", args.base, "HEAD").strip()
    root = Path(git_out("rev-parse", "--show-toplevel").strip()).resolve()
    try:
        meta = read_cargo_metadata()
    except ValueError as e:
        raise ApiGateError(str(e)) from e
    tree, changed = read_base_tree(base)
    names = packages_at_base(meta, tree, root)
    if args.changed:
        hit = affected_packages(meta, changed, root)
        names = [n for n in names if n in hit]
    print("\n".join(names))
    return 0


def head_reached_pr_at(suites: list[dict[str, Any]], events: list[dict[str, Any]], pr: int, head_sha: str) -> str:
    """Server-side time the head commit reached THIS pull request: the earliest
    check suite attached to this PR for that commit, or a later force-push
    event. Suites a commit gathered elsewhere (another branch, a throwaway PR)
    do not count, so staging the commit first cannot back-date it. A commit's
    own dates are author-controlled and say nothing about when it arrived."""
    ours = [
        field(suite, "created_at", str, error=ApiGateError)
        for suite in suites
        if any(p.get("number") == pr for p in field(suite, "pull_requests", list, error=ApiGateError))
    ]
    if not ours:
        raise ApiGateError(f"no check suite attached to PR #{pr} exists for head {head_sha}")
    pushed_at = min(ours)
    for ev in events:
        if ev.get("event") == "head_ref_force_pushed":
            pushed_at = max(pushed_at, field(ev, "created_at", str, error=ApiGateError))
    return pushed_at


def cmd_approval(args: argparse.Namespace) -> int:
    repo, pr = args.repo, args.pr
    events = flatten_pages(api(f"repos/{repo}/issues/{pr}/events", "--paginate", "--slurp"), "issue events", error=ApiGateError)
    pull = api(f"repos/{repo}/pulls/{pr}")
    author = field(field(pull, "user", dict, error=ApiGateError), "login", str, error=ApiGateError)
    head_sha = field(field(pull, "head", dict, error=ApiGateError), "sha", str, error=ApiGateError)
    suites = field(api(f"repos/{repo}/commits/{head_sha}/check-suites"), "check_suites", list, error=ApiGateError)
    pushed_at = head_reached_pr_at(suites, events, pr, head_sha)

    def permission(login: str) -> str:
        return field(api(f"repos/{repo}/collaborators/{login}/permission"), "permission", str, error=ApiGateError)

    ok = approved(events, pr_author=author, label=args.label, permission_of=permission, head_pushed_at=pushed_at)
    print(f"api_gate: label '{args.label}' {'applied by a maintainer after the head commit' if ok else 'not applied by a maintainer other than the author after the head commit'}")
    if not ok:
        remediation.emit(
            "public API break approval",
            "ADR-0960: a breaking change to a public Rust or C API needs a human maintainer's explicit approval.",
            "Keep the API (restore the item or add the new form beside it) and push; the check re-runs.",
            "the break is intended: ask the human driver; a maintainer other than the author applies the `api-break-approved` label after the last push (not yours to apply), and the PR body and ADR name the break.",
        )
    return 0 if ok else 1


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("packages")
    p.add_argument("--base", default="origin/main")
    p.add_argument("--changed", action="store_true")
    p.set_defaults(fn=cmd_packages)
    a = sub.add_parser("approval")
    a.add_argument("--repo", required=True)
    a.add_argument("--pr", required=True, type=int)
    a.add_argument("--label", default=APPROVAL_LABEL)
    a.set_defaults(fn=cmd_approval)
    args = ap.parse_args(argv)
    try:
        return args.fn(args)
    except (ApiGateError, OSError) as e:
        print(f"api_gate: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
