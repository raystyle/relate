"""Cargo workspace manifest parser for the PR review map.

Reads root and member `Cargo.toml` files via Python 3.11+ `tomllib` (no
`cargo` invocation, no Rust build) and produces a `WorkspaceGraph`.
Every malformed manifest shape raises `ReviewMapError`.
"""

from __future__ import annotations

import fnmatch
import os
import tomllib
from pathlib import Path
from typing import Any, NamedTuple

from pr_review_map_model import Crate, CrateNode, ReviewMapError, WorkspaceGraph

_SKIP_WALK_DIRS: frozenset[str] = frozenset({".git", "target", "node_modules", ".venv"})


def normalize_rel(path: str) -> str:
    """Normalize a relative workspace path to forward-slash form without edge slashes."""
    return os.path.normpath(path).replace("\\", "/").strip("/")


def _read_text(path: Path) -> str:
    try:
        return path.read_bytes().decode("utf-8")
    except (OSError, UnicodeDecodeError) as err:
        raise ReviewMapError(f"failed to read {path}: {err}") from err


def _parse_toml_text(text: str, label: str) -> dict[str, Any]:
    try:
        doc = tomllib.loads(text)
    except tomllib.TOMLDecodeError as err:
        raise ReviewMapError(f"invalid TOML in {label}: {err}") from err
    if not isinstance(doc, dict):
        raise ReviewMapError(f"TOML root in {label} is not a table")
    return doc


def _require_table(value: Any, section_label: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise ReviewMapError(f"{section_label} must be a table")
    return value


def _optional_table(
    container: dict[str, Any], key: str, section_label: str
) -> dict[str, Any] | None:
    """Return `container[key]` as a table if present, `None` if absent, or raise."""
    val = container.get(key)
    if val is None:
        return None
    return _require_table(val, section_label)


def _string_list(value: Any, section_label: str) -> tuple[str, ...]:
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        raise ReviewMapError(f"{section_label} must be a list of strings")
    return tuple(value)


def parse_crate_manifest(text: str, label: str) -> tuple[str, dict[str, Any]]:
    """Parse a crate's Cargo.toml text and return `(package_name, doc)`."""
    doc = _parse_toml_text(text, label)
    pkg = _optional_table(doc, "package", f"{label} [package]")
    if pkg is None or not isinstance(pkg.get("name"), str) or not pkg["name"]:
        raise ReviewMapError(f"{label} missing [package].name")
    return pkg["name"], doc


def _match_segments(path_parts: tuple[str, ...], pat_parts: tuple[str, ...]) -> bool:
    """Match normalized `/`-split path segments; `*` never crosses `/`."""
    if not pat_parts:
        return not path_parts
    head, tail = pat_parts[0], pat_parts[1:]
    if head == "**":
        return _match_segments(path_parts, tail) or (
            bool(path_parts) and _match_segments(path_parts[1:], pat_parts)
        )
    if not path_parts:
        return False
    return fnmatch.fnmatchcase(path_parts[0], head) and _match_segments(path_parts[1:], tail)


def _glob_match(rel_dir: str, pattern: str) -> bool:
    norm_path = normalize_rel(rel_dir)
    norm_pat = normalize_rel(pattern)
    if not norm_path or not norm_pat:
        return False
    return _match_segments(tuple(norm_path.split("/")), tuple(norm_pat.split("/")))


def _is_excluded(rel_dir: str, excludes: tuple[str, ...]) -> bool:
    norm_dir = normalize_rel(rel_dir)
    for pattern in excludes:
        norm_pat = normalize_rel(pattern)
        if norm_dir == norm_pat or norm_dir.startswith(norm_pat + "/"):
            return True
        if _glob_match(norm_dir, norm_pat):
            return True
    return False


def matches_workspace_member(
    rel_dir: str, members: tuple[str, ...], excludes: tuple[str, ...]
) -> bool:
    """Single membership predicate shared by disk loading and PR-added crate synthesis."""
    if _is_excluded(rel_dir, excludes):
        return False
    return any(_glob_match(rel_dir, pat) for pat in members)


def _discover_member_dirs(
    root: Path, members: tuple[str, ...], excludes: tuple[str, ...]
) -> list[str]:
    """Walk candidate directories under `root` and filter through `matches_workspace_member`."""
    split_pats = [normalize_rel(p).split("/") for p in members if normalize_rel(p)]
    if not split_pats:
        return []
    has_globstar = any("**" in parts for parts in split_pats)
    max_depth = None if has_globstar else max(len(parts) for parts in split_pats)

    found: list[str] = []
    for dirpath, dirnames, filenames in os.walk(root):
        rel = os.path.relpath(dirpath, root)
        depth = 0 if rel == "." else len(Path(rel).parts)
        dirnames[:] = sorted(d for d in dirnames if d not in _SKIP_WALK_DIRS)
        if max_depth is not None and depth >= max_depth:
            dirnames.clear()
        if rel == "." or "Cargo.toml" not in filenames:
            continue
        norm_rel = normalize_rel(rel)
        if matches_workspace_member(norm_rel, members, excludes):
            found.append(norm_rel)
    return sorted(found)


class _PathDep(NamedTuple):
    path: str


class _WorkspaceDep(NamedTuple):
    pass


def _parse_dep_spec(spec: Any, label: str) -> _PathDep | _WorkspaceDep | None:
    """Validate one Cargo dependency entry into a path dep, workspace dep, or external dep."""
    if isinstance(spec, str):
        return None
    if not isinstance(spec, dict):
        raise ReviewMapError(f"{label} must be a version string or table")
    has_path = "path" in spec
    has_workspace = "workspace" in spec
    if has_workspace and (has_path or "version" in spec):
        raise ReviewMapError(f"{label} cannot combine 'workspace' with 'path' or 'version'")
    if has_path:
        raw_path = spec["path"]
        if not isinstance(raw_path, str) or not raw_path:
            raise ReviewMapError(f"{label} 'path' must be a non-empty string")
        return _PathDep(raw_path)
    if has_workspace:
        if spec["workspace"] is not True:
            raise ReviewMapError(f"{label} 'workspace' must be true")
        return _WorkspaceDep()
    return None


def _extract_workspace_dep_dirs(ws: dict[str, Any], label: str) -> dict[str, str]:
    ws_deps = _optional_table(ws, "dependencies", f"{label} [workspace.dependencies]")
    if ws_deps is None:
        return {}
    result: dict[str, str] = {}
    for key, spec in ws_deps.items():
        dep_label = f"{label} [workspace.dependencies].{key}"
        match _parse_dep_spec(spec, dep_label):
            case _PathDep(raw_path):
                result[key] = normalize_rel(raw_path)
            case _WorkspaceDep():
                raise ReviewMapError(f"{dep_label} cannot set 'workspace = true'")
            case None:
                pass
    return result


def _normal_dep_tables(doc: dict[str, Any], label: str) -> list[dict[str, Any]]:
    tables: list[dict[str, Any]] = []
    deps = _optional_table(doc, "dependencies", f"{label} [dependencies]")
    if deps is not None:
        tables.append(deps)
    targets = _optional_table(doc, "target", f"{label} [target]")
    if targets is not None:
        for cfg_key, raw_cfg in targets.items():
            cfg_table = _require_table(raw_cfg, f"{label} [target.{cfg_key}]")
            t_deps = _optional_table(
                cfg_table, "dependencies", f"{label} [target.{cfg_key}.dependencies]"
            )
            if t_deps is not None:
                tables.append(t_deps)
    return tables


def resolve_normal_deps(
    member_dir: str,
    doc: dict[str, Any],
    known_dirs: set[str],
    workspace_dep_dirs: dict[str, str],
) -> frozenset[str]:
    """Resolve normal (non-dev, non-build) internal workspace deps for one crate."""
    found: set[str] = set()
    label = f"{member_dir}/Cargo.toml"
    for table in _normal_dep_tables(doc, label):
        for dep_key, spec in table.items():
            match _parse_dep_spec(spec, f"{label} dependency {dep_key!r}"):
                case _PathDep(raw_path):
                    target: str | None = normalize_rel(os.path.join(member_dir, raw_path))
                case _WorkspaceDep():
                    target = workspace_dep_dirs.get(dep_key)
                case None:
                    target = None
            if target is not None and target in known_dirs and target != member_dir:
                found.add(target)
    return frozenset(found)


def load_workspace(root: Path) -> WorkspaceGraph:
    """Parse workspace members and normal internal dependencies from Cargo.toml files."""
    manifest = root / "Cargo.toml"
    if not manifest.is_file():
        raise ReviewMapError(f"workspace manifest not found: {manifest}")

    root_doc = _parse_toml_text(_read_text(manifest), str(manifest))
    ws = _optional_table(root_doc, "workspace", f"{manifest} [workspace]")
    if ws is None:
        raise ReviewMapError(f"{manifest} has no [workspace] table")

    member_patterns = _string_list(ws.get("members"), f"{manifest} [workspace].members")
    exclude_patterns = _string_list(ws.get("exclude", []), f"{manifest} [workspace].exclude")
    workspace_dep_dirs = _extract_workspace_dep_dirs(ws, str(manifest))
    member_dirs = _discover_member_dirs(root, member_patterns, exclude_patterns)

    docs: dict[str, dict[str, Any]] = {}
    crates: dict[str, Crate] = {}

    for rel_dir in member_dirs:
        rel_manifest = f"{rel_dir}/Cargo.toml"
        name, doc = parse_crate_manifest(_read_text(root / rel_manifest), rel_manifest)
        docs[rel_dir] = doc
        crates[rel_dir] = Crate.for_rel_dir(rel_dir, name)

    known_dirs = set(crates)
    nodes: dict[str, CrateNode] = {
        rel_dir: CrateNode(
            crate=crates[rel_dir],
            deps=resolve_normal_deps(rel_dir, docs[rel_dir], known_dirs, workspace_dep_dirs),
        )
        for rel_dir in crates
    }
    return WorkspaceGraph(
        nodes=nodes,
        member_patterns=member_patterns,
        exclude_patterns=exclude_patterns,
        workspace_dep_dirs=workspace_dep_dirs,
    )
