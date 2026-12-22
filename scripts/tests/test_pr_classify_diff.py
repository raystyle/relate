"""Tests for pr_classify_diff.py — the diff layer: the cut.

The structural section cut (real header lines only — quoted markers in
hunk content never cut; paths and deletedness parse at cut time), the
deleted-file marker (header region only), and the budget (generated
drops first, per-file caps, stated omissions, hard cap). Loaded through
the module cache the family shares, so Section identity holds.
"""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "scripts"))

import pr_classify_diff as DIFF  # noqa: E402

ClassifyError = DIFF.ClassifyError
Section = DIFF.Section
split_sections = DIFF.split_sections


class SplitSectionsTests(unittest.TestCase):
    """Sections cut only at real header lines and parse at cut time — a
    quoted marker in hunk content (this family's own fixtures are one)
    never cuts a section, and an unparseable header fails at the cut."""

    def test_marker_in_hunk_content_does_not_split(self):
        patch = (
            "diff --git a/src/a.rs b/src/a.rs\n"
            "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n"
            '+fixture = "diff --git a/fake.rs b/fake.rs"\n'
        )
        sections = split_sections(patch)
        self.assertEqual([s.path for s in sections], ["src/a.rs"])

    def test_two_real_headers_cut_two_sections(self):
        patch = (
            "diff --git a/src/a.rs b/src/a.rs\n@@ -1 +1 @@\n+x\n"
            "diff --git a/src/b.rs b/src/b.rs\n@@ -1 +1 @@\n+y\n"
        )
        sections = split_sections(patch)
        self.assertEqual([s.path for s in sections], ["src/a.rs", "src/b.rs"])

    def test_quoted_side_is_refused_not_misdecoded(self):
        """git C-quotes a side that needs it, and C-quoted text is never
        read as a path (adr_lib's recorded rule) — a typed refusal."""
        patch = 'diff --git "a/old.rs" "b/src/new rs.rs"\n@@ -1 +1 @@\n+x\n'
        with self.assertRaises(ClassifyError):
            split_sections(patch)

    def test_header_without_new_path_fails_loud_at_cut(self):
        with self.assertRaises(ClassifyError):
            split_sections("diff --git a/only.rs\n@@ -1 +1 @@\n")

    def test_content_before_any_header_fails_loud(self):
        with self.assertRaises(ClassifyError):
            split_sections("stray content before any header\n")


class DeletedMarkerTests(unittest.TestCase):
    """The deleted-file marker is structural: decided at cut time, header
    region only — content quoting the marker never counts."""

    def test_marker_in_header_marks_the_section_deleted(self):
        patch = (
            "diff --git a/docs/adr/1.md b/docs/adr/1.md\n"
            "deleted file mode 100644\n"
        )
        sections = split_sections(patch)
        self.assertTrue(sections[0].deleted)

    def test_marker_in_hunk_content_is_not_deleted(self):
        patch = (
            "diff --git a/docs/adr/1.md b/docs/adr/1.md\n"
            "--- a/docs/adr/1.md\n+++ b/docs/adr/1.md\n@@ -1 +1 @@\n"
            '+if "deleted file mode" in section:\n'
        )
        sections = split_sections(patch)
        self.assertFalse(sections[0].deleted)

    def test_hunk_boundary_is_line_anchored(self):
        """A header-region line merely containing `@@` does not end the
        region — the boundary is a line start, like the chunk cut, so a
        marker after it still counts."""
        patch = (
            "diff --git a/x b/x\n"
            "index 12@@34..56@@78 100644\n"
            "deleted file mode 100644\n"
            "@@ -1 +0 @@\n"
        )
        sections = split_sections(patch)
        self.assertTrue(sections[0].deleted)
