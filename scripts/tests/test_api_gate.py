"""Tests for scripts/api_gate.py (ADR-0960): the approval-label policy and
the published-crate selection.

Run directly: python3 scripts/tests/test_api_gate.py
"""

from __future__ import annotations

import json
import unittest
from pathlib import Path

from script_loader import ROOT, load

gate = load("api_gate", ROOT / "scripts" / "api_gate.py")


class Approval(unittest.TestCase):
    L = gate.APPROVAL_LABEL

    HEAD = "2026-01-02T00:00:00Z"

    def ev(self, kind: str, login: str, typ: str = "User", at: str = "2026-01-03T00:00:00Z") -> dict:
        return {"event": kind, "label": {"name": self.L}, "actor": {"login": login, "type": typ}, "created_at": at}

    def perm(self, login: str) -> str:
        return {"boss": "admin", "rando": "read"}.get(login, "none")

    def ok(self, events: list[dict]) -> bool:
        return gate.approved(events, pr_author="author", label=self.L, permission_of=self.perm, head_pushed_at=self.HEAD)

    def test_maintainer_label_approves(self):
        self.assertTrue(self.ok([self.ev("labeled", "boss")]))

    def test_no_label_does_not(self):
        self.assertFalse(self.ok([]))

    def test_self_applied_label_never_counts(self):
        def admin(_login: str) -> str:
            return "admin"

        self.assertFalse(gate.approved([self.ev("labeled", "author")], pr_author="author", label=self.L, permission_of=admin, head_pushed_at=self.HEAD))

    def test_non_maintainer_and_bot_do_not_count(self):
        self.assertFalse(self.ok([self.ev("labeled", "rando")]))
        self.assertFalse(self.ok([self.ev("labeled", "boss", "Bot")]))

    def test_removal_supersedes(self):
        self.assertFalse(self.ok([self.ev("labeled", "boss"), self.ev("unlabeled", "boss")]))

    def test_approval_older_than_the_head_commit_is_revoked(self):
        self.assertFalse(self.ok([self.ev("labeled", "boss", at="2026-01-01T00:00:00Z")]))

    def test_actor_without_a_login_never_counts(self):
        ev = self.ev("labeled", "boss")
        ev["actor"] = {"type": "User"}
        self.assertFalse(self.ok([ev]))

    def test_other_labels_are_ignored(self):
        other = {"event": "labeled", "label": {"name": "x"}, "actor": {"login": "boss", "type": "User"}}
        self.assertFalse(self.ok([other]))


def tree(files, renames=None):
    return gate.BaseTree(ref="base", paths=frozenset(files), renames=renames or {}, read=lambda rel: files[rel])


def crate(publish=""):
    return f'[package]\nname = "x"\n{publish}'


class Packages(unittest.TestCase):
    @staticmethod
    def meta(dirs):
        def pkg(name, d):
            return {"name": name, "version": "1.0.0", "id": name, "source": None, "publish": None,
                    "manifest_path": f"/r/{d}/Cargo.toml", "dependencies": [], "targets": [], "features": {}}

        pkgs = [pkg(n, d) for n, d in dirs.items()]
        return json.dumps({"version": 1, "packages": pkgs, "workspace_members": [p["id"] for p in pkgs],
                           "resolve": None, "target_directory": "/r/target", "workspace_root": "/r"})

    def test_the_base_decides_what_is_published(self):
        files = {
            "Cargo.toml": "[workspace]\n",
            "a/Cargo.toml": crate(),
            "c/Cargo.toml": crate("publish = false\n"),
            "d/Cargo.toml": crate('publish = ["alt"]\n'),
        }
        meta = self.meta({"pub": "a", "new": "b", "priv": "c", "other": "d"})
        self.assertEqual(gate.packages_at_base(meta, tree(files), Path("/r")), ["pub"])

    def test_a_head_that_unpublishes_or_moves_a_crate_keeps_it_in_scope(self):
        # HEAD says nothing about publish here (the metadata is the head's); the
        # base declared a published crate that has since moved from old/ to moved/.
        files = {"Cargo.toml": "[workspace]\n", "old/Cargo.toml": crate()}
        meta = self.meta({"mover": "moved"})
        got = gate.packages_at_base(meta, tree(files, {"moved/Cargo.toml": "old/Cargo.toml"}), Path("/r"))
        self.assertEqual(got, ["mover"])

    def test_workspace_inherited_publish(self):
        files = {
            "Cargo.toml": "[workspace.package]\npublish = false\n",
            "a/Cargo.toml": crate("publish.workspace = true\n"),
        }
        self.assertEqual(gate.packages_at_base(self.meta({"a": "a"}), tree(files), Path("/r")), [])
        files["Cargo.toml"] = "[workspace]\n"
        self.assertEqual(gate.packages_at_base(self.meta({"a": "a"}), tree(files), Path("/r")), ["a"])

    def test_an_unknown_publish_shape_is_refused(self):
        files = {"Cargo.toml": "[workspace]\n", "a/Cargo.toml": crate('publish = "yes"\n')}
        with self.assertRaises(gate.ApiGateError):
            gate.packages_at_base(self.meta({"a": "a"}), tree(files), Path("/r"))


class HeadReachedPr(unittest.TestCase):
    @staticmethod
    def suite(at, prs):
        return {"created_at": at, "pull_requests": [{"number": n} for n in prs]}

    def test_only_suites_attached_to_this_pr_count(self):
        # A staged copy of the commit has an old suite on another branch (no PR).
        suites = [self.suite("2026-01-01T00:00:00Z", []), self.suite("2026-01-01T00:00:01Z", [99]),
                  self.suite("2026-01-03T00:00:00Z", [7])]
        self.assertEqual(gate.head_reached_pr_at(suites, [], 7, "abc"), "2026-01-03T00:00:00Z")

    def test_a_later_force_push_moves_the_bar_forward(self):
        suites = [self.suite("2026-01-03T00:00:00Z", [7])]
        events = [{"event": "head_ref_force_pushed", "created_at": "2026-01-04T00:00:00Z"}]
        self.assertEqual(gate.head_reached_pr_at(suites, events, 7, "abc"), "2026-01-04T00:00:00Z")

    def test_no_suite_for_this_pr_is_refused(self):
        with self.assertRaises(gate.ApiGateError):
            gate.head_reached_pr_at([self.suite("2026-01-01T00:00:00Z", [])], [], 7, "abc")


class Affected(unittest.TestCase):
    """The crates a change can affect: its owners plus their dependents."""

    @staticmethod
    def meta(edges):
        # edges: name -> [(dep, kind)]; each crate lives in <name>/.
        def pkg(name):
            deps = [{"name": d, "kind": k, "source": None, "req": "*", "features": [], "optional": False,
                     "uses_default_features": True, "target": None, "rename": None, "registry": None}
                    for d, k in edges[name]]
            return {"name": name, "version": "1.0.0", "id": name, "source": None, "publish": None,
                    "manifest_path": f"/r/{name}/Cargo.toml", "dependencies": deps, "targets": [], "features": {}}

        pkgs = [pkg(n) for n in edges]
        return json.dumps({"version": 1, "packages": pkgs, "workspace_members": [p["id"] for p in pkgs],
                           "resolve": None, "target_directory": "/r/target", "workspace_root": "/r"})

    def hit(self, paths):
        edges = {"core": [], "mid": [("core", None)], "top": [("mid", "build")], "tool": [("core", "dev")], "lone": []}
        return gate.affected_packages(self.meta(edges), paths, Path("/r"))

    def test_a_change_reaches_its_dependents_not_its_dependencies(self):
        self.assertEqual(self.hit(["mid/src/lib.rs"]), {"mid", "top"})

    def test_a_leaf_change_reaches_every_dependent_transitively(self):
        self.assertEqual(self.hit(["core/src/x.rs"]), {"core", "mid", "top"})

    def test_a_dev_edge_does_not_propagate(self):
        self.assertNotIn("tool", self.hit(["core/src/x.rs"]))

    def test_files_outside_every_crate_affect_nothing(self):
        self.assertEqual(self.hit(["docs/a.md", "scripts/x.py", "Cargo.lock"]), set())

    def test_a_sibling_directory_sharing_a_prefix_is_not_the_crate(self):
        self.assertEqual(self.hit(["core-extra/x.rs"]), set())

    def test_root_manifest_and_toolchain_affect_every_crate(self):
        everything = {"core", "mid", "top", "tool", "lone"}
        self.assertEqual(self.hit(["Cargo.toml"]), everything)
        self.assertEqual(self.hit(["rust-toolchain.toml"]), everything)


if __name__ == "__main__":
    unittest.main()
