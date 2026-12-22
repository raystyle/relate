"""Tests for scripts/check_c_abi.py (ADR-0960).

The C ABI canaries mutate the real surfaces/relate-ffi/include/relate.h and
assert each seeded break is classified BREAKING, so the checker cannot go
quiet without this suite failing.

Run directly: python3 scripts/tests/test_check_c_abi.py
"""

from __future__ import annotations

import unittest
from unittest import mock

from script_loader import ROOT, load

abi = load("check_c_abi", ROOT / "scripts" / "check_c_abi.py")

REAL = (ROOT / abi.HEADER).read_text()

BASE = """
typedef struct h_s *h;
typedef enum st { A = 0, B = 1 } st;
typedef struct pt { int x; int y; } pt;
#define VER 3
st open(const char *uri, h *out);
void closeit(h db);
"""


def kinds(old: str, new: str) -> tuple[bool, bool]:
    breaking, additive = abi.classify(old, new)
    return bool(breaking), bool(additive)


class Classification(unittest.TestCase):
    def test_identical_is_clean(self):
        self.assertEqual(kinds(BASE, BASE), (False, False))

    def test_parameter_rename_is_not_a_change(self):
        self.assertEqual(kinds(BASE, BASE.replace("const char *uri", "const char *path")), (False, False))

    def test_new_function_enum_member_and_define_are_additive(self):
        new = BASE.replace("B = 1", "B = 1, C = 2") + "void extra(h db);\n#define NEWV 1\n"
        self.assertEqual(kinds(BASE, new), (False, True))

    def test_removed_function_is_breaking(self):
        self.assertEqual(kinds(BASE, BASE.replace("void closeit(h db);", ""))[0], True)

    def test_changed_parameter_type_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("const char *uri", "int uri"))[0])

    def test_changed_return_type_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("void closeit", "int closeit"))[0])

    def test_added_parameter_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("h db)", "h db, int flags)"))[0])

    def test_changed_enum_value_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("B = 1", "B = 7"))[0])

    def test_removed_enum_member_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("A = 0, ", ""))[0])

    def test_struct_field_change_and_append_are_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("int y;", "long y;"))[0])
        self.assertTrue(kinds(BASE, BASE.replace("int y;", "int y; int z;"))[0])

    def test_changed_define_is_breaking(self):
        self.assertTrue(kinds(BASE, BASE.replace("VER 3", "VER 4"))[0])

    def test_unnamed_and_multiword_parameters_compare_by_type(self):
        old = "void f(unsigned int, relate_status, const h);"
        self.assertEqual(kinds(old, old.replace("relate_status", "relate_status s")), (False, False))
        self.assertTrue(kinds(old, old.replace("unsigned int", "int"))[0])

    def test_conditional_compilation_and_duplicates_are_refused(self):
        with self.assertRaises(abi.ParseError):
            abi.parse(BASE + "#ifdef LEGACY\nvoid hidden(void);\n#endif\n")
        with self.assertRaises(abi.ParseError):
            abi.parse(BASE + "void closeit(h db);\n")

    def test_empty_base_is_all_additive(self):
        self.assertEqual(kinds("", BASE), (False, True))


class RealHeaderCanaries(unittest.TestCase):
    """Each seeded break of the shipped header must be caught."""

    def seeded(self, old: str, new: str) -> None:
        self.assertIn(old, REAL)
        self.assertTrue(kinds(REAL, REAL.replace(old, new, 1))[0], f"not caught: {old!r} -> {new!r}")

    def test_the_shipped_header_parses_and_is_self_clean(self):
        self.assertEqual(kinds(REAL, REAL), (False, False))
        self.assertGreater(len(abi.parse(REAL)), 80)

    def test_removed_function(self):
        self.seeded("void relate_free_string(char *s);", "")

    def test_changed_signature(self):
        self.seeded("relate_status relate_database_close(relate_database db);", "void relate_database_close(relate_database db);")

    def test_changed_enum_value(self):
        self.seeded("    RELATE_ERROR = 1\n", "    RELATE_ERROR = 2\n")

    def test_removed_enum_member(self):
        self.seeded("    RELATE_V_BYTES = 19\n", "    RELATE_V_BYTES_X = 19\n")

    def test_appended_function_is_additive(self):
        new = REAL.replace("#ifdef __cplusplus\n}", "void relate_canary(void);\n#ifdef __cplusplus\n}", 1)
        self.assertEqual(kinds(REAL, new), (False, True))


class Verdictless(unittest.TestCase):
    """A failure that is not a classification is exit 2, never the waivable 1."""

    def test_an_unexpected_error_is_exit_two(self):
        err = UnicodeDecodeError("utf-8", b"\xff", 0, 1, "bad")
        with mock.patch.object(abi, "read_base", side_effect=err):
            self.assertEqual(abi.main(["--base", "origin/main"]), 2)


if __name__ == "__main__":
    unittest.main()
