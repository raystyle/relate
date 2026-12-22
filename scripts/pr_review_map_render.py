"""Pure Mermaid and Markdown renderer for the PR review map.

Consumes the typed `ReviewMap` from `scripts/pr_review_map_model.py` (with
zero TOML, filesystem, or network dependencies) and emits one self-updating
GitHub PR comment body starting with `MARKER`. Returns `None` when no
workspace crate is touched (`ZoomLevel.EMPTY`) so the caller skips
commenting on docs/CI-only PRs.

Every external string (crate name, group, module, file path) passes
through strict Mermaid/Markdown escaping so untrusted PR paths cannot
break diagram syntax or inject Mermaid directives or HTML.
"""

from __future__ import annotations

import hashlib
import re
from typing import NamedTuple

from pr_review_map_model import (
    ChangeKind,
    ImpactedCrate,
    OutsideFile,
    ReviewMap,
    TouchedCrate,
    TouchedModule,
    ZoomLevel,
    layer_rank,
)

MARKER = "<!-- relate:review-map -->"
MAX_COMMENT_CHARS = 60_000
MAX_MODULE_CHIPS = 5
MAX_MODULES_PER_CRATE = 20
MAX_OUTSIDE_ROWS = 50
MAX_IMPACTED_ROWS = 60

_OMITTED_NOTE = "<sub>Diagram omitted: diff exceeds GitHub comment size limit.</sub>"


class StatusStyle(NamedTuple):
    """Single source of truth for status -> Mermaid class, badge text, and legend label."""

    mermaid_class: str
    short_badge: str
    legend_label: str
    class_def: str


class RenderedView(NamedTuple):
    """Typed output of a zoom-level diagram renderer."""

    label: str
    lines: list[str]
    legend: list[str]


class TableHeader(NamedTuple):
    """Named Markdown table header pair (column row + alignment divider row)."""

    columns: str
    divider: str


class DetailSection(NamedTuple):
    """One collapsible `<details>` table paired with its summary chip."""

    chip: str
    lines: list[str]


class CommentParts(NamedTuple):
    """Pre-rendered Markdown blocks assembled into one bounded PR comment."""

    header: str
    diagram: str
    legend: str
    sections: tuple[str, ...]
    footer: str | None


STATUS_STYLES: dict[ChangeKind, StatusStyle] = {
    ChangeKind.ADDED: StatusStyle(
        mermaid_class="add",
        short_badge="A",
        legend_label="Green: added",
        class_def="classDef add fill:#23863622,stroke:#238636,stroke-width:2px",
    ),
    ChangeKind.MODIFIED: StatusStyle(
        mermaid_class="mod",
        short_badge="M",
        legend_label="Amber: modified",
        class_def="classDef mod fill:#d2992222,stroke:#d29922,stroke-width:2px",
    ),
    ChangeKind.REMOVED: StatusStyle(
        mermaid_class="del",
        short_badge="D",
        legend_label="Red: removed",
        class_def="classDef del fill:#da363322,stroke:#da3633,stroke-width:2px",
    ),
    ChangeKind.RENAMED: StatusStyle(
        mermaid_class="mod",
        short_badge="R",
        legend_label="Amber: modified",
        class_def="classDef mod fill:#d2992222,stroke:#d29922,stroke-width:2px",
    ),
}

# Derived once from STATUS_STYLES so class definitions and legend never drift.
MERMAID_CLASS_DEFS: tuple[tuple[str, str], ...] = tuple(
    dict.fromkeys((s.mermaid_class, s.class_def) for s in STATUS_STYLES.values())
)
STATUS_LEGEND: tuple[str, ...] = tuple(
    dict.fromkeys(s.legend_label for s in STATUS_STYLES.values())
)

_SAFE_ID_RE = re.compile(r"[^A-Za-z0-9_]+")
_CTRL_RE = re.compile(r"[\x00-\x1f\x7f]+")


class _IdRegistry:
    """Deterministic, collision-free Mermaid node/subgraph ID generator."""

    def __init__(self) -> None:
        self._assigned: dict[tuple[str, str], str] = {}
        self._used: set[str] = set()

    def get(self, prefix: str, raw: str) -> str:
        key = (prefix, raw)
        if key in self._assigned:
            return self._assigned[key]
        slug = _SAFE_ID_RE.sub("_", raw.replace("::", "__")).strip("_") or "item"
        candidate = f"{prefix}_{slug}"
        if candidate in self._used:
            digest = hashlib.sha256(f"{prefix}:{raw}".encode("utf-8")).hexdigest()[:6]
            candidate = f"{candidate}_{digest}"
        self._used.add(candidate)
        self._assigned[key] = candidate
        return candidate


_MERMAID_REPLACE = str.maketrans(
    {
        '"': "'",
        "`": "'",
        "<": "(",
        ">": ")",
        "[": "(",
        "]": ")",
        "{": "(",
        "}": ")",
        "|": "/",
        ";": ",",
        "#": "",
        "&": "+",
    }
)


def _strip_control(text: str) -> str:
    return _CTRL_RE.sub(" ", text).strip()


def escape_mermaid(text: str) -> str:
    """Escape arbitrary text for safe inclusion inside a Mermaid quoted label."""
    return _strip_control(text).replace("%%", " ").translate(_MERMAID_REPLACE)


def escape_md_cell(text: str) -> str:
    """Escape arbitrary text for safe inclusion inside a Markdown table cell."""
    cleaned = _strip_control(text)
    cleaned = cleaned.replace("\\", "\\\\").replace("|", "\\|").replace("`", "'")
    return cleaned.replace("<", "&lt;").replace(">", "&gt;")


def _plural(count: int, noun: str) -> str:
    return f"{count} {noun}" if count == 1 else f"{count} {noun}s"


def _format_crate_label(tc: TouchedCrate) -> str:
    name = escape_mermaid(tc.crate.name)
    stats = f"+{tc.additions} -{tc.deletions} · {_plural(tc.files, 'file')}"
    chips = [escape_mermaid(m.name) for m in tc.modules[:MAX_MODULE_CHIPS]]
    overflow = len(tc.modules) - len(chips)
    if overflow > 0:
        chips.append(f"+{overflow} more")
    if chips:
        return f"<b>{name}</b><br/>{stats}<br/>{' · '.join(chips)}"
    return f"<b>{name}</b><br/>{stats}"


def _format_module_label(mod: TouchedModule) -> str:
    name = escape_mermaid(mod.name)
    extras: list[str] = []
    if mod.added_files and mod.status is not ChangeKind.ADDED:
        extras.append(f"{mod.added_files} added")
    if mod.removed_files and mod.status is not ChangeKind.REMOVED:
        extras.append(f"{mod.removed_files} removed")
    suffix = f" ({', '.join(extras)})" if extras else ""
    stats = f"+{mod.additions} -{mod.deletions} · {_plural(mod.files, 'file')}{suffix}"
    return f"<b>{name}</b><br/>{stats}"


def _append_class_defs(lines: list[str], used_classes: set[str]) -> None:
    for cls, definition in MERMAID_CLASS_DEFS:
        if cls in used_classes:
            lines.append(f"  {definition}")


def _render_crate_view(review_map: ReviewMap) -> RenderedView:
    ids = _IdRegistry()
    lines = ["flowchart TB"]
    used_classes: set[str] = set()

    by_group: dict[str, list[TouchedCrate]] = {}
    for tc in review_map.touched_crates:
        by_group.setdefault(tc.crate.group, []).append(tc)

    crate_node_ids: dict[str, str] = {}
    for group in sorted(by_group, key=layer_rank):
        members = by_group[group]
        total = review_map.group_totals[group]
        sg_id = ids.get("g", group)
        sg_title = f"{escape_mermaid(group)} ({len(members)}/{total})"
        lines.append(f'  subgraph {sg_id}["{sg_title}"]')
        for tc in members:
            node_id = ids.get("c", tc.crate.name)
            crate_node_ids[tc.crate.name] = node_id
            style = STATUS_STYLES[tc.status]
            used_classes.add(style.mermaid_class)
            lines.append(f'    {node_id}["{_format_crate_label(tc)}"]:::{style.mermaid_class}')
        lines.append("  end")

    for src, dst in review_map.crate_edges:
        lines.append(f"  {crate_node_ids[src]} --> {crate_node_ids[dst]}")

    _append_class_defs(lines, used_classes)

    untouched_groups = sorted(
        ((g, n) for g, n in review_map.group_totals.items() if g not in by_group),
        key=lambda item: layer_rank(item[0]),
    )
    view_legend: list[str] = []
    if untouched_groups:
        hidden = ", ".join(f"`{escape_md_cell(g)}` ({n})" for g, n in untouched_groups)
        view_legend.append(f"Hidden untouched groups: {hidden}")
    return RenderedView(label="crate view", lines=lines, legend=view_legend)


def _render_module_view(review_map: ReviewMap) -> RenderedView:
    ids = _IdRegistry()
    lines = ["flowchart TB"]
    used_classes: set[str] = set()
    crate_sg_ids: dict[str, str] = {}
    mod_node_ids: dict[tuple[str, str], str] = {}

    for tc in review_map.touched_crates:
        sg_id = ids.get("sg", tc.crate.name)
        crate_sg_ids[tc.crate.name] = sg_id
        sg_title = (
            f"{escape_mermaid(tc.crate.group)} / {escape_mermaid(tc.crate.name)} "
            f"(+{tc.additions} -{tc.deletions} · {_plural(tc.files, 'file')})"
        )
        lines.append(f'  subgraph {sg_id}["{sg_title}"]')
        shown = tc.modules[:MAX_MODULES_PER_CRATE]
        for mod in shown:
            node_id = ids.get("m", f"{tc.crate.name}__{mod.name}")
            mod_node_ids[(tc.crate.rel_dir, mod.name)] = node_id
            style = STATUS_STYLES[mod.status]
            used_classes.add(style.mermaid_class)
            lines.append(f'    {node_id}["{_format_module_label(mod)}"]:::{style.mermaid_class}')
        overflow = tc.modules[MAX_MODULES_PER_CRATE:]
        if overflow:
            rest_id = ids.get("m", f"{tc.crate.name}__overflow")
            for mod in overflow:
                mod_node_ids[(tc.crate.rel_dir, mod.name)] = rest_id
            rest_files = sum(m.files for m in overflow)
            rest_add = sum(m.additions for m in overflow)
            rest_del = sum(m.deletions for m in overflow)
            mod_cls = STATUS_STYLES[ChangeKind.MODIFIED].mermaid_class
            used_classes.add(mod_cls)
            lines.append(
                f'    {rest_id}["<b>+{len(overflow)} more modules</b><br/>'
                f'+{rest_add} -{rest_del} · {_plural(rest_files, "file")}"]:::{mod_cls}'
            )
        lines.append("  end")

    for src_crate, dst_crate in review_map.crate_edges:
        lines.append(f"  {crate_sg_ids[src_crate]} --> {crate_sg_ids[dst_crate]}")

    rendered_mod_edges: set[tuple[str, str]] = set()
    for tc in review_map.touched_crates:
        for src_mod, dst_mod in tc.module_edges:
            src_id = mod_node_ids[(tc.crate.rel_dir, src_mod)]
            dst_id = mod_node_ids[(tc.crate.rel_dir, dst_mod)]
            if src_id != dst_id and (src_id, dst_id) not in rendered_mod_edges:
                rendered_mod_edges.add((src_id, dst_id))
                lines.append(f"  {src_id} -.-> {dst_id}")

    _append_class_defs(lines, used_classes)

    view_legend = ["Dashed arrow: `crate::`/`super::` import"] if rendered_mod_edges else []
    return RenderedView(label="module view (auto-zoom)", lines=lines, legend=view_legend)


def _details_table(
    summary: str,
    header: TableHeader,
    rows: list[str],
    *,
    limit: int,
    overflow_row: str,
) -> list[str]:
    lines = [
        "<details>",
        f"<summary>{summary}</summary>",
        "",
        header.columns,
        header.divider,
        *rows[:limit],
    ]
    if len(rows) > limit:
        lines.append(overflow_row)
    lines.extend(["", "</details>"])
    return lines


def _render_outside_section(outside: tuple[OutsideFile, ...]) -> DetailSection | None:
    if not outside:
        return None
    rows = [
        f"| `{STATUS_STYLES[item.status].short_badge}` | `{escape_md_cell(item.path)}` "
        f"| `+{item.additions} -{item.deletions}` |"
        for item in outside
    ]
    overflow = len(outside) - MAX_OUTSIDE_ROWS
    return DetailSection(
        chip=_plural(len(outside), "non-crate file"),
        lines=_details_table(
            f"Outside crate graph ({_plural(len(outside), 'file')})",
            TableHeader(columns="| Status | Path | Diff |", divider="| :---: | :--- | ---: |"),
            rows,
            limit=MAX_OUTSIDE_ROWS,
            overflow_row=f"| | *…and {_plural(overflow, 'more file')}* | |",
        ),
    )


def _render_impacted_section(impacted: tuple[ImpactedCrate, ...]) -> DetailSection | None:
    if not impacted:
        return None
    rows = [
        f"| `{escape_md_cell(item.crate.name)}` | `{escape_md_cell(item.crate.group)}` "
        f"| {len(item.touched_deps)} | "
        f"{', '.join(f'`{escape_md_cell(d)}`' for d in item.touched_deps)} |"
        for item in impacted
    ]
    overflow = len(impacted) - MAX_IMPACTED_ROWS
    return DetailSection(
        chip=_plural(len(impacted), "impacted crate"),
        lines=_details_table(
            f"Impacted untouched crates ({len(impacted)})",
            TableHeader(
                columns="| Crate | Group | Touched deps | Depends on |",
                divider="| :--- | :--- | ---: | :--- |",
            ),
            rows,
            limit=MAX_IMPACTED_ROWS,
            overflow_row=f"| *…and {_plural(overflow, 'more crate')}* | | | |",
        ),
    )


def _assemble_comment(parts: CommentParts, *, max_chars: int = MAX_COMMENT_CHARS) -> str:
    """Assemble `parts` within `max_chars` without breaking Mermaid fences."""
    sep = "\n\n"
    core = [parts.header, parts.diagram, parts.legend]
    tail = [parts.footer] if parts.footer is not None else []
    fixed = [*core, *tail]
    base_len = sum(len(b) for b in fixed) + len(sep) * (len(fixed) - 1) + 1

    if base_len > max_chars:
        blocks = [parts.header, _OMITTED_NOTE, *tail]
    else:
        kept: list[str] = []
        running = base_len
        for sec in parts.sections:
            added = len(sep) + len(sec)
            if running + added <= max_chars:
                kept.append(sec)
                running += added
        blocks = [*core, *kept, *tail]
    return sep.join(blocks) + "\n"


def render_review_map(
    review_map: ReviewMap,
    *,
    head_sha: str | None = None,
    max_chars: int = MAX_COMMENT_CHARS,
) -> str | None:
    """Render the full sticky PR comment markdown, or `None` when no crates are touched."""
    match review_map.zoom:
        case ZoomLevel.EMPTY:
            return None
        case ZoomLevel.MODULE:
            view = _render_module_view(review_map)
        case ZoomLevel.CRATE:
            view = _render_crate_view(review_map)

    crate_count = len(review_map.touched_crates)
    crate_files = sum(tc.files for tc in review_map.touched_crates)
    crate_adds = sum(tc.additions for tc in review_map.touched_crates)
    crate_dels = sum(tc.deletions for tc in review_map.touched_crates)

    sections = [
        sec
        for sec in (
            _render_outside_section(review_map.outside),
            _render_impacted_section(review_map.impacted),
        )
        if sec is not None
    ]

    summary_parts = [
        f"**{_plural(crate_count, 'crate')}** touched (`+{crate_adds} -{crate_dels}` · {_plural(crate_files, 'file')})",
        view.label,
        *(sec.chip for sec in sections),
    ]

    legend_bits = [*STATUS_LEGEND]
    if review_map.crate_edges:
        legend_bits.append("Solid arrow: Cargo dep")
    legend_bits.extend(view.legend)

    parts = CommentParts(
        header="\n".join([MARKER, "### PR Review Map", "", " · ".join(summary_parts)]),
        diagram="\n".join(["```mermaid", *view.lines, "```"]),
        legend="<sub>" + " · ".join(legend_bits) + "</sub>",
        sections=tuple("\n".join(sec.lines) for sec in sections),
        footer=f"<sub>Updated for `{escape_md_cell(head_sha[:12])}`</sub>" if head_sha else None,
    )
    return _assemble_comment(parts, max_chars=max_chars)
