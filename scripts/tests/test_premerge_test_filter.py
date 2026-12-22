"""scripts/premerge-test-filter.py: the merged tree's test selection."""

import subprocess
import tempfile
import unittest
from pathlib import Path

from script_loader import ROOT, load

filt = load("premerge_test_filter", ROOT / "scripts/premerge-test-filter.py")


def git(repo: Path, *args: str) -> str:
    out = subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
        check=True, capture_output=True, text=True,
    )
    return out.stdout.strip()


def write(repo: Path, rel: str, text: str = "x") -> None:
    path = repo / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)


class Selection(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self._tmp.name)
        git(self.repo, "init", "-q", "-b", "main")
        write(self.repo, "relate/relate/Cargo.toml", '[package]\nname = "relate"\n')
        write(self.repo, "surfaces/relate-formatter/Cargo.toml", '[package]\nname = "relate-formatter"\n')
        write(self.repo, "relate/relate/tests/integration/main.rs", "mod a;")
        write(self.repo, "relate/relate/tests/common/helper.rs")
        write(self.repo, "relate/relate/src/lib.rs")
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-qm", "base")
        self.mb = git(self.repo, "rev-parse", "HEAD")

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def commit(self, branch: str, files: dict[str, str]) -> str:
        git(self.repo, "checkout", "-q", "-B", branch, self.mb)
        for rel, text in files.items():
            write(self.repo, rel, text)
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-qm", branch)
        return git(self.repo, "rev-parse", "HEAD")

    def select(self, head: str, base: str, crates: bool = False) -> list[str]:
        git(self.repo, "checkout", "-q", "--detach", head)
        git(self.repo, "merge", "-q", "--no-edit", base)
        return filt.selected(self.repo, self.mb, head, base, crates)

    def test_a_test_file_main_changed_is_selected_for_the_pr_that_never_saw_it(self):
        head = self.commit("pr", {"relate/relate/src/lib.rs": "changed"})
        base = self.commit(
            "main2",
            {"surfaces/relate-formatter/src/tests/identifier_round_trip.rs": "t"},
        )
        got = self.select(head, base)
        self.assertEqual(
            got, ["(package(relate-formatter) & kind(lib) & test(~tests::identifier_round_trip::))"]
        )

    def test_an_integration_module_maps_to_its_binary_and_main_rs_and_helpers_do_not(self):
        head = self.commit(
            "pr",
            {
                "relate/relate/tests/integration/ddl.rs": "t",
                "relate/relate/tests/integration/main.rs": "mod a; mod ddl;",
                "relate/relate/tests/common/helper.rs": "changed",
                "relate/relate/tests/standalone.rs": "t",
            },
        )
        base = self.commit("main2", {"relate/relate/src/lib.rs": "other"})
        self.assertEqual(
            self.select(head, base),
            [
                "(package(relate) & binary(integration) & test(/^ddl::/))",
                "(package(relate) & binary(standalone))",
            ],
        )

    def test_crate_tests_are_added_only_on_request(self):
        head = self.commit("pr", {"relate/relate/src/lib.rs": "changed"})
        base = self.commit("main2", {"relate/relate/src/other.rs": "x"})
        self.assertEqual(self.select(head, base), [])
        self.assertEqual(self.select(head, base, crates=True), ["(package(relate) & kind(lib))"])

    def test_a_file_absent_from_the_merged_tree_is_dropped(self):
        self.assertIsNone(filt.filter_for(self.repo, "relate/relate/tests/gone.rs"))
        self.assertEqual(
            filt.filter_for(self.repo, "relate/relate/tests/integration/main.rs"), None
        )


if __name__ == "__main__":
    unittest.main()
