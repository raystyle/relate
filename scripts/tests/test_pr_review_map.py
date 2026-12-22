#!/usr/bin/env python3
"""Unit and contract tests for scripts/pr_review_map*.py."""

from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
from collections.abc import Iterator
from pathlib import Path
from unittest import mock

_TESTS_DIR = Path(__file__).resolve().parent
_SCRIPTS_DIR = _TESTS_DIR.parent
_REPO_ROOT = _SCRIPTS_DIR.parent
sys.path.insert(0, str(_SCRIPTS_DIR))

import pr_review_map as cli  # noqa: E402
from pr_review_map_graph import build_review_map  # noqa: E402
from pr_review_map_model import (  # noqa: E402
    ChangeKind,
    PrFile,
    ReviewMapError,
    ZoomLevel,
)
from pr_review_map_render import (  # noqa: E402
    MARKER,
    MAX_COMMENT_CHARS,
    MAX_MODULES_PER_CRATE,
    escape_md_cell,
    escape_mermaid,
    render_review_map,
)
from pr_review_map_rust import (  # noqa: E402
    ModuleBucket,
    classify_module_bucket,
    extract_rust_use_targets,
)
from pr_review_map_workspace import load_workspace  # noqa: E402


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


@contextlib.contextmanager
def _synthetic_workspace() -> Iterator[Path]:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        _write(
            root / "Cargo.toml",
            """
[workspace]
members = ["relate/*", "surfaces/*", "testing/*"]
exclude = ["testing/excluded-tool"]

[workspace.dependencies]
core-pkg = { path = "relate/core-pkg" }
exec-pkg = { path = "relate/exec-pkg" }
api-pkg = { path = "relate/api-pkg" }
api-alias = { package = "api-pkg", path = "relate/api-pkg" }
cli-pkg = { path = "surfaces/cli-pkg" }
""",
        )
        _write(
            root / "relate/core-pkg/Cargo.toml",
            """
[package]
name = "core-pkg"
version = "0.1.0"
""",
        )
        _write(
            root / "relate/exec-pkg/Cargo.toml",
            """
[package]
name = "exec-pkg"
version = "0.1.0"

[dependencies]
core-pkg = { workspace = true }

[dev-dependencies]
cli-pkg = { workspace = true }
""",
        )
        _write(
            root / "relate/api-pkg/Cargo.toml",
            """
[package]
name = "api-pkg"
version = "0.1.0"

[dependencies]
core-pkg = { path = "../core-pkg" }
exec-pkg = { workspace = true }
""",
        )
        _write(
            root / "surfaces/cli-pkg/Cargo.toml",
            """
[package]
name = "cli-pkg"
version = "0.1.0"

[target.'cfg(unix)'.dependencies]
api-alias = { workspace = true }
""",
        )
        _write(
            root / "testing/bench-pkg/Cargo.toml",
            """
[package]
name = "bench-pkg"
version = "0.1.0"

[dependencies]
api-pkg = { workspace = true }
core-pkg = { workspace = true }
""",
        )
        # Excluded directory with a Cargo.toml — must never appear in workspace.
        _write(
            root / "testing/excluded-tool/Cargo.toml",
            """
[package]
name = "excluded-tool"
version = "0.1.0"
""",
        )
        yield root


class WorkspaceLoadTests(unittest.TestCase):
    def test_loads_normal_deps_and_excludes_dev_and_excluded_members(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)

            self.assertEqual(
                set(ws.nodes),
                {
                    "relate/core-pkg",
                    "relate/exec-pkg",
                    "relate/api-pkg",
                    "surfaces/cli-pkg",
                    "testing/bench-pkg",
                },
            )
            self.assertNotIn("testing/excluded-tool", ws.nodes)
            # dev-dependency exec-pkg -> cli-pkg is ignored; normal dep kept.
            self.assertEqual(ws.nodes["relate/exec-pkg"].deps, frozenset({"relate/core-pkg"}))
            self.assertEqual(
                ws.nodes["relate/api-pkg"].deps,
                frozenset({"relate/core-pkg", "relate/exec-pkg"}),
            )
            # Target-specific renamed package dep resolves to api-pkg.
            self.assertEqual(ws.nodes["surfaces/cli-pkg"].deps, frozenset({"relate/api-pkg"}))

    def test_missing_manifest_raises_typed_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaises(ReviewMapError):
                load_workspace(Path(tmp))

    def test_invalid_toml_raises_typed_error(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _write(root / "Cargo.toml", "[workspace\nbroken")
            with self.assertRaises(ReviewMapError):
                load_workspace(root)

    def test_malformed_dependency_tables_fail_closed(self) -> None:
        cases = (
            (
                "member_deps_not_table",
                "relate/core-pkg/Cargo.toml",
                'dependencies = "not-a-table"\n[package]\nname = "core-pkg"\n',
            ),
            (
                "workspace_deps_not_table",
                "Cargo.toml",
                '[workspace]\nmembers = ["relate/*"]\ndependencies = "bad"\n',
            ),
            (
                "workspace_dep_entry_not_str_or_table",
                "Cargo.toml",
                '[workspace]\nmembers = ["relate/*"]\n[workspace.dependencies]\nbad = 123\n',
            ),
            (
                "workspace_dep_self_inherit",
                "Cargo.toml",
                '[workspace]\nmembers = ["relate/*"]\n[workspace.dependencies]\nbad = { workspace = true }\n',
            ),
            (
                "member_dep_not_str_or_table",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = 123\n',
            ),
            (
                "member_dep_path_not_str",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = { path = 123 }\n',
            ),
            (
                "member_dep_workspace_not_bool",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = { workspace = "yes" }\n',
            ),
            (
                "member_dep_workspace_false",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = { workspace = false }\n',
            ),
            (
                "member_dep_workspace_and_path",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = { workspace = true, path = "../core-pkg" }\n',
            ),
            (
                "member_dep_workspace_and_version",
                "relate/exec-pkg/Cargo.toml",
                '[package]\nname = "exec-pkg"\n[dependencies]\ncore-pkg = { workspace = true, version = "0.1" }\n',
            ),
        )
        for case, rel_manifest, text in cases:
            with self.subTest(case=case), _synthetic_workspace() as root:
                _write(root / rel_manifest, text)
                with self.assertRaises(ReviewMapError):
                    load_workspace(root)

    def test_real_repo_workspace_loads(self) -> None:
        ws = load_workspace(_REPO_ROOT)
        self.assertIn("relate/relate-core", ws.nodes)
        self.assertIn("surfaces/relate-cli", ws.nodes)
        self.assertIn("relate/relate-core", ws.nodes["surfaces/relate-cli"].deps)


class ModuleClassifyAndUseTests(unittest.TestCase):
    def test_classify_module_depth_and_buckets(self) -> None:
        cases = [
            ("relate/x/Cargo.toml", ModuleBucket("Cargo.toml", ())),
            ("relate/x/src/lib.rs", ModuleBucket("lib", ())),
            ("relate/x/src/main.rs", ModuleBucket("main", ())),
            ("relate/x/src/error.rs", ModuleBucket("error", ("error",))),
            ("relate/x/src/error/kind.rs", ModuleBucket("error", ("error",))),
            (
                "relate/x/src/exec/procedure_rows/dijkstra.rs",
                ModuleBucket("exec::procedure_rows", ("exec", "procedure_rows")),
            ),
            (
                "relate/x/src/exec/procedure_rows/deep/leaf.rs",
                ModuleBucket("exec::procedure_rows", ("exec", "procedure_rows")),
            ),
            ("relate/x/tests/integration/a.rs", ModuleBucket("tests", ())),
            ("relate/x/benches/perf.rs", ModuleBucket("benches", ())),
            ("relate/x/examples/demo.rs", ModuleBucket("examples", ())),
        ]
        for path, expected in cases:
            self.assertEqual(classify_module_bucket(path, "relate/x"), expected, path)

    def test_extract_use_targets_handles_braces_super_and_ignores_comments_strings(self) -> None:
        src = """
        // use crate::commented_out::Thing;
        /* outer /* nested use crate::nested_comment::No; */ use crate::block_comment::No; */
        const S: &str = "use crate::in_string::No;";
        const R: &str = r#"use crate::in_raw::No;"#;
        use crate::alpha::beta::Foo as Bar;
        use crate::gamma::{
            delta::One,
            epsilon::{self, Two},
        };
        use super::sibling::Helper;
        use super::super::top::RootThing;
        """
        targets = extract_rust_use_targets(src, ("exec", "procedure_rows"))
        self.assertIn(("alpha", "beta", "Foo"), targets)
        self.assertIn(("gamma", "delta", "One"), targets)
        self.assertIn(("gamma", "epsilon"), targets)
        self.assertIn(("gamma", "epsilon", "Two"), targets)
        self.assertIn(("exec", "sibling", "Helper"), targets)
        self.assertIn(("top", "RootThing"), targets)
        for forbidden in ("commented_out", "nested_comment", "block_comment", "in_string", "in_raw"):
            self.assertFalse(any(t[0] == forbidden for t in targets), forbidden)

    def test_extract_use_targets_handles_unterminated_input_linearly(self) -> None:
        crafted = "use crate::foo::bar " * 20_000
        self.assertEqual(extract_rust_use_targets(crafted, ()), set())


class ReviewMapBuildAndRenderTests(unittest.TestCase):
    def test_docs_only_pr_is_empty_and_returns_none(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [PrFile("docs/adr/0999-test.md", ChangeKind.ADDED, 40, 0)]
            rmap = build_review_map(ws, files, root=root)
            self.assertIs(rmap.zoom, ZoomLevel.EMPTY)
            self.assertIsNone(render_review_map(rmap))

    def test_auto_zoom_single_crate_with_patch_and_base_edges(self) -> None:
        with _synthetic_workspace() as root:
            _write(
                root / "relate/exec-pkg/src/registry/mod.rs",
                "use crate::planner::Plan;\npub fn register() {}\n",
            )
            ws = load_workspace(root)
            files = [
                PrFile("relate/exec-pkg/src/registry/mod.rs", ChangeKind.MODIFIED, 5, 1),
                PrFile(
                    "relate/exec-pkg/src/planner/dijkstra.rs",
                    ChangeKind.ADDED,
                    120,
                    0,
                    patch="@@ -0,0 +1,2 @@\n+use crate::registry::register;\n+pub fn run() {}\n",
                ),
                PrFile("docs/note.md", ChangeKind.MODIFIED, 2, 1),
            ]
            rmap = build_review_map(ws, files, root=root)
            self.assertIs(rmap.zoom, ZoomLevel.MODULE)
            self.assertEqual(
                rmap.touched_crates[0].module_edges,
                (("planner", "registry"), ("registry", "planner")),
            )
            rendered = render_review_map(rmap, head_sha="abcdef1234567890")
            assert rendered is not None
            self.assertTrue(rendered.startswith(MARKER + "\n"))
            self.assertIn("module view (auto-zoom)", rendered)
            self.assertIn("-.->", rendered)
            self.assertIn("classDef add", rendered)
            self.assertIn("classDef mod", rendered)
            self.assertNotIn("classDef del", rendered)
            self.assertIn("Outside crate graph (1 file)", rendered)
            self.assertIn("Impacted untouched crates (1)", rendered)
            self.assertIn("`api-pkg`", rendered)
            self.assertIn("Updated for `abcdef123456`", rendered)

    def test_renamed_and_removed_rust_files_read_base_uses(self) -> None:
        with _synthetic_workspace() as root:
            _write(
                root / "relate/exec-pkg/src/old_mod/file.rs",
                "use crate::registry::Item;\n",
            )
            _write(
                root / "relate/exec-pkg/src/deleted_mod/gone.rs",
                "use crate::registry::Item;\n",
            )
            ws = load_workspace(root)
            files = [
                PrFile(
                    "relate/exec-pkg/src/new_mod/file.rs",
                    ChangeKind.RENAMED,
                    0,
                    0,
                    previous_path="relate/exec-pkg/src/old_mod/file.rs",
                ),
                PrFile("relate/exec-pkg/src/deleted_mod/gone.rs", ChangeKind.REMOVED, 0, 5),
                PrFile("relate/exec-pkg/src/registry/mod.rs", ChangeKind.MODIFIED, 2, 1),
            ]
            rmap = build_review_map(ws, files, root=root)
            self.assertEqual(
                rmap.touched_crates[0].module_edges,
                (("deleted_mod", "registry"), ("new_mod", "registry")),
            )

    def test_overflowed_module_routes_edges_to_aggregate_node(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            # First MAX_MODULES_PER_CRATE modules have large diffs; the last module
            # sits past the cap and imports `mod_00`, so its edge routes from overflow.
            files = [
                PrFile(
                    f"relate/exec-pkg/src/mod_{i:02d}/a.rs",
                    ChangeKind.ADDED,
                    100 - i,
                    0,
                )
                for i in range(MAX_MODULES_PER_CRATE)
            ]
            files.append(
                PrFile(
                    "relate/exec-pkg/src/overflow_mod/a.rs",
                    ChangeKind.ADDED,
                    1,
                    0,
                    patch="@@ -0,0 +1,1 @@\n+use crate::mod_00::Thing;\n",
                )
            )
            rmap = build_review_map(ws, files, root=root)
            rendered = render_review_map(rmap)
            assert rendered is not None
            self.assertIn("+1 more modules", rendered)
            self.assertIn("m_exec_pkg__overflow -.-> m_exec_pkg__mod_00", rendered)

    def test_base_path_traversal_fails_closed(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [
                PrFile(
                    "relate/exec-pkg/src/new_mod/file.rs",
                    ChangeKind.RENAMED,
                    0,
                    0,
                    previous_path="../../etc/passwd",
                ),
            ]
            with self.assertRaises(ReviewMapError):
                build_review_map(ws, files, root=root)

    def test_auto_zoom_two_crates_draws_subgraph_cargo_dep_edge(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [
                PrFile("relate/core-pkg/src/lib.rs", ChangeKind.MODIFIED, 4, 2),
                PrFile("relate/exec-pkg/src/lib.rs", ChangeKind.MODIFIED, 6, 1),
            ]
            rmap = build_review_map(ws, files, root=root)
            self.assertIs(rmap.zoom, ZoomLevel.MODULE)
            self.assertEqual(rmap.crate_edges, (("exec-pkg", "core-pkg"),))
            rendered = render_review_map(rmap)
            assert rendered is not None
            self.assertIn("sg_exec_pkg --> sg_core_pkg", rendered)

    def test_three_plus_crates_uses_crate_view_layer_order_and_impacted_rank(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [
                PrFile("relate/core-pkg/src/error.rs", ChangeKind.MODIFIED, 10, 2),
                PrFile("relate/api-pkg/src/lib.rs", ChangeKind.MODIFIED, 20, 5),
                PrFile("surfaces/cli-pkg/src/main.rs", ChangeKind.MODIFIED, 4, 1),
            ]
            rmap = build_review_map(ws, files, root=root)
            self.assertIs(rmap.zoom, ZoomLevel.CRATE)
            # Impacted: bench-pkg depends on 2 touched crates, exec-pkg depends on 1.
            self.assertEqual(
                [(ic.crate.name, ic.touched_deps) for ic in rmap.impacted],
                [
                    ("bench-pkg", ("api-pkg", "core-pkg")),
                    ("exec-pkg", ("core-pkg",)),
                ],
            )
            rendered = render_review_map(rmap)
            assert rendered is not None
            self.assertIn("crate view", rendered)
            self.assertLess(rendered.index("g_surfaces"), rendered.index("g_relate"))
            self.assertIn("Hidden untouched groups: `testing` (1)", rendered)
            self.assertIn("c_cli_pkg --> c_api_pkg", rendered)
            self.assertIn("c_api_pkg --> c_core_pkg", rendered)

    def test_synthesizes_brand_new_added_crate_and_deleted_crate(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            new_toml_patch = (
                "@@ -0,0 +1,6 @@\n"
                "+[package]\n"
                '+name = "new-pkg"\n'
                "+[dependencies]\n"
                "+core-pkg = { workspace = true }\n"
            )
            files = [
                PrFile("relate/new-pkg/Cargo.toml", ChangeKind.ADDED, 6, 0, patch=new_toml_patch),
                PrFile("relate/new-pkg/src/lib.rs", ChangeKind.ADDED, 30, 0),
                PrFile("relate/exec-pkg/Cargo.toml", ChangeKind.REMOVED, 0, 10),
                PrFile("relate/core-pkg/src/lib.rs", ChangeKind.MODIFIED, 2, 1),
            ]
            rmap = build_review_map(ws, files, root=root)
            statuses = {tc.crate.name: tc.status for tc in rmap.touched_crates}
            self.assertEqual(statuses["new-pkg"], ChangeKind.ADDED)
            self.assertEqual(statuses["exec-pkg"], ChangeKind.REMOVED)
            self.assertEqual(statuses["core-pkg"], ChangeKind.MODIFIED)
            self.assertIn(("new-pkg", "core-pkg"), rmap.crate_edges)
            rendered = render_review_map(rmap)
            assert rendered is not None
            self.assertIn(":::add", rendered)
            self.assertIn(":::del", rendered)
            self.assertIn(":::mod", rendered)

    def test_nested_fixture_cargo_toml_does_not_synthesize_fake_workspace_crate(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            fixture_toml = '@@ -0,0 +1,2 @@\n+[package]\n+name = "fixture-sample"\n'
            files = [
                PrFile(
                    "surfaces/cli-pkg/tests/fixtures/sample/Cargo.toml",
                    ChangeKind.ADDED,
                    2,
                    0,
                    patch=fixture_toml,
                ),
                PrFile(
                    "surfaces/cli-pkg/tests/fixtures/sample/src/lib.rs",
                    ChangeKind.ADDED,
                    10,
                    0,
                ),
            ]
            rmap = build_review_map(ws, files, root=root)
            self.assertEqual([tc.crate.name for tc in rmap.touched_crates], ["cli-pkg"])
            self.assertEqual(rmap.touched_crates[0].files, 2)

    def test_malformed_added_crate_manifest_fails_closed(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [
                PrFile(
                    "relate/broken-pkg/Cargo.toml",
                    ChangeKind.ADDED,
                    2,
                    0,
                    patch="@@ -0,0 +1,1 @@\n+[package\n",
                ),
            ]
            with self.assertRaises(ReviewMapError):
                build_review_map(ws, files, root=root)

    def test_escaping_blocks_mermaid_and_markdown_injection(self) -> None:
        evil = 'a"b<script>alert(1)</script>\n%%{init}%%;#[x]|`y`'
        esc = escape_mermaid(evil)
        for bad in ('"', "<", ">", "\n", ";", "#", "[", "]", "{", "}", "|", "`", "%%"):
            self.assertNotIn(bad, esc)
        cell = escape_md_cell("foo|bar\n<img src=x>`cmd`")
        self.assertNotIn("\n", cell)
        self.assertNotIn("<", cell)
        self.assertNotIn("`", cell)
        self.assertIn("\\|", cell)

    def test_huge_outside_list_is_capped_and_tight_budget_keeps_fences_balanced(self) -> None:
        with _synthetic_workspace() as root:
            ws = load_workspace(root)
            files = [PrFile("relate/core-pkg/src/lib.rs", ChangeKind.MODIFIED, 1, 0)]
            files.extend(
                PrFile(f"docs/file_{i:03d}.md", ChangeKind.ADDED, 10, 0) for i in range(120)
            )
            rmap = build_review_map(ws, files, root=root)
            rendered = render_review_map(rmap)
            assert rendered is not None
            self.assertLessEqual(len(rendered), MAX_COMMENT_CHARS)
            self.assertIn("and 70 more files", rendered)
            self.assertEqual(rendered.count("```"), 2)

            # Even under an extreme char cap, Mermaid fences are never left unbalanced.
            tight = render_review_map(rmap, max_chars=250)
            assert tight is not None
            self.assertEqual(tight.count("```") % 2, 0)
            self.assertIn("Diagram omitted", tight)


class CliAndTransportTests(unittest.TestCase):
    def test_validate_repo_rejects_traversal(self) -> None:
        self.assertEqual(cli.validate_repo("relatedb/relate"), "relatedb/relate")
        for bad in (
            "../evil",
            "owner/..",
            ".hidden/repo",
            "owner/repo/extra",
            "owner/repo\n",
            "no-slash",
            "a b/c",
            "",
        ):
            with self.subTest(repo=bad), self.assertRaises(ReviewMapError):
                cli.validate_repo(bad)

    def test_explicit_empty_repo_flag_fails_closed(self) -> None:
        stderr = io.StringIO()
        with (
            mock.patch.object(cli, "resolve_repo", return_value="relatedb/relate") as res_mock,
            mock.patch.object(sys, "stderr", stderr),
        ):
            rc = cli.main(["--pr", "1", "--repo", "", "--dry-run"])
        self.assertEqual(rc, 1)
        res_mock.assert_not_called()
        self.assertIn("invalid repository name", stderr.getvalue())

    def test_normalize_pr_files_multi_page_and_strict_types(self) -> None:
        pages = [
            [{"filename": "a.rs", "status": "added", "additions": 3, "deletions": 0}],
            [{"filename": "b.bin", "status": "modified", "additions": 0, "deletions": 0}],
        ]
        parsed = cli.normalize_pr_files(pages)
        self.assertEqual(len(parsed), 2)
        self.assertIs(parsed[0].status, ChangeKind.ADDED)
        self.assertIsNone(parsed[1].patch)

        # Bool must not pass as int; non-dict entry, unknown status, missing rename
        # source, and non-slurped flat list must fail closed.
        bad_payloads = (
            ("bool_additions", [[{"filename": "a.rs", "status": "added", "additions": True, "deletions": 0}]]),
            ("non_dict_entry", [["not-a-dict"]]),
            ("unknown_status", [[{"filename": "a.rs", "status": "bogus", "additions": 1, "deletions": 0}]]),
            ("missing_previous_filename", [[{"filename": "new.rs", "status": "renamed", "additions": 0, "deletions": 0}]]),
            ("unslurped_flat_list", [{"filename": "a.rs", "status": "added", "additions": 1, "deletions": 0}]),
        )
        for case, payload in bad_payloads:
            with self.subTest(case=case), self.assertRaises(ReviewMapError):
                cli.normalize_pr_files(payload)

    def test_find_bot_comment_id_is_author_filtered(self) -> None:
        pages = [
            [
                {"id": 10, "user": {"login": "attacker"}, "body": f"{MARKER}\nspoofed"},
                {"id": 15, "user": {"login": "github-actions[bot]"}, "body": None},
                {"id": 20, "user": {"login": "github-actions[bot]"}, "body": "other bot msg"},
                {"id": 30, "user": {"login": "github-actions[bot]"}, "body": f"{MARKER}\nreal"},
            ]
        ]
        self.assertEqual(cli.find_bot_comment_id(pages), 30)

    def test_upsert_comment_create_update_skip_delete(self) -> None:
        existing = [
            [
                {"id": 1, "user": {"login": "someone"}, "body": f"{MARKER}\nfake"},
                {"id": 42, "user": {"login": "github-actions[bot]"}, "body": f"{MARKER}\nold"},
            ]
        ]
        cases = (
            ("create", [[]], f"{MARKER}\nhi", "created", ("POST", "repos/o/r/issues/7/comments")),
            ("update", existing, f"{MARKER}\nnew", "updated", ("PATCH", "repos/o/r/issues/comments/42")),
            ("skip", [[]], None, "skipped", None),
            ("delete", existing, None, "deleted", ("DELETE", "repos/o/r/issues/comments/42")),
        )
        for case, payload, body, expected_action, expected_tokens in cases:
            with (
                self.subTest(case=case),
                mock.patch.object(cli, "gh_json", return_value=payload),
                mock.patch.object(cli, "run_gh", return_value="") as run_mock,
            ):
                self.assertEqual(cli.upsert_comment("o/r", 7, body), expected_action)
                if expected_tokens is None:
                    run_mock.assert_not_called()
                else:
                    args = run_mock.call_args.args[0]
                    self.assertEqual(args[0], "gh")
                    for token in expected_tokens:
                        self.assertIn(token, args)


class FileStatusVocabularyTests(unittest.TestCase):
    def test_the_review_map_decodes_exactly_the_shared_status_vocabulary(self) -> None:
        # One vocabulary (scripts/lib/gh.py FILE_STATUSES): the classifier
        # refuses outside it, and the review map's table must cover it.
        from lib.gh import FILE_STATUSES

        self.assertEqual(set(cli.GITHUB_FILE_STATUS), set(FILE_STATUSES))


if __name__ == "__main__":
    unittest.main()
