"""Tests for the pr_classify transport's large-PR path (REL8-2973).

`gh pr diff` refuses a PR of more than 300 files (HTTP 406); the changed
files and, past the cap, the patch come from the paginated list-files API.
No network: `gh` is replaced at the module's `run_gh`/`gh_json` seam.
"""

import json
import sys
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))

import pr_classify_diff as DIFF  # noqa: E402
import pr_classify_io as IO  # noqa: E402


def entry(i, status="modified", **extra):
    base = {
        "filename": f"src/f{i}.rs",
        "status": status,
        "additions": 1,
        "deletions": 1,
        "patch": "@@ -1 +1 @@\n-a\n+b",
    }
    base.update(extra)
    return base


class FakeGh:
    """Answers the three gh calls the transport makes."""

    def __init__(self, entries):
        self.entries = entries
        self.calls = []

    def gh_json(self, args, *, error, timeout=120):
        self.calls.append(args)
        if args[:3] == ["gh", "api", "--paginate"]:
            pages = [
                self.entries[i : i + 100] for i in range(0, len(self.entries), 100)
            ]
            return pages
        if args[:3] != ["gh", "pr", "view"]:
            raise AssertionError(f"unexpected gh read: {args}")
        return {
            "number": 7,
            "title": "t",
            "body": "b",
            "isDraft": False,
            "headRefOid": "abc",
        }

    def run_gh(self, args, *, error, timeout=120):
        self.calls.append(args)
        return "diff --git a/small.rs b/small.rs\n@@ -1 +1 @@\n-a\n+b\n"


class LargePrTests(unittest.TestCase):
    def patched(self, entries):
        fake = FakeGh(entries)
        with mock.patch.object(IO, "gh_json", fake.gh_json), mock.patch.object(
            IO, "run_gh", fake.run_gh
        ):
            entries = IO.fetch_changed_files("o/r", 7)
            pr = IO.fetch_pr("o/r", 7, entries)
            patch = IO.fetch_patch("o/r", pr, entries)
        return fake, pr, patch

    def test_over_the_cap_the_patch_comes_from_list_files_not_the_diff_endpoint(self):
        fake, pr, patch = self.patched([entry(i) for i in range(308)])
        self.assertEqual(len(pr.files), 308)
        self.assertFalse(any(c[:3] == ["gh", "pr", "diff"] for c in fake.calls))
        self.assertEqual(sum(c[:3] == ["gh", "api", "--paginate"] for c in fake.calls), 1)
        sections = DIFF.split_sections(patch)
        self.assertEqual(len(sections), 308)
        self.assertEqual(sections[307].path, "src/f307.rs")

    def test_at_the_cap_the_diff_endpoint_is_still_used(self):
        fake, pr, patch = self.patched([entry(i) for i in range(300)])
        self.assertEqual(len(pr.files), 300)
        self.assertTrue(any(c[:3] == ["gh", "pr", "diff"] for c in fake.calls))
        self.assertTrue(patch.startswith("diff --git a/small.rs"))

    def test_pages_beyond_the_first_are_flattened_into_files(self):
        _, pr, _ = self.patched([entry(i) for i in range(250)])
        self.assertEqual([f.path for f in pr.files][-1], "src/f249.rs")
        self.assertEqual(pr.files[0], IO.FileStat("src/f0.rs", 1, 1))

    def test_rebuilt_headers_carry_deleted_and_rename_structure(self):
        patch = IO.patch_from_files(
            [
                entry(1, "removed"),
                entry(2, "renamed", previous_filename="src/old.rs"),
                entry(3, "added"),
                entry(4, patch=None),
            ]
        )
        sections = DIFF.split_sections(patch)
        self.assertEqual(
            [(s.path, s.deleted) for s in sections],
            [
                ("src/f1.rs", True),
                ("src/f2.rs", False),
                ("src/f3.rs", False),
                ("src/f4.rs", False),
            ],
        )
        self.assertIn("rename from src/old.rs", sections[1].text)
        self.assertIn("--- /dev/null", sections[2].text)
        self.assertNotIn("@@", sections[3].text)

    def test_a_rename_without_its_previous_name_is_refused(self):
        with self.assertRaises(IO.ClassifyError):
            IO.patch_from_files([entry(1, "renamed")])

    def test_a_non_page_payload_is_a_typed_error(self):
        with mock.patch.object(IO, "gh_json", lambda *a, **k: {"x": 1}):
            with self.assertRaises(IO.ClassifyError):
                IO.fetch_changed_files("o/r", 7)

    def test_an_unknown_file_status_is_refused_at_the_edge(self):
        with self.assertRaises(IO.ClassifyError):
            IO.decode_changed_files([entry(1, "teleported")])

    def test_entries_decode_once_into_typed_records(self):
        (file,) = IO.decode_changed_files(
            [entry(1, "renamed", previous_filename="src/old.rs")]
        )
        self.assertEqual(
            file,
            DIFF.ChangedFile(
                "src/f1.rs", 1, 1, "renamed", "src/old.rs", "@@ -1 +1 @@\n-a\n+b"
            ),
        )

    def test_the_writer_round_trips_through_the_reader(self):
        files = IO.decode_changed_files([entry(1), entry(2, "added")])
        self.assertEqual(
            [s.path for s in DIFF.split_sections(DIFF.emit_patch(files))],
            ["src/f1.rs", "src/f2.rs"],
        )


if __name__ == "__main__":
    unittest.main()
