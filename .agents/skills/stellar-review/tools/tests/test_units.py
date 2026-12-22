"""Unit-scanner pins: a Rust lifetime tick is not a string quote, and char
literals and other languages' strings still hide their braces."""

import unittest

import helpers  # noqa: F401  (puts tools/ on sys.path)
import units

LIFETIME_SRC = """fn a<'a>(x: &'a str) -> &'a str {
    x
}

fn b() {
    let c = 'x';
    let d = '{';
    let e = '\\'';
}

fn c(y: &'static str) -> usize {
    y.len()
}
"""


class UnitScannerQuotes(unittest.TestCase):
    def by_name(self, src):
        return {u["name"]: u for u in units.extract_units("x.rs", src)}

    def spans(self, src):
        return {name: (u["start"], u["end"]) for name, u in self.by_name(src).items()}

    def test_lifetime_signature_keeps_its_own_body_span(self):
        self.assertEqual(
            self.spans(LIFETIME_SRC), {"a": (1, 3), "b": (5, 9), "c": (11, 13)}
        )

    def test_edit_inside_a_lifetime_fn_changes_only_its_hash(self):
        before = {n: u["hash"] for n, u in self.by_name(LIFETIME_SRC).items()}
        edited = LIFETIME_SRC.replace("    x\n", "    &x[1..]\n")
        after = {n: u["hash"] for n, u in self.by_name(edited).items()}
        self.assertNotEqual(before["a"], after["a"])
        self.assertEqual(before["b"], after["b"])
        self.assertEqual(before["c"], after["c"])

    def test_a_char_literal_or_python_string_still_hides_its_brace(self):
        for lang, line in (("rust", "let d = '{';"), ("python", "x = '{'")):
            with self.subTest(lang=lang):
                self.assertNotIn("{", units.strip_strings_comments(line, lang, False)[0])


if __name__ == "__main__":
    unittest.main()
