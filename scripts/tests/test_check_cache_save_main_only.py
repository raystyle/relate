#!/usr/bin/env python3
"""check_cache_save_main_only.py: each cache-step shape that saves from a pull
request is refused, each main-only shape passes."""
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import check_cache_save_main_only as guard  # noqa: E402

MAIN = "${{ github.ref == format('refs/heads/{0}', github.event.repository.default_branch) }}"
PR_ON = "on:\n  pull_request:\n"
PUSH_ON = "on:\n  schedule:\n    - cron: '0 3 * * *'\n"


def findings(text, on=PR_ON):
    with tempfile.TemporaryDirectory() as root:
        os.makedirs(os.path.join(root, ".github/workflows"))
        with open(os.path.join(root, ".github/workflows/w.yml"), "w") as f:
            f.write(on + "jobs:\n  j:\n    steps:\n" + text)
        return guard.findings(root)


class CacheSaveMainOnly(unittest.TestCase):
    def test_rust_cache_without_save_if_is_refused(self):
        out = findings("      - uses: Swatinem/rust-cache@abc # v2\n      - run: x\n")
        self.assertEqual(len(out), 1, out)

    def test_rust_cache_with_an_unrelated_save_if_is_refused(self):
        out = findings("      - uses: Swatinem/rust-cache@abc # v2\n        with:\n          save-if: ${{ steps.a.outputs.cache-hit != 'true' }}\n")
        self.assertEqual(len(out), 1, out)

    def test_rust_cache_with_a_default_branch_save_if_passes(self):
        text = f"      - uses: Swatinem/rust-cache@abc # v2\n        with:\n          save-if: {MAIN}\n          shared-key: k\n      - run: x\n"
        self.assertEqual(findings(text), [])

    def test_save_without_a_default_branch_condition_is_refused(self):
        out = findings("      - uses: actions/cache/save@abc # v6\n        with:\n          path: p\n          key: k\n")
        self.assertEqual(len(out), 1, out)

    def test_save_with_a_default_branch_condition_passes(self):
        text = f"      - if: github.ref == format('refs/heads/{{0}}', github.event.repository.default_branch)\n        uses: actions/cache/save@abc # v6\n        with:\n          path: p\n          key: k\n"
        self.assertEqual(findings(text), [])

    def test_combined_cache_in_a_pull_request_workflow_is_refused(self):
        out = findings("      - uses: actions/cache@abc # v6\n        with:\n          path: p\n          key: k\n")
        self.assertEqual(len(out), 1, out)

    def test_combined_cache_outside_a_pull_request_workflow_passes(self):
        text = "      - uses: actions/cache@abc # v6\n        with:\n          path: p\n          key: k\n"
        self.assertEqual(findings(text, on=PUSH_ON), [])

    def test_restore_alone_passes(self):
        text = "      - uses: actions/cache/restore@abc # v6\n        with:\n          path: p\n          key: k\n"
        self.assertEqual(findings(text), [])

    def test_the_repository_is_clean(self):
        root = os.path.join(os.path.dirname(__file__), "..", "..")
        self.assertEqual(guard.findings(os.path.abspath(root)), [])


if __name__ == "__main__":
    unittest.main()
