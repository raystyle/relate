"""Tests for scripts/overfit/: the scanner, detectors D1-D7, the catalogs,
the inventory verifier and the determinism of the pre-pass.

Fixtures are Rust snippets written into a scratch tree shaped like the
repository (relate/<crate>/src/...). No git, no network, no model."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OVERFIT = ROOT / "scripts" / "overfit"
sys.path.insert(0, str(OVERFIT))
sys.dont_write_bytecode = True

import catalogs  # noqa: E402
import detectors as d  # noqa: E402
import detectors_shape as ds  # noqa: E402
import miniyaml  # noqa: E402
import prepass  # noqa: E402
import rustscan  # noqa: E402
import verify  # noqa: E402
from script_loader import capture_stderr  # noqa: E402

# The shape ADR-1007 removed: a const key array, an enum variant whose
# named fields are those keys, and a field enum spelling them.
TRIPLE = '''
pub(crate) enum Payload {
    Triple {
        id: Arc<str>,
        amount: Value,
        ts: i64,
    },
    Other(Map),
}

enum TripleField { Amount, Id, Ts }

impl TripleField {
    const fn key(self) -> &'static str {
        match self {
            TripleField::Amount => "amount",
            TripleField::Id => "id",
            TripleField::Ts => "ts",
        }
    }
}

pub(crate) const TRIPLE_KEYS: [&str; 3] = [
    TripleField::Amount.key(),
    TripleField::Id.key(),
    TripleField::Ts.key(),
];
'''


def sc(src: str) -> rustscan.Scan:
    return rustscan.scan(src)


def syms(hits, scan_):
    return [(rustscan.enclosing(scan_, h.off), h.kind) for h in hits]


class ScannerTests(unittest.TestCase):
    def test_comments_and_strings_are_blanked_with_offsets_kept(self):
        src = 'fn a() { let s = "x // y"; /* c */ let c = \'q\'; } // tail\n'
        m, strings = rustscan.mask(src)
        self.assertEqual(len(m), len(src))
        self.assertNotIn("tail", m)
        self.assertNotIn("x //", m)
        self.assertEqual([s for _, s in strings], ["x // y"])

    def test_raw_strings_and_lifetimes(self):
        m, strings = rustscan.mask("fn f<'a>(x: &'a str) { let r = r#\"a\"b\"#; }")
        self.assertEqual([s for _, s in strings], ['a"b'])
        self.assertIn("'a", m)

    def test_symbols_name_the_enclosing_item(self):
        s = sc("struct S;\nimpl S {\n    fn go(&self) { let x = 1; }\n}\nconst N: u32 = 7;\n")
        names = {it.symbol for it in s.items}
        self.assertIn("S::go", names)
        self.assertIn("N", names)

    def test_enum_variants_are_items_with_fields(self):
        s = sc(TRIPLE)
        by = {it.symbol: it for it in s.items}
        self.assertEqual(by["Payload::Triple"].fields, ("id", "amount", "ts"))
        self.assertEqual(by["Payload::Other"].fields, ())

    def test_inline_cfg_test_modules_are_blanked(self):
        s = sc("fn real() {}\n#[cfg(test)]\nmod tests {\n    fn fraud_case() {}\n}\n")
        self.assertNotIn("fraud_case", s.masked)
        self.assertEqual(d.d1_bench_names(s), [])

    def test_out_of_line_test_mod_is_recorded(self):
        self.assertEqual(sc("#[cfg(test)]\nmod checks;\n").test_mods, ["checks"])

    def test_const_with_array_type_ends_at_its_semicolon(self):
        s = sc("const A: [u8; 3] = [1, 2, 3];\nfn after() {}\n")
        self.assertEqual([it.symbol for it in s.items], ["A", "after"])


class DetectorTests(unittest.TestCase):
    def test_d1_names_in_code_and_comments_not_in_words(self):
        s = sc("// the LDBC q7 case\nfn pokec_q() {}\nfn fraudulent() {}\nlet snb = 1;\n")
        kinds = [h.kind for h in d.d1_bench_names(s)]
        self.assertEqual(kinds, ["ldbc", "pokec", "snb"])

    def test_d2_vocabulary_and_comment_attaches_to_next_item(self):
        s = sc("/// A fast path for chains.\nfn chains() {}\nfn other() { let strung = 1; }\n")
        got = syms(d.d2_rung_vocabulary(s), s)
        self.assertEqual(got, [("chains", "fast-path")])

    def test_d3_predicate_subsets(self):
        s = sc("enum Pred { PropCmp(u8) }\nfn f(b: BatchPred) {}\n// PropCmp in a comment\n")
        self.assertEqual([h.kind for h in d.d3_predicate_subsets(s)], ["PropCmp", "BatchPred"])

    def test_d4_thresholds_outside_consts_and_numeric_consts(self):
        s = sc("const CAP: usize = 4096;\nconst NAME: &str = \"x\";\nfn f(n: usize) -> bool { n > 128 && 5 < n && n == 7 }\n")
        self.assertEqual([h.kind for h in d.d4_numeric_consts(s)], ["numeric-const"])
        got = d.d4_threshold_comparisons(s)
        self.assertEqual(len(got), 1)  # 128 only: 5 and 7 are one digit
        self.assertEqual(s.raw[got[0].off : got[0].off + 3], "128")

    def test_d4_ignores_generics_and_arrows(self):
        s = sc("fn f() -> Foo<32> { let a: Vec<u8> = vec![]; x => 100 }\n")
        self.assertEqual(d.d4_threshold_comparisons(s), [])

    def test_d7_size_pins_and_bounds(self):
        s = sc("const _: () = assert!(std::mem::size_of::<Entry>() == 24);\nfn f(w: u32) { debug_assert!(w <= 64); assert!(w > 0); }\n")
        self.assertEqual([h.kind for h in d.d7_size_pins(s)], ["size-of-assert", "assert-bound"])

    def test_d5_flags_the_triple_shape(self):
        s = sc(TRIPLE)
        got = {(rustscan.enclosing(s, h.off) if not h.sym else h.sym, h.kind) for h in ds.d5_key_sets(s)}
        self.assertIn(("TRIPLE_KEYS", "const-key-array+field-twin"), got)
        self.assertIn(("Payload::Triple", "fields-equal-key-array"), got)

    def test_d5_literal_keys_and_no_false_twin(self):
        s = sc('const KEYS: [&str; 2] = ["a", "b"];\nstruct Other { x: u8, y: u8 }\nstruct Twin { a: u8, b: u8 }\n')
        got = {(h.sym or rustscan.enclosing(s, h.off), h.kind) for h in ds.d5_key_sets(s)}
        self.assertIn(("KEYS", "const-key-array+field-twin"), got)
        self.assertIn(("Twin", "fields-equal-key-array"), got)
        self.assertNotIn("Other", {g[0] for g in got})

    def test_d5_field_names_match_literals_case_folded(self):
        s = sc('const KEYS: [&str; 2] = [K::Alpha.key(), K::Beta.key()];\nfn key() -> &str { "Alpha" }\nfn k2() -> &str { "Beta" }\nstruct Twin { alpha: u8, beta: u8 }\n')
        got = {(h.sym or rustscan.enclosing(s, h.off), h.kind) for h in ds.d5_key_sets(s)}
        self.assertIn(("KEYS", "const-key-array+field-twin"), got)

    def test_d5_single_key_array_is_not_a_key_set(self):
        self.assertEqual(ds.d5_key_sets(sc('const ONE: [&str; 1] = ["a"];\n')), [])

    def test_d6_counts_constructors_not_patterns(self):
        src = (
            "enum Op { Scan { label: String }, Seek { id: u64 } }\n"
            "fn build() -> Op { Op::Scan { label: x } }\n"
            "fn mk() { let a = Op::Seek { id: 1 }; let b = Op::Seek { id: 2 }; }\n"
            "fn read(o: Op) { match o { Op::Scan { label } => {}, Op::Seek { id } => {} } }\n"
            "fn peek(o: &Op) -> bool { matches!(o, Op::Scan { .. }) }\n"
            "impl Op { fn again() -> Self { Self::Scan { label: y } } }\n"
        )
        s = sc(src)
        defs = {(e, v) for e, v, _ in ds.named_field_variants(s)}
        self.assertEqual(defs, {("Op", "Scan"), ("Op", "Seek")})
        counts = {}
        for e, v, _ in ds.constructions(s, defs):
            counts[(e, v)] = counts.get((e, v), 0) + 1
        self.assertEqual(counts, {("Op", "Scan"): 2, ("Op", "Seek"): 2})

    def test_d6_single_constructor_is_a_candidate_end_to_end(self):
        with scratch({"relate/relate-executor/src/ops.rs": "enum Op { Solo { a: u8 }, Pair { b: u8 } }\nfn f() { let _ = Op::Solo { a: 1 }; let _ = Op::Pair { b: 1 }; let _ = Op::Pair { b: 2 }; }\n"}) as root:
            out = prepass.run(root)
        d6 = [c["id"] for c in out["candidates"] if c["detector"] == "D6"]
        self.assertEqual(d6, ["relate-executor:ops.rs::Op::Solo"])


class MiniYamlTests(unittest.TestCase):
    def test_frontmatter_subset(self):
        v = miniyaml.load('a: 1\nb: "x: y"\nc:\n  - p\n  - q\nd: [1, two]\ne: |-\n  line\n  more\nf: ~\n')
        self.assertEqual(v, {"a": 1, "b": "x: y", "c": ["p", "q"], "d": [1, "two"], "e": "line\nmore", "f": None})

    def test_sequence_of_mappings(self):
        v = miniyaml.load("entries:\n  - id: a\n    kind: rung\n  - id: b\n")
        self.assertEqual(v, {"entries": [{"id": "a", "kind": "rung"}, {"id": "b"}]})

    def test_unknown_escapes_raise_and_known_ones_decode(self):
        self.assertEqual(miniyaml.load('a: "x\\ty\\"z"\n'), {"a": 'x\ty"z'})
        with self.assertRaises(miniyaml.YamlError):
            miniyaml.load('a: "x\\\\\\"\n')  # the closing quote is escaped
        with self.assertRaises(miniyaml.YamlError):
            miniyaml.load('a: "caf\\u00e9"\n')

    def test_malformed_raises(self):
        for bad in ("a: {x: 1}\n", "a: 1\na: 2\n", "a: 'open\n", "a: 1\n  b: 2\n"):
            with self.assertRaises(miniyaml.YamlError, msg=bad):
                miniyaml.load(bad)


class scratch:
    """A scratch tree: {relative path: text}."""

    def __init__(self, files):
        self.files = files

    def __enter__(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        for rel, text in self.files.items():
            p = root / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text)
        return root

    def __exit__(self, *a):
        self.tmp.cleanup()


MINI = {
    "relate/relate-executor/src/store/payload.rs": TRIPLE,
    "relate/relate-executor/src/exec/bench.rs": "// LDBC q7 fast path\nfn q7(n: usize) -> bool { n >= 64 }\n",
    "relate/relate-executor/src/shortest/mod.rs": "// a pokec-shaped special case\nfn shortest() {}\n",
    "relate/relate-executor/src/exec/tests.rs": "fn fraud_test() { let ldbc = 1; }\n",
    "relate/relate-executor/src/exec/inline.rs": "fn keep() {}\n#[cfg(test)]\nmod t { fn pokec() {} }\n",
    "relate/relate-executor/src/declared.rs": "fn pokec_in_declared_test_file() {}\n",
    "relate/relate-executor/src/lib.rs": "#[cfg(test)]\nmod declared;\nfn std_env() { let _ = std::env::var(\"RELATE_FIXTURE_SWITCH\"); }\n",
    "relate/relate-executor/Cargo.toml": "[package]\nname = \"x\"\n[features]\n# note\nresearch = []\nother = [\"research\"]\n[dependencies]\n",
    "relate/relate-executor/tests/diff.rs": "#[test]\nfn general_vs_special_differential() {}\n#[test]\n#[ignore]\nfn plain() {}\nproptest! {\n    #[test]\n    fn prop_oracle(x in 0..3) {}\n}\n",
    "relate/relate/tests/integration/eq.rs": "#[tokio::test]\nasync fn equiv_check() {}\n",
    "relate/relate-core/src/preview/mod.rs": 'macro_rules! m {}\nconst T: &[X] = &[\n    (LocalCallables, "doc \\\n     more", "local-callables", [Gate]),\n];\n',
    "relate/relate/src/lib.rs": "pub struct OpenOptions {\n    pub wal_dir: Option<u8>,\n    pub preview: Vec<u8>,\n}\n",
    "docs/adr/0033-compact.md": "---\ntype: adr\nstatus: accepted\ntitle: Compact records\n---\n\n# 0033\n",
    "docs/adr/0101-old.md": "---\nstatus: proposed\n---\n\n# 0101. An old one\n",
}


class PrepassTests(unittest.TestCase):
    def run_mini(self, extra=None):
        with scratch({**MINI, **(extra or {})}) as root:
            return prepass.run(root)

    def test_triple_shape_is_listed_with_stable_ids(self):
        out = self.run_mini()
        ids = {(c["detector"], c["id"]) for c in out["candidates"]}
        self.assertIn(("D5", "relate-executor:store/payload.rs::TRIPLE_KEYS"), ids)
        self.assertIn(("D5", "relate-executor:store/payload.rs::Payload::Triple"), ids)

    def test_ids_never_carry_a_line_number_and_excerpts_are_short(self):
        for c in self.run_mini()["candidates"]:
            self.assertRegex(c["id"], r"^[a-z-]+:[^:]+\.rs::[^:\s].*$")
            self.assertNotRegex(c["id"].split("::", 1)[1], r"^\d+$")
            self.assertLessEqual(len(c["excerpt"]), prepass.EXCERPT_MAX)
            self.assertGreaterEqual(c["evidence"]["line"], 1)

    def test_test_code_is_excluded(self):
        text = json.dumps(self.run_mini())
        self.assertNotIn("fraud_test", text)
        self.assertNotIn("pokec_in_declared_test_file", text)
        self.assertNotIn("fn pokec()", text)
        names = {c["id"] for c in self.run_mini()["candidates"] if c["detector"] == "D1"}
        self.assertEqual(names, {"relate-executor:exec/bench.rs::q7", "relate-executor:shortest/mod.rs::shortest"})

    def test_d1_d2_d4_land_on_the_enclosing_item(self):
        out = self.run_mini()["candidates"]
        by = {(c["detector"], c["id"]): c for c in out}
        c = by[("D2", "relate-executor:exec/bench.rs::q7")]
        self.assertEqual(c["kind"], "fast-path")
        self.assertEqual(by[("D4", "relate-executor:exec/bench.rs::q7")]["kind"], "threshold-literal")

    def test_output_is_sorted_and_byte_identical(self):
        with scratch(MINI) as root:
            a = json.dumps(prepass.run(root), sort_keys=True)
            b = json.dumps(prepass.run(root), sort_keys=True)
        self.assertEqual(a, b)
        cands = json.loads(a)["candidates"]
        keys = [(c["detector"], c["id"], c["kind"]) for c in cands]
        self.assertEqual(keys, sorted(keys))

    def test_cli_runs_isolated_and_is_hashseed_independent(self):
        with scratch(MINI) as root:
            outs = []
            for seed in ("0", "1", "12345"):
                env = {**os.environ, "PYTHONHASHSEED": seed}
                r = subprocess.run([sys.executable, "-I", str(OVERFIT / "prepass.py"), "--root", str(root), "--out", "-"], capture_output=True, text=True, env=env)
                self.assertEqual(r.returncode, 0, r.stderr)
                outs.append(r.stdout)
            self.assertEqual(len(set(outs)), 1)
            self.assertFalse((OVERFIT / "__pycache__").exists())

    def test_test_path_policy_matches_whole_words_only(self):
        for p in ("tests/a.rs", "kernels_tests/a.rs", "x/foo_tests.rs", "test_utils.rs", "tests_reset_refusal.rs", "a/tests.rs"):
            self.assertTrue(prepass.is_test_path(Path(p)), p)
        for p in ("shortest/mod.rs", "latest.rs", "contest/a.rs", "attestation.rs"):
            self.assertFalse(prepass.is_test_path(Path(p)), p)

    def test_missing_root_is_an_error(self):
        with tempfile.TemporaryDirectory() as t:
            code, err = capture_stderr(prepass.main, ["--root", t])
            self.assertEqual(code, 2)
            self.assertIn("no relate/ directory", err)
            code, err = capture_stderr(catalogs.main, ["--root", t])
            self.assertEqual(code, 2)


class CatalogTests(unittest.TestCase):
    def build(self):
        with scratch(MINI) as root:
            return catalogs.build(root)

    def test_switches(self):
        sw = self.build()["switches"]
        self.assertIn("env:RELATE_FIXTURE_SWITCH", sw)
        self.assertIn("preview:local-callables", sw)
        self.assertIn("open-option:wal_dir", sw)
        self.assertIn("feature:relate-executor/research", sw)
        self.assertIn("feature:relate-executor/other", sw)
        self.assertEqual(sw, sorted(sw))

    def test_tests_with_differential_flags(self):
        t = {x["id"]: x["differential"] for x in self.build()["tests"]}
        self.assertTrue(t["relate/relate-executor/tests/diff.rs::general_vs_special_differential"])
        self.assertFalse(t["relate/relate-executor/tests/diff.rs::plain"])
        self.assertTrue(t["relate/relate-executor/tests/diff.rs::prop_oracle"])
        self.assertTrue(t["relate/relate/tests/integration/eq.rs::equiv_check"])

    def test_adrs_from_frontmatter_with_heading_fallback(self):
        a = {x["id"]: x for x in self.build()["adrs"]}
        self.assertEqual((a["ADR-0033"]["status"], a["ADR-0033"]["title"]), ("accepted", "Compact records"))
        self.assertEqual((a["ADR-0101"]["status"], a["ADR-0101"]["title"]), ("proposed", "An old one"))


def inventory(*entries):
    lines = ["entries:"]
    for e in entries:
        first = True
        for k, v in e.items():
            lines.append(("  - " if first else "    ") + f"{k}: {v}")
            first = False
    return "\n".join(lines) + "\n"


GOOD = {"id": "relate-executor:store/payload.rs::TRIPLE_KEYS", "kind": "storage-form", "status": "open"}


class VerifyTests(unittest.TestCase):
    def check(self, text):
        files = {**MINI, "inv.yaml": text}
        with scratch(files) as root:
            entries = verify.load_inventory(root / "inv.yaml")
            cat = catalogs.build(root)
            return verify.verify(root, entries, cat)

    def test_empty_inventory_is_ok(self):
        self.assertEqual(self.check("entries: []\n"), {"GONE": [], "UNVERIFIED": [], "OK": []})

    def test_present_symbol_is_ok_and_variant_symbols_resolve(self):
        r = self.check(inventory(GOOD, {**GOOD, "id": "relate-executor:store/payload.rs::Payload::Triple"}))
        self.assertEqual([i for i, _ in r["OK"]], sorted([GOOD["id"], "relate-executor:store/payload.rs::Payload::Triple"]))

    def test_missing_symbol_and_file_are_gone(self):
        r = self.check(inventory({**GOOD, "id": "relate-executor:store/payload.rs::NOPE"}, {**GOOD, "id": "relate-executor:nofile.rs::X"}))
        self.assertEqual(len(r["GONE"]), 2)
        self.assertEqual(r["OK"], [])

    def test_catalog_membership_for_adr_switch_and_test(self):
        ok = {**GOOD, "adr": "ADR-0033", "adr_status": "accepted", "switch": "env:RELATE_FIXTURE_SWITCH", "differential_test": "relate/relate-executor/tests/diff.rs::general_vs_special_differential", "status": "switchable+tested"}
        self.assertEqual(len(self.check(inventory(ok))["OK"]), 1)
        for k, v in (("adr", "ADR-9999"), ("switch", "env:RELATE_NOPE"), ("differential_test", "tests/x.rs::nope"), ("adr_status", "proposed")):
            r = self.check(inventory({**ok, k: v}))
            self.assertEqual(len(r["UNVERIFIED"]), 1, k)

    def test_status_claims_need_verified_switch_and_test(self):
        for status in ("switchable", "tested", "switchable+tested"):
            r = self.check(inventory({**GOOD, "status": status, "switch": "none", "differential_test": "none"}))
            self.assertEqual(len(r["UNVERIFIED"]), 1, status)

    def test_none_is_accepted_for_an_open_entry(self):
        r = self.check(inventory({**GOOD, "adr": "none", "switch": "none", "differential_test": "none"}))
        self.assertEqual(len(r["OK"]), 1)

    def test_removed_entries(self):
        r = self.check(inventory({**GOOD, "status": "removed"}, {**GOOD, "id": "relate-executor:store/payload.rs::GONE_SYM", "status": "removed"}))
        self.assertEqual([i for i, _ in r["UNVERIFIED"]], [GOOD["id"]])
        self.assertEqual(len(r["OK"]), 1)

    def test_omission_never_removes(self):
        files = {**MINI, "inv.yaml": "entries: []\n", "base.yaml": inventory(GOOD, {**GOOD, "id": "relate-executor:store/payload.rs::GONE_SYM"})}
        with scratch(files) as root:
            r = verify.verify(root, verify.load_inventory(root / "inv.yaml"), catalogs.build(root), verify.load_inventory(root / "base.yaml"))
        self.assertEqual([i for i, _ in r["UNVERIFIED"]], [GOOD["id"]])

    def test_sets_are_sorted(self):
        r = self.check(inventory({**GOOD, "id": "relate-executor:store/payload.rs::TripleField"}, GOOD))
        self.assertEqual(r["OK"], sorted(r["OK"]))

    def test_malformed_inputs_exit_two(self):
        bad = {
            "not-a-mapping.yaml": "- a\n",
            "no-entries.yaml": "other: 1\n",
            "bad-id.yaml": inventory({**GOOD, "id": "nope"}),
            "bad-kind.yaml": inventory({**GOOD, "kind": "vibes"}),
            "bad-status.yaml": inventory({**GOOD, "status": "maybe"}),
            "missing-key.yaml": "entries:\n  - id: relate-executor:a.rs::b\n",
            "duplicate.yaml": inventory(GOOD, GOOD),
            "yaml.yaml": "entries: {a: 1}\n",
        }
        with scratch(bad) as root:
            for name in bad:
                r = subprocess.run([sys.executable, "-I", str(OVERFIT / "verify.py"), str(root / name), "--root", str(root)], capture_output=True, text=True)
                self.assertEqual(r.returncode, 2, f"{name}: {r.stdout}{r.stderr}")

    def test_cli_prints_the_three_sets_and_strict_exits_one(self):
        files = {**MINI, "inv.yaml": inventory(GOOD, {**GOOD, "id": "relate-executor:store/payload.rs::NOPE"})}
        with scratch(files) as root:
            cmd = [sys.executable, "-I", str(OVERFIT / "verify.py"), str(root / "inv.yaml"), "--root", str(root)]
            r = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual([l for l in r.stdout.splitlines() if not l.startswith(" ")], ["GONE (1)", "UNVERIFIED (0)", "OK (1)"])
            self.assertEqual(subprocess.run(cmd + ["--strict"], capture_output=True, text=True).returncode, 1)

    def test_the_committed_inventory_is_well_formed_and_empty(self):
        self.assertEqual(verify.load_inventory(ROOT / "docs" / "verification" / "specialisations.yaml"), [])


if __name__ == "__main__":
    unittest.main()
