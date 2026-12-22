#!/usr/bin/env python3
"""Tests for scripts/non_vortex_features.py."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import non_vortex_features as nvf  # noqa: E402


def pkg(name, **feats):
    return {"name": name, "features": feats}


class Features(unittest.TestCase):
    def test_lists_every_feature_but_default_and_vortex(self):
        meta = {
            "packages": [
                pkg(
                    "a",
                    default=["x"],
                    x=[],
                    vortex_store=[],
                    via_dep=["dep:vortex"],
                    via_feature=["b/vortex-store"],
                    ok=["x"],
                    chained=["via_dep"],
                    chained2=["chained"],
                ),
                pkg("relate-python", py=[]),
                pkg("b", rkyv=[]),
            ]
        }
        self.assertEqual(nvf.features(meta), ["a/ok", "a/x", "b/rkyv"])

    def test_empty_workspace_is_empty(self):
        self.assertEqual(nvf.features({"packages": []}), [])


if __name__ == "__main__":
    unittest.main()
