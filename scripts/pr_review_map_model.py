"""Pure data model for the PR review map.

Leaf module with zero I/O, zero `tomllib`, and zero `gh` imports. Shared
downward by the workspace loader (`scripts/pr_review_map_workspace.py`),
the diff projector (`scripts/pr_review_map_graph.py`), the Mermaid/Markdown
renderer (`scripts/pr_review_map_render.py`), and the CLI entry point
(`scripts/pr_review_map.py`).
"""

from __future__ import annotations

from enum import Enum
from typing import NamedTuple

LAYER_ORDER: tuple[str, ...] = ("surfaces", "extensions", "relate", "testing")


class ReviewMapError(Exception):
    """Typed failure for workspace parsing, gh transport, or rendering."""


class ChangeKind(Enum):
    """Normalized per-file / per-node change status."""

    ADDED = "added"
    MODIFIED = "modified"
    REMOVED = "removed"
    RENAMED = "renamed"


class ZoomLevel(Enum):
    """Adaptive diagram granularity decided from touched crate count."""

    EMPTY = "empty"
    MODULE = "module"
    CRATE = "crate"


class PrFile(NamedTuple):
    """One changed file from the PR diff.

    `patch` is `None` when GitHub omits the diff (binary files or oversized
    diffs), distinct from an empty diff string `""`.
    """

    path: str
    status: ChangeKind
    additions: int
    deletions: int
    patch: str | None = None
    previous_path: str | None = None


class Crate(NamedTuple):
    """One Cargo workspace member."""

    name: str
    rel_dir: str
    group: str

    @classmethod
    def for_rel_dir(cls, rel_dir: str, name: str) -> Crate:
        """Build a `Crate` deriving its architectural group from the first path segment."""
        return cls(name=name, rel_dir=rel_dir, group=rel_dir.split("/", 1)[0])


class CrateNode(NamedTuple):
    """One workspace member paired with its resolved normal internal dependencies."""

    crate: Crate
    deps: frozenset[str]


class WorkspaceGraph(NamedTuple):
    """The workspace's crate inventory and normal internal dependency edges."""

    nodes: dict[str, CrateNode]
    member_patterns: tuple[str, ...]
    exclude_patterns: tuple[str, ...]
    workspace_dep_dirs: dict[str, str]


class TouchedModule(NamedTuple):
    """Aggregated diff stats for one module bucket inside a touched crate."""

    name: str
    status: ChangeKind
    files: int
    added_files: int
    removed_files: int
    additions: int
    deletions: int


class TouchedCrate(NamedTuple):
    """Aggregated diff stats for one touched workspace crate."""

    crate: Crate
    status: ChangeKind
    files: int
    additions: int
    deletions: int
    modules: tuple[TouchedModule, ...]
    module_edges: tuple[tuple[str, str], ...] = ()


class ImpactedCrate(NamedTuple):
    """An untouched workspace crate with at least one normal dep on a touched crate."""

    crate: Crate
    touched_deps: tuple[str, ...]


class OutsideFile(NamedTuple):
    """A changed file that sits outside every workspace crate."""

    path: str
    status: ChangeKind
    additions: int
    deletions: int


class ReviewMap(NamedTuple):
    """Complete architectural diff model ready for rendering."""

    zoom: ZoomLevel
    touched_crates: tuple[TouchedCrate, ...]
    crate_edges: tuple[tuple[str, str], ...]
    impacted: tuple[ImpactedCrate, ...]
    outside: tuple[OutsideFile, ...]
    group_totals: dict[str, int]


def layer_rank(group: str) -> tuple[int, str]:
    """Architectural top-down ordering: surfaces -> extensions -> relate -> testing."""
    try:
        idx = LAYER_ORDER.index(group)
    except ValueError:
        idx = len(LAYER_ORDER)
    return (idx, group)
