"""Unit-test the ADR-0245 query-latency gate: the worst-of-N envelope
freeze (scripts/freeze-query-latency-envelope.py) and the per-query p50
compare (scripts/compare-query-latency.py).

The compare is also exercised at module level (the verdict layer), the
way test_compare_verdict.py exercises the loadtest comparator, plus
subprocess exit codes for the gate's fail/incompatible/ok paths.
"""

import os
import unittest
from unittest import mock

from comparator_runner import run_comparator, run_freeze, scrubbed_env
from script_loader import ROOT, load

FREEZE = ROOT / "scripts" / "freeze-query-latency-envelope.py"
COMPARE = ROOT / "scripts" / "compare-query-latency.py"

# The compare module reads its band knobs from the environment at import
# time (QUERY_LATENCY_* constants), and the module-level exercises below
# import it into this process — so the load runs inside the one scrub
# policy's environment (scrubbed_env), scoped to the import itself; the
# subprocess exercises get the same scrub via scrubbed_env.
with mock.patch.dict(os.environ, scrubbed_env(), clear=True):
    ql_compare = load("compare_query_latency", COMPARE)

ENV = {
    "class": "relate-loadtest-baseline/v1",
    "runner": "github-actions:ubuntu-24.04",
    "memory": "6g",
}

# The mismatched-environment fixture: ENV under a `local` runner,
# derived beside ENV so the mismatch's shape is one edit.
LOCAL_ENV = dict(ENV, runner="local")

CPU_MODEL_A = "AMD EPYC 7763 64-Core Processor"
CPU_MODEL_B = "AMD EPYC 9V74 80-Core Processor"


def cpu_report(queries, cpu_model=None, **kwargs):
    rep = report(queries, **kwargs)
    if cpu_model is not None:
        rep["cpu_model"] = cpu_model
    return rep


def query(qid, profile, p50_ns, mean_ns=None, status="ok", detail=None, db_hits=1000):
    """One QueryOutcome in the suite report's shape (engine Stats)."""
    return {
        "qid": qid,
        "index_profile": profile,
        "status": status,
        "detail": detail,
        "rows": 1,
        "rounds": 100,
        "db_hits": db_hits,
        "engine": {
            "p50_ns": p50_ns,
            "mean_ns": mean_ns if mean_ns is not None else p50_ns,
            "min_ns": p50_ns,
            "p99_ns": p50_ns,
            "max_ns": p50_ns,
        },
    }


def report(queries, environment=ENV, peak_rss=3_000_000_000):
    return {
        "schema": 1,
        "suite": "graph-benchmark-ldbc",
        "sf": "0.1",
        "index_profile": "upstream",
        "engine_version": "0.12.4",
        "environment": environment,
        "peak_rss_bytes": peak_rss,
        "graph": {"origin": "loaded", "store": ":memory:", "load": {"seconds": 61.7}},
        "queries": queries,
    }


class QueryLatencyFreezeTests(unittest.TestCase):
    def run_freeze(self, reports):
        return run_freeze(FREEZE, reports)

    def test_envelope_keeps_the_worst_p50_mean_and_rss(self):
        r1 = report([query(1, "upstream", 1_000_000), query(19, "upstream", 120_000_000)], peak_rss=3_000_000_000)
        r2 = report([query(1, "upstream", 2_000_000), query(19, "upstream", 130_000_000)], peak_rss=3_400_000_000)
        result = self.run_freeze([r1, r2])
        self.assertEqual(result.process.returncode, 0, result.process.stderr)
        q1 = next(q for q in result.payload["queries"] if q["qid"] == 1)
        q19 = next(q for q in result.payload["queries"] if q["qid"] == 19)
        self.assertEqual(q1["p50_ms"], 2.0)
        self.assertEqual(q19["p50_ms"], 130.0)
        self.assertEqual(result.payload["peak_rss_bytes"], 3_400_000_000)

    def test_envelope_keeps_the_worst_db_hits(self):
        r1 = report([query(1, "upstream", 1_000_000, db_hits=900)])
        r2 = report([query(1, "upstream", 1_000_000, db_hits=1100)])
        result = self.run_freeze([r1, r2])
        self.assertEqual(result.process.returncode, 0, result.process.stderr)
        self.assertEqual(result.payload["queries"][0]["db_hits"], 1100)

    def test_envelope_refuses_a_report_without_db_hits(self):
        q = query(1, "upstream", 1_000_000)
        del q["db_hits"]
        result = self.run_freeze([report([q])])
        self.assertEqual(result.process.returncode, 1)
        self.assertIn("q1 report has no db_hits", result.process.stderr)

    def test_envelope_refuses_a_report_without_engine_latency(self):
        for stat in ("p50_ns", "mean_ns"):
            q = query(7, "upstream", 1_000_000)
            del q["engine"][stat]
            result = self.run_freeze([report([q])])
            self.assertEqual(result.process.returncode, 1, stat)
            self.assertIn(f"q7/upstream report has no engine.{stat}", result.process.stderr)

    def test_envelope_refuses_a_report_without_peak_rss(self):
        for bad in (None, True, "3GB"):
            result = self.run_freeze([report([query(1, "upstream", 1_000_000)], peak_rss=bad)])
            self.assertEqual(result.process.returncode, 1, bad)
            self.assertIn("report has no peak_rss_bytes", result.process.stderr)

    def test_envelope_refuses_a_duplicate_key(self):
        q = query(1, "upstream", 1_000_000)
        result = self.run_freeze([report([q, dict(q)])])
        self.assertEqual(result.process.returncode, 1)
        self.assertIn("duplicate (qid, index_profile) entry q1/upstream", result.process.stderr)

    def test_envelope_refuses_mixed_environment_classes(self):
        other = LOCAL_ENV
        result = self.run_freeze([
            report([query(1, "upstream", 1_000_000)]),
            report([query(1, "upstream", 1_000_000)], environment=other),
        ])
        self.assertEqual(result.process.returncode, 1)
        self.assertIn("runner: 'github-actions:ubuntu-24.04' != 'local'", result.process.stderr)

    def test_envelope_refuses_a_changed_query_set(self):
        result = self.run_freeze([
            report([query(1, "upstream", 1_000_000)]),
            report([query(2, "upstream", 1_000_000)]),
        ])
        self.assertEqual(result.process.returncode, 1)
        self.assertIn("query set differs", result.process.stderr)

    def test_envelope_refuses_a_missing_environment(self):
        result = self.run_freeze([report([query(1, "upstream", 1)], environment=None)])
        self.assertEqual(result.process.returncode, 1)
        self.assertIn("missing environment", result.process.stderr)


class QueryLatencyCompareTests(unittest.TestCase):
    def base(self):
        return {
            "schema_version": 1,
            "environment": ENV,
            "peak_rss_bytes": 3_000_000_000,
            "queries": [
                {"qid": 1, "index_profile": "upstream", "p50_ms": 0.17, "mean_ms": 0.2, "db_hits": 1000},
                {"qid": 19, "index_profile": "upstream", "p50_ms": 130.0, "mean_ms": 140.0, "db_hits": 50000},
            ],
        }

    def test_db_hits_over_the_band_fails_in_every_class(self):
        # 50,000 -> 60,000 is +20%: over the 5% ratchet, and judged even
        # under a mismatched environment class (the count is deterministic).
        for env in (ENV, LOCAL_ENV):
            rep = report([query(1, "upstream", 200_000), query(19, "upstream", 130_000_000, db_hits=60_000)], environment=env)
            status, diags = ql_compare.verdict(self.base(), rep)
            self.assertEqual(status, "fail", env)
            self.assertTrue(any("q19/upstream db_hits 60000" in d for d in diags), diags)

    def test_db_hits_within_the_floor_and_below_the_envelope_pass(self):
        # +40 reads on a 1000-read query is inside the 64-read floor; a
        # drop to 10 is an improvement and passes.
        rep = report([query(1, "upstream", 200_000, db_hits=1040), query(19, "upstream", 130_000_000, db_hits=10)])
        self.assertEqual(ql_compare.verdict(self.base(), rep), ("ok", []))

    def test_a_report_without_db_hits_is_a_hard_failure(self):
        q = query(1, "upstream", 200_000)
        del q["db_hits"]
        status, diags = ql_compare.verdict(self.base(), report([q, query(19, "upstream", 130_000_000)]))
        self.assertEqual(status, "fail")
        self.assertTrue(any("missing db_hits" in d for d in diags), diags)

    def test_a_non_numeric_report_p50_is_a_hard_failure(self):
        q = query(1, "upstream", 200_000)
        q["engine"]["p50_ns"] = "fast"
        status, diags = ql_compare.verdict(self.base(), report([q, query(19, "upstream", 130_000_000)]))
        self.assertEqual(status, "fail")
        self.assertTrue(any("non-numeric engine.p50_ns" in d for d in diags), diags)

    def test_a_boolean_is_never_a_number(self):
        q = query(1, "upstream", 200_000)
        q["db_hits"] = True
        status, diags = ql_compare.verdict(self.base(), report([q, query(19, "upstream", 130_000_000)]))
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream missing db_hits" in d for d in diags), diags)

    def test_a_corrupted_envelope_p50_or_peak_rss_is_a_hard_failure(self):
        rep = report([query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)])
        base = self.base()
        base["queries"][0]["p50_ms"] = "0.2"
        status, diags = ql_compare.verdict(base, rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("missing or non-numeric p50_ms" in d for d in diags), diags)
        base = self.base()
        base["peak_rss_bytes"] = "3GB"
        status, diags = ql_compare.verdict(base, rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("envelope has non-numeric peak_rss_bytes" in d for d in diags), diags)

    def test_a_corrupted_envelope_db_hits_is_a_hard_failure(self):
        base = self.base()
        base["queries"][0]["db_hits"] = None
        rep = report([query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)])
        status, diags = ql_compare.verdict(base, rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("envelope entry has non-numeric db_hits" in d for d in diags), diags)

    def test_a_duplicate_report_key_is_a_hard_failure(self):
        # The second q1 would silently replace the first in a keyed view.
        dup = report([query(1, "upstream", 200_000), query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)])
        status, diags = ql_compare.verdict(self.base(), dup)
        self.assertEqual(status, "fail")
        self.assertTrue(any("report: duplicate (qid, index_profile) entry q1/upstream" in d for d in diags), diags)

    def test_a_duplicate_envelope_key_is_a_hard_failure(self):
        base = self.base()
        base["queries"].append(dict(base["queries"][0]))
        status, diags = ql_compare.verdict(base, report([query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)]))
        self.assertEqual(status, "fail")
        self.assertTrue(any(d.startswith("envelope: duplicate") for d in diags), diags)

    def test_an_envelope_without_db_hits_skips_the_band(self):
        base = self.base()
        for q in base["queries"]:
            del q["db_hits"]
        rep = report([query(1, "upstream", 200_000, db_hits=10**9), query(19, "upstream", 130_000_000)])
        self.assertEqual(ql_compare.verdict(base, rep), ("ok", []))

    def test_ok_within_bands(self):
        rep = report([query(1, "upstream", 200_000), query(19, "upstream", 190_000_000)])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual((status, diags), ("ok", []))

    def test_the_ten_x_regression_of_a_sub_millisecond_query_fails(self):
        # 0.17 ms -> 1.7 ms: the exact shape ADR-0245's 0.5 ms floor is
        # calibrated to catch (a millisecond-scale allowance would not).
        rep = report([query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream p50" in d for d in diags))

    def test_band_math_is_max_of_ratio_and_floor(self):
        # Envelope 130 ms: 3.0x = 390 ms beats 130 + 0.5, so 380 ms passes
        # and 400 ms fails (the ratio widened 1.5 -> 3.0 for matrix
        # contention; ADR-0245 later reference). Envelope 0.17 ms: the
        # floor gives 0.67 ms.
        rep = report([query(1, "upstream", 200_000), query(19, "upstream", 400_000_000)])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q19/upstream p50" in d for d in diags))
        rep = report([query(1, "upstream", 200_000), query(19, "upstream", 380_000_000)])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "ok", diags)

    def test_memory_band_fails_over_115_percent(self):
        rep = report(
            [query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)],
            peak_rss=3_500_000_000,
        )
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("peak RSS" in d for d in diags))

    def test_answers_are_hard_failures_independent_of_class(self):
        rep = report([query(1, "upstream", 100_000, status="wrong", detail="answer differs")])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream not ok" in d for d in diags))

    def test_a_missing_query_fails(self):
        rep = report([query(1, "upstream", 100_000)])
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q19/upstream missing from the report" in d for d in diags))

    def test_class_mismatch_is_incompatible_bands_skipped_answers_kept(self):
        local = report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            environment=LOCAL_ENV,
        )
        status, diags = ql_compare.verdict(self.base(), local)
        self.assertEqual(status, "incompatible")
        self.assertEqual(diags, [])
        wrong = report(
            [query(1, "upstream", 1_700_000, status="wrong", detail="answer differs")],
            environment=LOCAL_ENV,
        )
        status, diags = ql_compare.verdict(self.base(), wrong)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream not ok" in d for d in diags))

    def run_compare(self, baseline, rep, extra_env=None):
        """The gate's subprocess run, through the shared comparator
        primitive: only the pair spelling differs from `run_pair` (this
        CLI takes --baseline/--report)."""
        result, _ = run_comparator(
            COMPARE,
            baseline,
            rep,
            lambda base, report_path: [
                "--baseline",
                str(base),
                "--report",
                str(report_path),
            ],
            extra_env=extra_env,
        )
        return result

    def test_subprocess_exit_codes(self):
        ok = report([query(1, "upstream", 200_000), query(19, "upstream", 130_000_000)])
        self.assertEqual(self.run_compare(self.base(), ok).returncode, 0)
        bad = report([query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)])
        self.assertEqual(self.run_compare(self.base(), bad).returncode, 1)
        local = report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            environment=LOCAL_ENV,
        )
        # The class mismatch skips bands locally but hard-fails in
        # GitHub Actions (the loadtest compare's GITHUB_ACTIONS idiom).
        self.assertEqual(self.run_compare(self.base(), local).returncode, 0)
        self.assertEqual(
            self.run_compare(self.base(), local, extra_env={"GITHUB_ACTIONS": "true"}).returncode, 1
        )

    def test_same_cpu_model_latency_regression_fails(self):
        base = dict(self.base(), cpu_model=CPU_MODEL_A)
        rep = cpu_report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            cpu_model=CPU_MODEL_A,
        )
        status, diags = ql_compare.verdict(base, rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream p50" in d for d in diags))
        self.assertEqual(self.run_compare(base, rep).returncode, 1)

    def test_different_cpu_model_fails_closed_by_default(self):
        base = dict(self.base(), cpu_model=CPU_MODEL_A)
        rep = cpu_report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            cpu_model=CPU_MODEL_B,
        )
        # Default is fail-closed: prints prominent warning banner, but fails gate
        status, diags = ql_compare.verdict(base, rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("WARNING: different CPUs" in d for d in diags))
        self.assertTrue(any("q1/upstream p50" in d for d in diags))
        self.assertEqual(self.run_compare(base, rep).returncode, 1)

    def test_different_cpu_model_with_warn_on_different_cpu_demotes_to_warning(self):
        base = dict(self.base(), cpu_model=CPU_MODEL_A)
        rep = cpu_report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            cpu_model=CPU_MODEL_B,
        )
        status, diags = ql_compare.verdict(base, rep, warn_on_different_cpu=True)
        self.assertEqual(status, "warn")
        self.assertTrue(any("WARNING: different CPUs" in d for d in diags))
        self.assertTrue(any("different CPUs; timing regression not failed" in d for d in diags))
        res = self.run_compare(
            base, rep, extra_env={"QUERY_LATENCY_WARN_ON_DIFFERENT_CPU": "1"}
        )
        self.assertEqual(res.returncode, 0)
        self.assertIn("different CPUs", res.stderr)

    def test_different_cpu_model_correctness_failure_still_fails(self):
        base = dict(self.base(), cpu_model=CPU_MODEL_A)
        rep = cpu_report(
            [query(1, "upstream", 1_700_000, status="wrong", detail="answer differs")],
            cpu_model=CPU_MODEL_B,
        )
        status, diags = ql_compare.verdict(base, rep, warn_on_different_cpu=True)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream not ok" in d for d in diags))
        self.assertEqual(self.run_compare(base, rep).returncode, 1)

    def test_legacy_baseline_missing_cpu_model_latency_regression_fails(self):
        # self.base() has no cpu_model
        rep = cpu_report(
            [query(1, "upstream", 1_700_000), query(19, "upstream", 130_000_000)],
            cpu_model=CPU_MODEL_B,
        )
        status, diags = ql_compare.verdict(self.base(), rep)
        self.assertEqual(status, "fail")
        self.assertTrue(any("q1/upstream p50" in d for d in diags))
        self.assertEqual(self.run_compare(self.base(), rep).returncode, 1)


if __name__ == "__main__":
    unittest.main()
