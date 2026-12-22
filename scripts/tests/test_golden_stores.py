#!/usr/bin/env python3
"""Direct tests for scripts/golden_stores.py, the golden-store producer.

No network and no released binary: release verification runs against a
throwaway Ed25519 key signed with the real ssh-keygen (the key the producer
pins is swapped for it), the SIGKILL driver runs against stub shell
"binaries", and the committed v1.7.0 set is held to its own recorded hashes.

Run: python3 scripts/tests/test_golden_stores.py
"""

from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import json
import tomllib
import unittest
from pathlib import Path
from unittest import mock

from script_loader import ROOT, load

golden = load("golden_stores", ROOT / "scripts" / "golden_stores.py")

ASSET = "relate-linux-amd64"


def ssh_keygen(*args: str, stdin: bytes | None = None) -> None:
    subprocess.run(["ssh-keygen", *args], input=stdin, check=True, capture_output=True)


SSH_KEYGEN = shutil.which("ssh-keygen") is not None
if not SSH_KEYGEN:
    print(
        "SKIPPING ReleaseVerification: ssh-keygen is not on PATH (the loadtest-smoke container has "
        "none). Run `python3 scripts/tests/test_golden_stores.py` where it is installed (a developer "
        "machine, the release-dryrun lane image) to exercise the signature check.",
        file=sys.stderr,
    )


@unittest.skipUnless(SSH_KEYGEN, "needs ssh-keygen on PATH")
class ReleaseVerification(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="golden-test-"))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.key = self.tmp / "key"
        ssh_keygen("-q", "-t", "ed25519", "-N", "", "-f", str(self.key))
        self.other = self.tmp / "other"
        ssh_keygen("-q", "-t", "ed25519", "-N", "", "-f", str(self.other))
        self.work = self.tmp / "work"
        self.work.mkdir()
        (self.work / ASSET).write_bytes(b"the binary")
        self.digest = golden.sha256_file(self.work / ASSET)

    def release(self, *, version="v9.9.9", digest=None, signer=None) -> None:
        sums = f"# relate-release-version: {version}\n{digest or self.digest}  {ASSET}\n"
        (self.work / "SHA256SUMS").write_text(sums)
        (self.work / "SHA256SUMS.sig").unlink(missing_ok=True)
        subprocess.run(
            ["ssh-keygen", "-Y", "sign", "-f", str(signer or self.key), "-n", "relate-release",
             str(self.work / "SHA256SUMS")], check=True, capture_output=True)

    def verify(self, version="v9.9.9") -> str:
        pub = Path(str(self.key) + ".pub")
        with mock.patch.object(golden, "SIGNING_KEY", pub):
            return golden.verify_release(self.work, version, ASSET)

    def test_a_signed_manifest_and_matching_binary_verify(self) -> None:
        self.release()
        self.assertEqual(self.verify(), self.digest)

    def test_a_binary_that_differs_from_the_signed_checksum_is_refused(self) -> None:
        self.release(digest="0" * 64)
        with self.assertRaisesRegex(golden.GoldenError, "does not match the signed manifest"):
            self.verify()

    def test_a_manifest_signed_by_another_key_is_refused(self) -> None:
        self.release(signer=self.other)
        with self.assertRaisesRegex(golden.GoldenError, "signature verification failed"):
            self.verify()

    def test_a_validly_signed_manifest_of_another_release_is_refused(self) -> None:
        self.release(version="v1.0.0")
        with self.assertRaisesRegex(golden.GoldenError, "replayed manifest"):
            self.verify("v9.9.9")

    def test_a_tampered_manifest_is_refused(self) -> None:
        self.release()
        sums = self.work / "SHA256SUMS"
        sums.write_text(sums.read_text() + "# tampered\n")
        with self.assertRaisesRegex(golden.GoldenError, "signature verification failed"):
            self.verify()


class Corpus(unittest.TestCase):
    def test_the_store_table_is_consistent(self) -> None:
        names = [s["name"] for s in golden.STORES]
        paths = [s["path"] for s in golden.STORES]
        self.assertEqual(len(names), len(set(names)))
        self.assertEqual(len(paths), len(set(paths)))
        for spec in golden.STORES:
            self.assertIn(spec["queries"], golden.QUERY_SETS)
            self.assertIn(spec["durability"], {"full", "everysecond", "snapshot"})
            self.assertEqual(spec["killed"], spec["name"].startswith(("tail-", "ontology-tail")))
            base, tail, _ = golden.statements_for(spec)
            self.assertTrue(tail, spec["name"])
            self.assertIsInstance(base, list)

    def test_every_durability_mode_has_a_killed_store(self) -> None:
        killed = {s["durability"] for s in golden.STORES if s["killed"]}
        self.assertEqual(killed, {"full", "everysecond", "snapshot"})

    def test_a_host_without_a_release_asset_is_refused(self) -> None:
        with mock.patch.object(golden.platform, "system", return_value="Plan9"):
            with self.assertRaisesRegex(golden.GoldenError, "no release CLI asset"):
                golden.host_asset()

    def test_the_rendered_record_is_toml_that_round_trips(self) -> None:
        spec = golden.STORES[0]
        entry = dict(spec=spec, files={"a/b": "00"}, answers={"persons": '{"x":1}\n{"x":2}'}, info="{}")
        text = golden.render("v9.9.9", "G9", "ab" * 32, ASSET, [entry])
        parsed = tomllib.loads(text)
        self.assertEqual(parsed["set"]["version"], "v9.9.9")
        self.assertEqual(parsed["stores"]["parquet"]["files"], {"a/b": "00"})
        self.assertEqual(parsed["stores"]["parquet"]["answers"]["persons"], '{"x":1}\n{"x":2}')


class ReportedVersion(unittest.TestCase):
    def test_the_exact_version_is_parsed(self) -> None:
        self.assertEqual(golden.parse_reported_version("Relate v1.7.0\nLicense: x"), "1.7.0")

    def test_a_longer_version_is_not_the_requested_one(self) -> None:
        self.assertNotEqual(golden.parse_reported_version("Relate v1.7.01"), "1.7.0")
        self.assertNotEqual(golden.parse_reported_version("Relate v11.7.0"), "1.7.0")

    def test_unrecognised_output_is_refused(self) -> None:
        with self.assertRaisesRegex(golden.GoldenError, "unrecognised"):
            golden.parse_reported_version("something 1.7.0")


class Publish(unittest.TestCase):
    def test_a_failed_publish_leaves_no_partial_set(self) -> None:
        tmp = Path(tempfile.mkdtemp(prefix="golden-test-"))
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        built = tmp / "built"
        built.mkdir()
        (built / "ok").write_text("x")
        stores = [dict(spec=dict(path="ok")), dict(spec=dict(path="missing"))]
        out = tmp / "out"
        with self.assertRaises(FileNotFoundError):
            golden.publish(out / "v9.9.9", built, stores, "record")
        self.assertEqual(list(out.iterdir()), [])

    def test_a_publish_lands_the_stores_and_the_record_together(self) -> None:
        tmp = Path(tempfile.mkdtemp(prefix="golden-test-"))
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        built = tmp / "built"
        built.mkdir()
        (built / "ok").write_text("x")
        golden.publish(tmp / "out" / "v9.9.9", built, [dict(spec=dict(path="ok"))], "record")
        self.assertEqual((tmp / "out" / "v9.9.9" / "GOLDEN.toml").read_text(), "record")
        self.assertTrue((tmp / "out" / "v9.9.9" / "ok").is_file())


class KillDriver(unittest.TestCase):
    def cli(self, script: str) -> "golden.Cli":
        tmp = Path(tempfile.mkdtemp(prefix="golden-test-"))
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        binary = tmp / "relate"
        binary.write_text(f"#!/bin/sh\n{script}\n")
        return golden.Cli(binary, tmp)

    def test_the_process_is_killed_once_the_marker_row_is_out(self) -> None:
        cli = self.cli(f"echo '{{\"m\":\"{golden.DONE_MARKER}\"}}'\nsleep 60")
        cli.run_then_kill(Path("unused"), ["CREATE ()"], durability="full")

    def test_a_process_that_exits_before_the_marker_is_refused(self) -> None:
        cli = self.cli("exit 0")
        with self.assertRaisesRegex(golden.GoldenError, "exited before its tail committed"):
            cli.run_then_kill(Path("unused"), ["CREATE ()"], durability="full")

    def test_the_cli_runs_without_the_callers_relate_variables(self) -> None:
        with mock.patch.dict(golden.os.environ, {"RELATE_PREVIEW": "ontology"}):
            cli = self.cli("true")
        self.assertNotIn("RELATE_PREVIEW", cli.env)
        self.assertEqual(cli.env["RELATE_TELEMETRY"], "0")


class CommittedSet(unittest.TestCase):
    def setUp(self) -> None:
        self.set_dir = ROOT / "testdata" / "stores" / "v1.7.0"

    def run_verify(self, path: Path) -> int:
        return golden.main(["verify", str(path)])

    def test_the_committed_set_matches_its_record(self) -> None:
        self.assertEqual(self.run_verify(self.set_dir), 0)

    def test_a_modified_file_fails_verification(self) -> None:
        tmp = Path(tempfile.mkdtemp(prefix="golden-test-"))
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        copy = tmp / "v1.7.0"
        shutil.copytree(self.set_dir, copy)
        manifest = copy / "parquet" / "manifest.json"
        manifest.write_text(manifest.read_text() + " ")
        with mock.patch("sys.stderr"):
            self.assertEqual(self.run_verify(copy), 1)

    def test_the_record_names_every_store_the_producer_builds(self) -> None:
        record = tomllib.loads((self.set_dir / "GOLDEN.toml").read_text())
        self.assertEqual(set(record["stores"]), {s["name"] for s in golden.STORES})
        self.assertEqual(record["set"]["generation"], golden.GENERATIONS["v1.7.0"])

    def test_a_set_is_never_regenerated_in_place(self) -> None:
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp, ignore_errors=True)
        (tmp / "v1.7.0").mkdir()
        with mock.patch("sys.stderr") as err:
            code = golden.main(["produce", "v1.7.0", "--out", str(tmp)])
        self.assertEqual(code, 1)
        self.assertIn("never regenerated in place", "".join(c.args[0] for c in err.write.call_args_list))

    def test_every_spec_of_every_set_has_a_statement_plan(self) -> None:
        for name, stores in golden.STORE_SETS.items():
            for spec in stores:
                with self.subTest(set=name, store=spec["name"]):
                    golden.statements_for(spec)
        with self.assertRaises(golden.GoldenError):
            golden.statements_for({"name": "x", "tail": "nonesuch", "killed": False})

    def test_every_extra_set_is_recorded_beside_the_default_and_carries_its_markers(self) -> None:
        markers = {"json-ontology": 5, "json-uuid": 6}
        for name, stores in golden.STORE_SETS.items():
            if name == "default":
                continue
            directory = self.set_dir.parent / f"{self.set_dir.name}-{name}"
            record = tomllib.loads((directory / "GOLDEN.toml").read_text())
            self.assertEqual(set(record["stores"]), {s["name"] for s in stores})
            self.assertEqual(record["set"]["generation"], golden.GENERATIONS[self.set_dir.name])
            for store in stores:
                graph = json.loads((directory / store["path"] / "graph.json").read_text())
                self.assertEqual(graph["value_encoding"], markers[store["name"]], store["name"])
            self.assertEqual(self.run_verify(directory), 0)


if __name__ == "__main__":
    unittest.main()
