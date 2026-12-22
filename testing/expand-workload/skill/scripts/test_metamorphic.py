"""Unit tests for the metamorphic relations and oracle, including the canary
that proves a deliberately wrong comparison is caught. Engine-free: a fake
engine answers from a table keyed by statement text.

    python3 -m unittest test_metamorphic   (from this directory)
"""

import re
import unittest

import metamorphic_oracle as oracle
import mutate_queries as mq
import metamorphic_relations as rel


class FakeEngine:
    def __init__(self, answers):
        self.answers = answers

    def run(self, query, params):
        if query not in self.answers:
            raise oracle.QueryError(f"unexpected statement {query!r}")
        return self.answers[query]


def rows(*vals):
    return [{"x": v} for v in vals]


class ReversePath(unittest.TestCase):
    def test_chain_and_arrows(self):
        q = "MATCH (a:P)-[:K]->(b)<-[:W]-(c) RETURN a"
        self.assertEqual(mq.reverse_path(q), "MATCH (c)-[:W]->(b)<-[:K]-(a:P) RETURN a")

    def test_undirected_and_var_length(self):
        self.assertEqual(mq.reverse_path("MATCH (a)-[:K]-(b) RETURN a"), "MATCH (b)-[:K]-(a) RETURN a")
        self.assertIsNone(mq.reverse_path("MATCH (a)-[:K*1..2]->(b) RETURN a"))
        self.assertIsNone(mq.reverse_path("MATCH p = (a)-[:K]->(b) RETURN p"))
        self.assertIsNone(mq.reverse_path("MATCH (a)-[:K]->(b)-->(c) RETURN a"))


class Distinct(unittest.TestCase):
    def plan(self, q):
        return rel.distinct(rel.Instance("t", 0, q, {}, False))

    def test_holds_and_breaks(self):
        plan = self.plan("MATCH (p) RETURN p.x AS x")
        ok = {"base": rows(1, 1, 2), "mutant": rows(1, 2)}
        self.assertIsNone(plan.check(ok))
        self.assertIn("duplicates", plan.check({"base": rows(1, 1, 2), "mutant": rows(1, 1, 2)}))
        self.assertIn("!=", plan.check({"base": rows(1, 1, 2), "mutant": rows(1, 3)}))

    def test_not_applicable_with_paging(self):
        self.assertIsNone(self.plan("MATCH (p) RETURN p.x AS x ORDER BY x LIMIT 3"))


class LimitPage(unittest.TestCase):
    def plan(self, total):
        return rel.limit_page(
            rel.Instance("t", 0, "MATCH (p) RETURN p.x AS x ORDER BY x LIMIT 4", {}, total)
        )

    def test_roles(self):
        plan = self.plan(True)
        self.assertEqual([role for role, _, _ in plan.statements()], ["base", "mutant", "full", "page1"])
        self.assertTrue(plan.mutant.query.endswith("SKIP 2 LIMIT 2"))
        self.assertEqual(plan.aux["page1"].query, "MATCH (p) RETURN p.x AS x ORDER BY x LIMIT 2")

    def test_total_order_exact_slices(self):
        plan = self.plan(True)
        good = {
            "full": rows(1, 2, 3, 4, 5), "base": rows(1, 2, 3, 4),
            "page1": rows(1, 2), "mutant": rows(3, 4),
        }
        self.assertIsNone(plan.check(good))
        bad = dict(good, mutant=rows(2, 3))
        self.assertIn("page != full", plan.check(bad))

    def test_ties_only_subset(self):
        plan = self.plan(False)
        r = {"full": rows(1, 2, 3, 4, 5), "base": rows(1, 2, 3, 4), "page1": rows(1, 2), "mutant": rows(2, 3)}
        self.assertIsNone(plan.check(r))
        self.assertIn("not drawn", plan.check(dict(r, mutant=rows(9, 3))))
        self.assertIn("expected", plan.check(dict(r, mutant=rows(3))))

    def test_needs_order_by(self):
        self.assertIsNone(rel.limit_page(rel.Instance("t", 0, "MATCH (p) RETURN p.x LIMIT 4", {}, False)))


class OptWrap(unittest.TestCase):
    def test_empty_base_makes_no_claim_and_aggregates_excluded(self):
        plan = rel.opt_wrap(rel.Instance("t", 0, "MATCH (p:P) RETURN p.x AS x", {}, False))
        self.assertIsNone(plan.check({"base": [], "mutant": rows(None)}))
        self.assertIsNotNone(plan.check({"base": rows(1), "mutant": rows(None)}))
        self.assertIsNone(rel.opt_wrap(rel.Instance("t", 0, "MATCH (p:P) RETURN count(*) AS c", {}, False)))


class ParamLift(unittest.TestCase):
    def test_lifts_first_literal(self):
        plan = rel.param_lift(rel.Instance("t", 0, "MATCH (p {n: 'a'}) RETURN p.x AS x", {}, False))
        self.assertIn("$p1", plan.mutant.query)
        self.assertEqual(plan.mutant.params, {"p1": "a"})


class Instances(unittest.TestCase):
    spec = oracle.load_spec()

    def test_deterministic_and_count_independent(self):
        a, b = oracle.instance(self.spec, 7, 3), oracle.instance(self.spec, 7, 3)
        self.assertEqual(a, b)
        self.assertEqual(a.index, 3)
        self.assertNotIn("<<", a.query)
        self.assertNotEqual(
            [oracle.instance(self.spec, 7, i).query for i in range(8)],
            [oracle.instance(self.spec, 8, i).query for i in range(8)],
        )

    def test_id_round_trip_and_bad_id(self):
        inst = oracle.instance(self.spec, 7, 3)
        self.assertEqual(oracle.instance_for_id(self.spec, 7, inst.id), inst)
        with self.assertRaises(SystemExit):
            oracle.instance_for_id(self.spec, 7, "t04")

    def test_total_order_needs_order_by(self):
        with self.assertRaises(ValueError):
            rel.Instance("t", 0, "MATCH (p) RETURN p.x", {}, True)

    def test_vocab_matches_fixture(self):
        fixture = (oracle.DATA / "fixture.cypher").read_text()
        v = self.spec.vocab

        def mod(pattern):
            return int(re.search(pattern, fixture).group(1))

        names = {f"p{i}" for i in range(mod(r"'p' \+ toString\(i % (\d+)\)"))}
        self.assertEqual(set(v["NAME"]) - {"nobody"}, names)
        self.assertEqual(set(v["CITY"]), {f"c{i}" for i in range(mod(r"'c' \+ toString\(i % (\d+)\)"))})
        self.assertEqual(set(v["CO"]) - {"none"}, {f"co{i}" for i in range(mod(r"'co' \+ toString\(i % (\d+)\)"))})
        self.assertEqual(set(v["ROLE"]), {f"r{i}" for i in range(mod(r"'r' \+ toString\(p.id % (\d+)\)"))})
        ages = {20 + i * 5 for i in range(mod(r"20 \+ \(i % (\d+)\) \* 5"))}
        self.assertTrue(set(v["AGE"]) <= ages | {max(ages) + 5})

    def test_operators_partition(self):
        self.assertEqual(set(rel.RELATIONS) | set(rel.EXCLUDED), set(mq.OPERATORS))
        self.assertFalse(set(rel.RELATIONS) & set(rel.EXCLUDED))


class Canary(unittest.TestCase):
    """The oracle must report a divergence when a relation's comparison is wrong."""

    inst = rel.Instance("t16", 0, "MATCH (p) RETURN p.x AS x", {}, False)

    def engine(self, plan, mutant_rows):
        return FakeEngine({plan.base.query: rows(1, 1, 2), plan.mutant.query: mutant_rows})

    def test_correct_relation_holds(self):
        plan = rel.distinct(self.inst)
        self.assertIsNone(oracle.check_plan(self.engine(plan, rows(1, 2)), self.inst, "distinct", plan, 1))

    def test_wrong_relation_is_caught(self):
        plan = rel.wrong_distinct(self.inst)
        out = oracle.check_plan(self.engine(plan, rows(1, 2)), self.inst, "distinct", plan, 1)
        self.assertEqual(out["kind"], "mismatch")
        self.assertEqual(out["seed"], 1)
        self.assertEqual(oracle.fingerprint(out), "t16|distinct|mismatch")

    def test_wrong_engine_answer_is_caught(self):
        plan = rel.distinct(self.inst)  # DISTINCT not applied by the engine
        out = oracle.check_plan(self.engine(plan, rows(1, 1, 2)), self.inst, "distinct", plan, 1)
        self.assertEqual(out["kind"], "mismatch")

    def test_mutant_error_is_reported(self):
        plan = rel.distinct(self.inst)
        engine = FakeEngine({plan.base.query: rows(1)})
        out = oracle.check_plan(engine, self.inst, "distinct", plan, 1)
        self.assertEqual((out["kind"], out["failed_role"]), ("mutant-error", "mutant"))

    def test_run_seed_counts_applicability(self):
        plan = rel.distinct(self.inst)
        checked, found = oracle.run_seed(
            self.engine(plan, rows(1, 2)), 1, [self.inst], {"distinct": rel.distinct}
        )
        self.assertEqual(checked["distinct"], 1)
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
