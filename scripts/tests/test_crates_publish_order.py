#!/usr/bin/env python3
"""Hermetic unit and CLI tests for scripts/crates_publish_order.py."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any

from child_env import child_env
from script_loader import ROOT, load

SCRIPT = ROOT / "scripts" / "crates_publish_order.py"
mod = load("crates_publish_order", SCRIPT)


def make_pkg(
    name: str,
    deps: list[dict[str, Any]] | None = None,
    *,
    publish: Any = None,
) -> dict[str, Any]:
    return {
        "id": f"path+file:///ws/{name}#{name}@1.0.0",
        "name": name,
        "dependencies": deps or [],
        "publish": publish,
    }


def without(mapping: Mapping[str, Any], key: str) -> dict[str, Any]:
    return {k: v for k, v in mapping.items() if k != key}


def dep(
    name: str,
    *,
    kind: Any = None,
    source: Any = None,
) -> dict[str, Any]:
    return {"name": name, "kind": kind, "source": source}


def metadata_doc(pkgs: list[dict[str, Any]], **envelope: Any) -> dict[str, Any]:
    doc: dict[str, Any] = {
        "version": 1,
        "packages": pkgs,
        "workspace_members": [p["id"] for p in pkgs],
    }
    doc.update(envelope)
    return doc


def make_meta_json(pkgs: list[dict[str, Any]], **envelope: Any) -> str:
    return json.dumps(metadata_doc(pkgs, **envelope))


def run_cli(
    *args: str,
    stdin: str | None = None,
    env_overrides: Mapping[str, str | None] | None = None,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *args],
        input=stdin,
        env=child_env(overrides=env_overrides),
        capture_output=True,
        text=True,
        check=False,
    )


def cargo_stub(tmp: str, name: str, body: str) -> Path:
    stub = Path(tmp) / name
    stub.write_text(f"#!/bin/sh\n{body}\n", encoding="utf-8")
    stub.chmod(0o755)
    return stub


class PublishOrderUnitTests(unittest.TestCase):
    def test_diamond_and_tie_breaking(self):
        raw = make_meta_json(
            [
                make_pkg("relate", [dep("relate-b"), dep("relate-a")]),
                make_pkg("relate-b", [dep("relate-core")]),
                make_pkg("relate-a", [dep("relate-core")]),
                make_pkg("relate-core", [dep("relate-model")]),
                make_pkg("relate-model"),
                make_pkg("relate-cli", [dep("relate")]),
            ]
        )
        self.assertEqual(
            mod.publish_order(mod.parse_metadata(raw)),
            ["relate-model", "relate-core", "relate-a", "relate-b", "relate"],
        )

    def test_non_workspace_member_entries_skipped_before_parsing(self):
        relate = make_pkg("relate")
        external = {"id": "registry+https://crates.io#serde@1.0.0"}
        raw = make_meta_json([relate, external], workspace_members=[relate["id"]])
        self.assertEqual(mod.publish_order(mod.parse_metadata(raw)), ["relate"])

    def test_build_deps_ordered_and_dev_deps_ignored(self):
        raw = make_meta_json(
            [
                make_pkg("relate", [dep("relate-leaf"), dep("relate-build", kind="build")]),
                make_pkg(
                    "relate-leaf",
                    [dep("relate", kind="dev"), dep("relate-test-support", kind="dev")],
                ),
                make_pkg("relate-build"),
                make_pkg("relate-test-support", publish=[]),
            ]
        )
        self.assertEqual(
            mod.publish_order(mod.parse_metadata(raw)),
            ["relate-build", "relate-leaf", "relate"],
        )

    def test_external_deps_ignored_and_non_workspace_path_dep_fails(self):
        raw = make_meta_json(
            [
                make_pkg(
                    "relate",
                    [
                        dep("serde", source="registry+https://github.com/rust-lang/crates.io-index"),
                        dep("relate-core"),
                    ],
                ),
                make_pkg("relate-core"),
            ]
        )
        self.assertEqual(
            mod.publish_order(mod.parse_metadata(raw)),
            ["relate-core", "relate"],
        )

        stray_path_dep = make_meta_json([make_pkg("relate", [dep("outside-crate")])])
        with self.assertRaisesRegex(ValueError, "not a workspace member"):
            mod.publish_order(mod.parse_metadata(stray_path_dep))

    def test_missing_root_fails(self):
        raw = make_meta_json([make_pkg("relate-core")])
        with self.assertRaisesRegex(ValueError, "not found"):
            mod.publish_order(mod.parse_metadata(raw))

    def test_cycle_and_self_cycle_fail(self):
        raw = make_meta_json(
            [
                make_pkg("relate", [dep("a")]),
                make_pkg("a", [dep("b")]),
                make_pkg("b", [dep("a")]),
            ]
        )
        with self.assertRaisesRegex(ValueError, "cycle"):
            mod.publish_order(mod.parse_metadata(raw))

        self_cycle = make_meta_json([make_pkg("relate", [dep("relate")])])
        with self.assertRaisesRegex(ValueError, "cycle"):
            mod.publish_order(mod.parse_metadata(self_cycle))

    def test_publish_policy_rejects_unpublishable(self):
        disabled = make_meta_json(
            [
                make_pkg("relate", [dep("relate-internal")]),
                make_pkg("relate-internal", publish=[]),
            ]
        )
        with self.assertRaisesRegex(ValueError, "not publishable"):
            mod.publish_order(mod.parse_metadata(disabled))

        other_reg = make_meta_json(
            [
                make_pkg("relate", [dep("relate-internal")]),
                make_pkg("relate-internal", publish=["private-registry"]),
            ]
        )
        with self.assertRaisesRegex(ValueError, "not publishable"):
            mod.publish_order(mod.parse_metadata(other_reg))

        explicit_crates_io = make_meta_json(
            [
                make_pkg("relate", [dep("relate-core")], publish=["crates-io"]),
                make_pkg("relate-core", publish=["crates-io"]),
            ]
        )
        self.assertEqual(
            mod.publish_order(mod.parse_metadata(explicit_crates_io)),
            ["relate-core", "relate"],
        )

    def test_malformed_metadata_fails_closed(self):
        cases: list[tuple[str, dict[str, Any], str]] = [
            ("wrong-version", metadata_doc([make_pkg("relate")], version=2), "format version"),
            ("bool-version", metadata_doc([make_pkg("relate")], version=True), "malformed 'version'"),
            (
                "missing-members",
                without(metadata_doc([make_pkg("relate")]), "workspace_members"),
                "missing 'workspace_members'",
            ),
            (
                "null-members",
                metadata_doc([make_pkg("relate")], workspace_members=None),
                "malformed 'workspace_members'",
            ),
            (
                "non-str-members",
                metadata_doc([make_pkg("relate")], workspace_members=[123]),
                "malformed 'workspace_members'",
            ),
            (
                "missing-deps",
                metadata_doc([without(make_pkg("relate"), "dependencies")]),
                "missing 'dependencies'",
            ),
            (
                "missing-publish",
                metadata_doc([without(make_pkg("relate"), "publish")]),
                "missing 'publish'",
            ),
            (
                "malformed-publish",
                metadata_doc([make_pkg("relate", publish="crates-io")]),
                "malformed 'publish'",
            ),
            (
                "unknown-kind",
                metadata_doc([make_pkg("relate", [dep("relate-core", kind="mystery")])]),
                "unknown kind",
            ),
            (
                "non-str-kind",
                metadata_doc([make_pkg("relate", [dep("relate-core", kind=[])])]),
                "malformed 'kind'",
            ),
            (
                "missing-dep-kind",
                metadata_doc([make_pkg("relate", [without(dep("relate-core"), "kind")])]),
                "missing 'kind'",
            ),
            (
                "missing-dep-source",
                metadata_doc([make_pkg("relate", [without(dep("relate-core"), "source")])]),
                "missing 'source'",
            ),
            (
                "non-str-source",
                metadata_doc([make_pkg("relate", [dep("relate-core", source=5)])]),
                "malformed 'source'",
            ),
            (
                "missing-dep-name",
                metadata_doc([make_pkg("relate", [without(dep("relate-core"), "name")])]),
                "missing 'name'",
            ),
        ]
        for label, doc, pattern in cases:
            with self.subTest(label), self.assertRaisesRegex(ValueError, pattern):
                mod.parse_metadata(json.dumps(doc))


class PublishOrderCliTests(unittest.TestCase):
    def test_cli_stdin_file_and_error_boundary(self):
        raw = make_meta_json([make_pkg("relate", [dep("relate-core")]), make_pkg("relate-core")])
        ok = run_cli("--metadata", "-", stdin=raw)
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertEqual(ok.stdout.splitlines(), ["relate-core", "relate"])

        bad = run_cli("--metadata", "-", stdin="{not json")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("error:", bad.stderr)

        with tempfile.TemporaryDirectory() as tmp:
            missing = run_cli("--metadata", str(Path(tmp) / "missing.json"))
            self.assertEqual(missing.returncode, 1)
            self.assertIn("error:", missing.stderr)

    def test_cli_invokes_cargo_env(self):
        raw = make_meta_json(
            [
                make_pkg("relate", [dep("relate-splitter"), dep("relate-core")]),
                make_pkg("relate-splitter", [dep("relate-core")]),
                make_pkg("relate-core"),
            ]
        )
        with tempfile.TemporaryDirectory() as tmp:
            payload = Path(tmp) / "meta.json"
            payload.write_text(raw, encoding="utf-8")
            stub = cargo_stub(tmp, "fake-cargo", f"cat '{payload}'")
            proc = run_cli(env_overrides={"CARGO": str(stub)})
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertEqual(
                proc.stdout.splitlines(),
                ["relate-core", "relate-splitter", "relate"],
            )

    def test_cli_cargo_failure_formats_stderr(self):
        cases = [
            ("with-stderr", "echo 'broken manifest' >&2\nexit 101", r"failed \(101\): broken manifest$"),
            ("empty-stderr", "exit 101", r"failed \(101\)$"),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            for label, body, pattern in cases:
                with self.subTest(label):
                    stub = cargo_stub(tmp, f"cargo-{label}", body)
                    proc = run_cli(env_overrides={"CARGO": str(stub)})
                    self.assertEqual(proc.returncode, 1)
                    self.assertRegex(proc.stderr.strip(), pattern)


class ManifestPublishPolicy(unittest.TestCase):
    def test_the_manifest_spellings(self):
        reg = "crates-io"
        pol = mod.manifest_publish_policy
        self.assertTrue(pol(None, "m").allows(reg))
        self.assertTrue(pol(True, "m").allows(reg))
        self.assertFalse(pol(False, "m").allows(reg))
        self.assertFalse(pol([], "m").allows(reg))
        self.assertFalse(pol(["alt"], "m").allows(reg))
        self.assertTrue(pol([reg], "m").allows(reg))

    def test_a_malformed_value_is_refused(self):
        with self.assertRaises(ValueError):
            mod.manifest_publish_policy("yes", "m")


if __name__ == "__main__":
    unittest.main()
