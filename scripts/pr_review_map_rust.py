"""Pure Rust module classification and intra-crate `use` static analysis.

Leaf module imported downward by `scripts/pr_review_map_graph.py`. Maps
crate-relative file paths into architectural module buckets (paired with
their Rust module-path segments), extracts added lines from unified diff
patches, strips Rust comments and string literals, and expands
`use crate::...` / `use super::...` statements to resolve intra-crate
module edges for auto-zoom diagrams.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from typing import NamedTuple

from pr_review_map_model import ReviewMapError

MAX_USE_BRACE_DEPTH = 8
MAX_SOURCE_BYTES = 2 * 1024 * 1024
MODULE_BUCKET_DEPTH = 2

# Match only the `use crate::` / `use super::` prefix; statement termination is
# scanned with linear `str.find(";")` so crafted inputs without `;` cannot backtrack.
_USE_PREFIX_RE = re.compile(r"\buse\s+((?:crate|super)\s*::)")


class ModuleBucket(NamedTuple):
    """Architectural module bucket paired with its crate-relative Rust path segments.

    Crate-root files (`src/lib.rs`, `src/main.rs`) and non-`src/` entries have
    empty `segments` (`()`), so `super::` resolution never has to re-derive
    root-ness by matching bucket name strings.
    """

    name: str
    segments: tuple[str, ...]


class RustFile(NamedTuple):
    """Pure in-memory input record for intra-crate `use` resolution."""

    path: str
    base_text: str | None
    patch: str | None


def classify_module_bucket(rel_path: str, crate_dir: str) -> ModuleBucket:
    """Map a crate-relative file path to its `ModuleBucket(name, segments)`.

    Under `src/`, groups by directory up to depth 2 so leaf files under a
    module directory collapse into that module (e.g. `src/error.rs` and
    `src/error/kind.rs` both map to `error`; `src/exec/morsel/scan.rs` maps
    to `exec::morsel`). Outside `src/`, groups by top-level entry (`tests`,
    `benches`, `examples`, `Cargo.toml`, etc.).
    """
    tail = rel_path.removeprefix(crate_dir + "/")
    if tail.startswith("src/"):
        parts = [p for p in tail.removeprefix("src/").split("/") if p]
        if not parts:
            raise ReviewMapError(f"expected file path under src/, got {rel_path!r}")
        if len(parts) == 1:
            stem = parts[0].removesuffix(".rs")
            segs = () if stem in ("lib", "main") else (stem,)
            return ModuleBucket(name=stem, segments=segs)
        segs = tuple(parts[:-1][:MODULE_BUCKET_DEPTH])
        return ModuleBucket(name="::".join(segs), segments=segs)
    return ModuleBucket(name=tail.split("/", 1)[0], segments=())


def extract_patch_added_lines(patch: str) -> str:
    """Return added lines from a unified diff patch with the leading `+` stripped."""
    capped = patch[:MAX_SOURCE_BYTES]
    return "\n".join(
        line[1:]
        for line in capped.splitlines()
        if line.startswith("+") and not line.startswith("+++ ")
    )


def _strip_rust_comments_and_strings(source: str) -> str:
    """Replace Rust comments and string literals with spaces so `use` scanning stays clean."""
    out: list[str] = []
    n = len(source)
    i = 0
    while i < n:
        ch = source[i]
        nxt = source[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            i += 2
            while i < n and source[i] != "\n":
                i += 1
            out.append(" ")
        elif ch == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if source[i] == "/" and i + 1 < n and source[i + 1] == "*":
                    depth += 1
                    i += 2
                elif source[i] == "*" and i + 1 < n and source[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(" ")
        elif ch == "r" and (nxt == '"' or nxt == "#"):
            hashes = 0
            j = i + 1
            while j < n and source[j] == "#":
                hashes += 1
                j += 1
            if j < n and source[j] == '"':
                end_marker = '"' + ("#" * hashes)
                end_pos = source.find(end_marker, j + 1)
                i = n if end_pos == -1 else end_pos + len(end_marker)
                out.append(" ")
            else:
                out.append(ch)
                i += 1
        elif ch == '"':
            i += 1
            while i < n:
                if source[i] == "\\":
                    i += 2
                elif source[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            out.append(" ")
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def _split_top_level_commas(text: str) -> list[str]:
    parts: list[str] = []
    depth = 0
    start = 0
    for idx, ch in enumerate(text):
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            parts.append(text[start:idx])
            start = idx + 1
    parts.append(text[start:])
    return [p.strip() for p in parts if p.strip()]


def _expand_use_tree(body: str, depth: int = 0) -> list[tuple[str, ...]]:
    """Expand a Rust `use` tree into relative segment tuples (empty tuple = `self`/`*`)."""
    body = body.strip()
    if depth > MAX_USE_BRACE_DEPTH or not body:
        return []
    brace_pos = body.find("{")
    if brace_pos == -1:
        clean = re.sub(r"\s+as\s+[A-Za-z0-9_]+$", "", body).strip()
        segs = [s.strip() for s in clean.split("::") if s.strip()]
        if segs and segs[-1] in ("self", "*"):
            segs = segs[:-1]
        return [tuple(segs)]

    head = body[:brace_pos].strip().rstrip(":")
    close_pos = body.rfind("}")
    if close_pos <= brace_pos:
        return []
    head_segs = tuple(s.strip() for s in head.split("::") if s.strip())
    inner = body[brace_pos + 1 : close_pos]
    results: list[tuple[str, ...]] = []
    for item in _split_top_level_commas(inner):
        for suffix in _expand_use_tree(item, depth + 1):
            combined = head_segs + suffix
            if combined:
                results.append(combined)
    return results


def extract_rust_use_targets(
    source: str, src_segments: tuple[str, ...]
) -> set[tuple[str, ...]]:
    """Extract crate-root module segment tuples imported via `use crate::` or `use super::`."""
    cleaned = _strip_rust_comments_and_strings(source[:MAX_SOURCE_BYTES])
    targets: set[tuple[str, ...]] = set()

    pos = 0
    while True:
        match = _USE_PREFIX_RE.search(cleaned, pos)
        if match is None:
            break
        semi = cleaned.find(";", match.end())
        if semi == -1:
            break
        stmt = cleaned[match.start(1) : semi]
        pos = semi + 1
        for path in _expand_use_tree(stmt):
            if not path:
                continue
            if path[0] == "crate":
                rest = path[1:]
                if rest:
                    targets.add(rest)
            elif path[0] == "super":
                ups = 0
                while ups < len(path) and path[ups] == "super":
                    ups += 1
                # A file in module `a::b` has `super` = `a`, `super::super` = crate root
                # (`[:-ups]` clamps to `()` when `ups >= len(src_segments)`).
                base = src_segments[:-ups]
                rest = base + path[ups:]
                if rest:
                    targets.add(rest)
    return targets


def resolve_module_edges(
    crate_dir: str,
    rust_files: Sequence[RustFile],
    touched_modules: set[str],
) -> tuple[tuple[str, str], ...]:
    """Infer intra-crate dashed edges between touched modules from `use crate::`/`super::`."""
    edges: set[tuple[str, str]] = set()
    src_prefix = crate_dir + "/src/"
    for rf in rust_files:
        if not rf.path.startswith(src_prefix) or not rf.path.endswith(".rs"):
            continue
        bucket = classify_module_bucket(rf.path, crate_dir)
        chunks: list[str] = []
        if rf.base_text:
            chunks.append(rf.base_text)
        if rf.patch is not None:
            added_text = extract_patch_added_lines(rf.patch)
            if added_text:
                chunks.append(added_text)
        if not chunks:
            continue
        combined = "\n".join(chunks)
        for target in extract_rust_use_targets(combined, bucket.segments):
            for width in range(MODULE_BUCKET_DEPTH, 0, -1):
                if len(target) >= width:
                    candidate = "::".join(target[:width])
                    if candidate in touched_modules:
                        if candidate != bucket.name:
                            edges.add((bucket.name, candidate))
                        break
    return tuple(sorted(edges))
