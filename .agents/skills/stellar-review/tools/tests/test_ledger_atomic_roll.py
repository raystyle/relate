"""The ledger roll is all-or-nothing (REL8-3394): `apply_update` never
mutates the ledger it is handed, so a failure partway leaves the unit
hashes, findings and `last_head` anchor of the previous round intact, and
`save_ledger` replaces the file atomically so a crash mid-write cannot
leave a truncated ledger behind."""

import copy
import json
import os
import tempfile
import unittest
from unittest import mock

import helpers  # noqa: F401  (puts tools/ on sys.path)
import fileout
import ledger

FACTS = {
    "head": "a" * 40,
    "units": [{"id": "src/lib.rs::f", "path": "src/lib.rs", "hash": "h1",
               "signature_hash": "s1"}],
    "files": [],
}


class TestAtomicRoll(unittest.TestCase):
    def test_apply_update_leaves_the_input_ledger_untouched(self):
        led = ledger.empty_ledger()
        before = copy.deepcopy(led)
        out = ledger.apply_update(FACTS, led, {"findings": [], "resolutions": []}, [])
        self.assertEqual(led, before)
        self.assertEqual(out["rounds"], 1)
        self.assertEqual(out["last_head"], FACTS["head"])

    def test_a_failure_mid_roll_keeps_the_previous_anchor(self):
        led = ledger.empty_ledger()
        led["last_head"] = "b" * 40
        led["rounds"] = 3
        before = copy.deepcopy(led)
        with mock.patch.object(ledger, "_resolved_tail", side_effect=RuntimeError("boom")):
            with self.assertRaises(RuntimeError):
                ledger.apply_update(FACTS, led, {"findings": [], "resolutions": []}, [])
        self.assertEqual(led, before)
        self.assertEqual(led["last_head"], "b" * 40)

    def test_save_replaces_the_file_whole(self):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "ledger.json")
            ledger.save_ledger(ledger.empty_ledger(), path)
            with open(path) as fh:
                self.assertEqual(json.load(fh)["rounds"], 0)
            self.assertEqual(os.listdir(d), ["ledger.json"])

    def test_a_crash_mid_write_keeps_the_old_ledger(self):
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "ledger.json")
            old = ledger.empty_ledger()
            old["last_head"] = "c" * 40
            ledger.save_ledger(old, path)
            new = ledger.empty_ledger()
            with mock.patch.object(fileout.os, "replace", side_effect=OSError("disk full")):
                with self.assertRaises(OSError):
                    ledger.save_ledger(new, path)
            self.assertEqual(ledger.load_ledger(path)["last_head"], "c" * 40)
            self.assertEqual(os.listdir(d), ["ledger.json"])


if __name__ == "__main__":
    unittest.main()
