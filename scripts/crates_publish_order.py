#!/usr/bin/env python3
"""Compute deterministic topological crates.io publish order from cargo metadata."""

from __future__ import annotations

import argparse
import graphlib
import io
import json
import os
import subprocess
import sys
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import Any

DEFAULT_ROOT = "relate"
CRATES_IO_REGISTRY = "crates-io"
METADATA_FORMAT_VERSION = 1
PACKAGE_ENTRY_CTX = "package entry"


class DependencyKind(Enum):
    NORMAL = None
    BUILD = "build"
    DEV = "dev"


@dataclass(frozen=True)
class PublishPolicy:
    unrestricted: bool
    registries: tuple[str, ...] = ()

    def allows(self, registry: str) -> bool:
        return self.unrestricted or registry in self.registries


@dataclass(frozen=True)
class Dependency:
    name: str
    kind: DependencyKind
    source: str | None


@dataclass(frozen=True)
class Package:
    name: str
    publish: PublishPolicy
    dependencies: tuple[Dependency, ...]


def _as_dict(value: Any, ctx: str) -> dict[str, Any]:
    if not isinstance(value, dict):
        raise ValueError(f"{ctx} must be a JSON object")
    return value


def _required(raw: dict[str, Any], key: str, ctx: str) -> Any:
    if key not in raw:
        raise ValueError(f"{ctx} missing {key!r} field")
    return raw[key]


def _req_str(raw: dict[str, Any], key: str, ctx: str) -> str:
    value = _required(raw, key, ctx)
    if not isinstance(value, str):
        raise ValueError(f"{ctx} has malformed {key!r}")
    return value


def _req_int(raw: dict[str, Any], key: str, ctx: str) -> int:
    value = _required(raw, key, ctx)
    if type(value) is not int:
        raise ValueError(f"{ctx} has malformed {key!r}")
    return value


def _opt_str(raw: dict[str, Any], key: str, ctx: str) -> str | None:
    value = _required(raw, key, ctx)
    if value is not None and not isinstance(value, str):
        raise ValueError(f"{ctx} has malformed {key!r}")
    return value


def _req_list(raw: dict[str, Any], key: str, ctx: str) -> list[Any]:
    value = _required(raw, key, ctx)
    if not isinstance(value, list):
        raise ValueError(f"{ctx} has malformed {key!r}")
    return value


def _as_str_tuple(value: Any, key: str, ctx: str) -> tuple[str, ...]:
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        raise ValueError(f"{ctx} has malformed {key!r}")
    return tuple(value)


def _req_str_list(raw: dict[str, Any], key: str, ctx: str) -> tuple[str, ...]:
    return _as_str_tuple(_required(raw, key, ctx), key, ctx)


def _parse_publish_policy(raw: dict[str, Any], ctx: str) -> PublishPolicy:
    value = _required(raw, "publish", ctx)
    if value is None:
        return PublishPolicy(unrestricted=True)
    return PublishPolicy(unrestricted=False, registries=_as_str_tuple(value, "publish", ctx))


def manifest_publish_policy(value: Any, ctx: str) -> PublishPolicy:
    """The policy a `Cargo.toml` `publish` value declares (absent or true: any
    registry; false: none; a list: those registries). `cargo metadata` spells
    the same thing differently (`_parse_publish_policy`)."""
    if value is None or value is True:
        return PublishPolicy(unrestricted=True)
    if value is False:
        return PublishPolicy(unrestricted=False)
    return PublishPolicy(unrestricted=False, registries=_as_str_tuple(value, "publish", ctx))


def _parse_dependency(pkg_ctx: str, raw: Any) -> Dependency:
    ctx = f"{pkg_ctx} dependency"
    entry = _as_dict(raw, f"{ctx} entry")
    name = _req_str(entry, "name", ctx)
    raw_kind = _opt_str(entry, "kind", ctx)
    try:
        kind = DependencyKind(raw_kind)
    except ValueError as exc:
        raise ValueError(f"{ctx} has unknown kind {raw_kind!r}") from exc
    source = _opt_str(entry, "source", ctx)
    return Dependency(name=name, kind=kind, source=source)


def _parse_package(raw: dict[str, Any]) -> Package:
    name = _req_str(raw, "name", PACKAGE_ENTRY_CTX)
    ctx = f"package {name!r}"
    publish = _parse_publish_policy(raw, ctx)
    deps = tuple(_parse_dependency(ctx, dep) for dep in _req_list(raw, "dependencies", ctx))
    return Package(name=name, publish=publish, dependencies=deps)


def parse_metadata(raw_json: str) -> dict[str, Package]:
    data = _as_dict(json.loads(raw_json), "cargo metadata root")
    version = _req_int(data, "version", "cargo metadata")
    if version != METADATA_FORMAT_VERSION:
        raise ValueError(
            f"unsupported cargo metadata format version {version!r} (expected {METADATA_FORMAT_VERSION})"
        )
    raw_packages = _req_list(data, "packages", "cargo metadata")
    workspace_id_set = set(_req_str_list(data, "workspace_members", "cargo metadata"))

    by_name: dict[str, Package] = {}
    for raw_pkg in raw_packages:
        entry = _as_dict(raw_pkg, PACKAGE_ENTRY_CTX)
        if _req_str(entry, "id", PACKAGE_ENTRY_CTX) not in workspace_id_set:
            continue
        pkg = _parse_package(entry)
        if pkg.name in by_name:
            raise ValueError(f"duplicate workspace package {pkg.name!r}")
        by_name[pkg.name] = pkg
    return by_name


def _closure_graph(packages: dict[str, Package], root: str) -> dict[str, set[str]]:
    if root not in packages:
        raise ValueError(f"root package {root!r} not found in workspace metadata")
    deps_of: dict[str, set[str]] = {}
    stack = [root]
    while stack:
        current = stack.pop()
        if current in deps_of:
            continue
        direct: set[str] = set()
        for dep in packages[current].dependencies:
            if dep.kind is DependencyKind.DEV or dep.source is not None:
                continue
            if dep.name not in packages:
                raise ValueError(
                    f"package {current!r} depends on {dep.name!r}, which is not a workspace member"
                )
            direct.add(dep.name)
            stack.append(dep.name)
        deps_of[current] = direct
    return deps_of


def publish_order(packages: dict[str, Package], root: str = DEFAULT_ROOT) -> list[str]:
    graph = _closure_graph(packages, root)
    for name in sorted(graph):
        policy = packages[name].publish
        if not policy.allows(CRATES_IO_REGISTRY):
            raise ValueError(
                f"package {name!r} is not publishable to {CRATES_IO_REGISTRY} (publish={list(policy.registries)!r})"
            )
    sorter = graphlib.TopologicalSorter(graph)
    sorter.prepare()
    order: list[str] = []
    while sorter.is_active():
        ready = sorted(sorter.get_ready())
        order.extend(ready)
        sorter.done(*ready)
    return order


def read_cargo_metadata() -> str:
    cargo = os.environ.get("CARGO", "cargo")
    cmd = [
        cargo,
        "metadata",
        "--no-deps",
        "--format-version",
        str(METADATA_FORMAT_VERSION),
    ]
    proc = subprocess.run(cmd, check=False, capture_output=True, text=True)
    if proc.returncode != 0:
        stderr = proc.stderr.strip()
        msg = f"{' '.join(cmd)} failed ({proc.returncode})"
        raise ValueError(f"{msg}: {stderr}" if stderr else msg)
    return proc.stdout


def read_metadata(spec: str | None) -> str:
    if spec is None:
        return read_cargo_metadata()
    if spec == "-":
        return io.TextIOWrapper(sys.stdin.buffer, encoding="utf-8").read()
    return Path(spec).read_text(encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Print crates.io topological publish order for a workspace crate closure."
    )
    parser.add_argument(
        "--root", default=DEFAULT_ROOT, help="Root workspace crate name"
    )
    parser.add_argument(
        "--metadata",
        default=None,
        help="Path to cargo metadata JSON (or '-' for stdin); runs cargo metadata when omitted",
    )
    args = parser.parse_args(argv)
    try:
        raw_json = read_metadata(args.metadata)
        for crate in publish_order(parse_metadata(raw_json), root=args.root):
            print(crate)
    except (ValueError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
