"""Diff-to-graph projection layer for the PR review map.

Zero network calls, zero `gh` invocations: projects a normalized list of
`PrFile` changes onto a `WorkspaceGraph` (synthesizing any brand-new
workspace crates introduced by the PR), computes auto-zoom level,
resolves intra-crate module edges, and ranks untouched impacted crates.
"""

from __future__ import annotations

from collections import Counter
from collections.abc import Iterable
from pathlib import Path
from typing import Any, NamedTuple

from pr_review_map_model import (
    ChangeKind,
    Crate,
    CrateNode,
    ImpactedCrate,
    OutsideFile,
    PrFile,
    ReviewMap,
    ReviewMapError,
    TouchedCrate,
    TouchedModule,
    WorkspaceGraph,
    ZoomLevel,
    layer_rank,
)
from pr_review_map_rust import (
    MAX_SOURCE_BYTES,
    RustFile,
    classify_module_bucket,
    extract_patch_added_lines,
    resolve_module_edges,
)
from pr_review_map_workspace import (
    matches_workspace_member,
    normalize_rel,
    parse_crate_manifest,
    resolve_normal_deps,
)

AUTO_ZOOM_MAX_CRATES = 2


class _AddedCrate(NamedTuple):
    crate: Crate
    doc: dict[str, Any] | None


def _synthesize_added_nodes(
    workspace: WorkspaceGraph, files: list[PrFile]
) -> dict[str, CrateNode]:
    """Detect brand-new workspace crates introduced by the PR (absent on base ref)."""
    added: dict[str, _AddedCrate] = {}

    for pr_file in files:
        if pr_file.status is not ChangeKind.ADDED or not pr_file.path.endswith("/Cargo.toml"):
            continue
        rel_dir = normalize_rel(pr_file.path[: -len("/Cargo.toml")])
        if rel_dir in workspace.nodes:
            continue
        if not matches_workspace_member(
            rel_dir, workspace.member_patterns, workspace.exclude_patterns
        ):
            continue
        doc: dict[str, Any] | None = None
        if pr_file.patch is not None:
            added_text = extract_patch_added_lines(pr_file.patch)
            name, doc = parse_crate_manifest(added_text, pr_file.path)
        else:
            # GitHub REST omits `patch` on oversized diffs; directory name is the only metadata.
            name = rel_dir.rsplit("/", 1)[-1]
        added[rel_dir] = _AddedCrate(crate=Crate.for_rel_dir(rel_dir, name), doc=doc)

    all_dirs = set(workspace.nodes) | set(added)
    return {
        rel_dir: CrateNode(
            crate=entry.crate,
            deps=(
                resolve_normal_deps(
                    rel_dir, entry.doc, all_dirs, workspace.workspace_dep_dirs
                )
                if entry.doc is not None
                else frozenset()
            ),
        )
        for rel_dir, entry in added.items()
    }


def _aggregate_status(statuses: list[ChangeKind]) -> ChangeKind:
    if not statuses:
        raise ReviewMapError("cannot aggregate status from an empty file list")
    if all(s is ChangeKind.ADDED for s in statuses):
        return ChangeKind.ADDED
    if all(s is ChangeKind.REMOVED for s in statuses):
        return ChangeKind.REMOVED
    return ChangeKind.MODIFIED


def _base_path_for_file(pr_file: PrFile) -> str | None:
    """Return the base-ref path for `pr_file`, or `None` when absent on base (`ADDED`)."""
    match pr_file.status:
        case ChangeKind.ADDED:
            return None
        case ChangeKind.RENAMED:
            if not pr_file.previous_path:
                raise ReviewMapError(f"renamed file missing previous_path: {pr_file.path!r}")
            return pr_file.previous_path
        case ChangeKind.MODIFIED | ChangeKind.REMOVED:
            return pr_file.path


def _bucket_files_by_crate(
    files: list[PrFile], crate_dirs: Iterable[str]
) -> tuple[dict[str, list[PrFile]], list[OutsideFile]]:
    sorted_dirs = tuple(sorted(crate_dirs, key=len, reverse=True))
    files_by_crate: dict[str, list[PrFile]] = {}
    outside_files: list[OutsideFile] = []
    for pr_file in files:
        crate_dir = next(
            (d for d in sorted_dirs if pr_file.path == d or pr_file.path.startswith(d + "/")),
            None,
        )
        if crate_dir is None:
            outside_files.append(
                OutsideFile(
                    path=pr_file.path,
                    status=pr_file.status,
                    additions=pr_file.additions,
                    deletions=pr_file.deletions,
                )
            )
        else:
            files_by_crate.setdefault(crate_dir, []).append(pr_file)
    outside_files.sort(key=lambda f: f.path)
    return files_by_crate, outside_files


def _zoom_for(touched_count: int) -> ZoomLevel:
    if touched_count == 0:
        return ZoomLevel.EMPTY
    if touched_count <= AUTO_ZOOM_MAX_CRATES:
        return ZoomLevel.MODULE
    return ZoomLevel.CRATE


def _compute_impacted(
    nodes: dict[str, CrateNode],
    touched_dirs: set[str],
) -> tuple[ImpactedCrate, ...]:
    impacted: list[ImpactedCrate] = []
    for rel_dir, node in nodes.items():
        if rel_dir in touched_dirs:
            continue
        hit = sorted(nodes[dep].crate.name for dep in node.deps if dep in touched_dirs)
        if hit:
            impacted.append(ImpactedCrate(crate=node.crate, touched_deps=tuple(hit)))
    impacted.sort(key=lambda ic: (-len(ic.touched_deps), ic.crate.name))
    return tuple(impacted)


def _group_totals(nodes: dict[str, CrateNode]) -> dict[str, int]:
    return dict(Counter(node.crate.group for node in nodes.values()))


def _read_base_rust_file(root: Path, rel_path: str) -> str | None:
    """Read a base-ref Rust source file safely under `root`.

    Raises `ReviewMapError` on path traversal escaping `root` or unexpected I/O
    errors. Returns `None` only for expected skips (file absent on base ref or
    larger than `MAX_SOURCE_BYTES`).
    """
    root_resolved = root.resolve()
    candidate = (root_resolved / rel_path).resolve()
    if not candidate.is_relative_to(root_resolved):
        raise ReviewMapError(f"path escapes workspace root: {rel_path!r}")
    if not candidate.is_file():
        return None
    try:
        if candidate.stat().st_size > MAX_SOURCE_BYTES:
            return None
        return candidate.read_text(encoding="utf-8", errors="replace")
    except OSError as err:
        raise ReviewMapError(f"failed to read base source {rel_path!r}: {err}") from err


def _build_touched_crate(
    crate: Crate,
    c_files: list[PrFile],
    *,
    root: Path | None,
) -> TouchedCrate:
    mod_buckets: dict[str, list[PrFile]] = {}
    manifest_status: ChangeKind | None = None
    manifest_path = f"{crate.rel_dir}/Cargo.toml"
    for pf in c_files:
        if pf.path == manifest_path:
            manifest_status = pf.status
        mod_name = classify_module_bucket(pf.path, crate.rel_dir).name
        mod_buckets.setdefault(mod_name, []).append(pf)

    built_modules = [
        TouchedModule(
            name=mod_name,
            status=_aggregate_status([f.status for f in m_files]),
            files=len(m_files),
            added_files=sum(1 for f in m_files if f.status is ChangeKind.ADDED),
            removed_files=sum(1 for f in m_files if f.status is ChangeKind.REMOVED),
            additions=sum(f.additions for f in m_files),
            deletions=sum(f.deletions for f in m_files),
        )
        for mod_name, m_files in mod_buckets.items()
    ]
    modules = tuple(sorted(built_modules, key=lambda m: (-(m.additions + m.deletions), m.name)))
    crate_status = (
        manifest_status
        if manifest_status in (ChangeKind.ADDED, ChangeKind.REMOVED)
        else _aggregate_status([f.status for f in c_files])
    )
    src_prefix = crate.rel_dir + "/src/"
    rust_inputs: list[RustFile] = []
    for pf in c_files:
        if not pf.path.startswith(src_prefix) or not pf.path.endswith(".rs"):
            continue
        base_path = _base_path_for_file(pf)
        base_text = (
            _read_base_rust_file(root, base_path)
            if root is not None and base_path is not None
            else None
        )
        rust_inputs.append(RustFile(pf.path, base_text, pf.patch))
    mod_edges = resolve_module_edges(crate.rel_dir, rust_inputs, set(mod_buckets))
    return TouchedCrate(
        crate=crate,
        status=crate_status,
        files=len(c_files),
        additions=sum(f.additions for f in c_files),
        deletions=sum(f.deletions for f in c_files),
        modules=modules,
        module_edges=mod_edges,
    )


def build_review_map(
    workspace: WorkspaceGraph,
    files: list[PrFile],
    *,
    root: Path | None = None,
) -> ReviewMap:
    """Project PR files onto the workspace crate graph and compute zoom + blast radius."""
    all_nodes: dict[str, CrateNode] = {**workspace.nodes, **_synthesize_added_nodes(workspace, files)}
    files_by_crate, outside_files = _bucket_files_by_crate(files, all_nodes)
    touched_dirs = set(files_by_crate)

    touched_crates = tuple(
        _build_touched_crate(all_nodes[rel_dir].crate, files_by_crate[rel_dir], root=root)
        for rel_dir in sorted(
            touched_dirs,
            key=lambda d: (layer_rank(all_nodes[d].crate.group), all_nodes[d].crate.name),
        )
    )
    crate_edges = tuple(
        sorted(
            (all_nodes[src].crate.name, all_nodes[dst].crate.name)
            for src in touched_dirs
            for dst in all_nodes[src].deps
            if dst in touched_dirs
        )
    )
    return ReviewMap(
        zoom=_zoom_for(len(touched_dirs)),
        touched_crates=touched_crates,
        crate_edges=crate_edges,
        impacted=_compute_impacted(all_nodes, touched_dirs),
        outside=tuple(outside_files),
        group_totals=_group_totals(all_nodes),
    )
