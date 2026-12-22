#!/usr/bin/env python3
"""scripts/process_metrics.py on recorded and hand-built replies (no network)."""
import datetime as dt
import json
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(__file__), ".."))
import process_metrics as pm  # noqa: E402

FIX = os.path.join(os.path.dirname(__file__), "fixtures", "process_metrics")
T0 = dt.datetime(2026, 12, 21, 10, 0, tzinfo=dt.timezone.utc)


def iso(minutes: float) -> str:
    return (T0 + dt.timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")


def run(i, minute, conclusion, sha=None, name="CI", attempt=1, done=None):
    return {"id": i, "name": name, "head_sha": sha or f"s{i}", "status": "completed", "conclusion": conclusion,
            "created_at": iso(minute), "updated_at": iso(done if done is not None else minute + 25), "run_attempt": attempt}


class Classify(unittest.TestCase):
    def test_cancelled_is_superseded_never_red(self):
        self.assertEqual(pm.classify("cancelled"), "superseded")
        self.assertEqual(pm.classify("failure"), "red")
        self.assertEqual(pm.classify("skipped"), "other")
        self.assertEqual(pm.classify(None), "other")


class WorkflowRates(unittest.TestCase):
    def test_red_flake_superseded_and_reattempt_are_counted_per_sha(self):
        runs = [
            run(1, 0, "failure", sha="a"), run(2, 5, "success", sha="a", attempt=2),   # flake, reattempted
            run(3, 10, "cancelled", sha="b"),                                            # superseded only
            run(4, 15, "failure", sha="c"),                                              # red, not a flake
            run(5, 20, "success", sha="d"),
        ]
        c = pm.workflow_rates(runs)["CI"]
        self.assertEqual((c["shas"], c["red"], c["flake"], c["superseded_only"], c["reattempted"]), (4, 2, 1, 1, 1))

    def test_a_run_still_in_progress_is_not_counted(self):
        r = run(1, 0, None)
        r["status"] = "in_progress"
        self.assertEqual(pm.workflow_rates([r]), {})


class MainCoverage(unittest.TestCase):
    def test_a_superseded_push_takes_the_next_completed_verdict(self):
        pushes = [run(1, 0, "cancelled", done=2), run(2, 10, "cancelled", done=12), run(3, 20, "success", done=45)]
        c = pm.main_coverage(pushes)
        self.assertEqual(c["outcomes"], {"superseded_pass": 2, "own_pass": 1})
        self.assertEqual(c["green_share"], 1.0)
        self.assertEqual(c["delay_min"]["max"], 45.0)

    def test_a_failing_verdict_reports_how_many_commits_it_covers(self):
        pushes = [run(1, 0, "cancelled"), run(2, 10, "cancelled"), run(3, 20, "failure"), run(4, 30, "success")]
        c = pm.main_coverage(pushes)
        self.assertEqual(c["commits_covered_per_failing_verdict"], [3])
        self.assertEqual(c["outcomes"], {"superseded_red": 2, "own_red": 1, "own_pass": 1})

    def test_the_newest_push_without_a_verdict_is_reported_not_graded(self):
        c = pm.main_coverage([run(1, 0, "success"), run(2, 10, "cancelled")])
        self.assertEqual(c["outcomes"]["no_verdict_yet"], 1)
        self.assertEqual(c["green_share"], 1.0)

    def test_no_pushes_is_an_empty_answer(self):
        c = pm.main_coverage([])
        self.assertIsNone(c["green_share"])
        self.assertEqual(c["commits_covered_per_failing_verdict"], [])


class JobStats(unittest.TestCase):
    def job(self, name, conclusion, start=0, end=10):
        return {"name": name, "conclusion": conclusion, "started_at": iso(start), "completed_at": iso(end)}

    def test_failures_in_a_cancelled_run_are_not_red_and_wall_is_of_passing_jobs(self):
        cancelled = (run(1, 0, "cancelled"), [self.job("CI gate", "failure", 0, 1)])
        ok = (run(2, 5, "success"), [self.job("Test (linux / a)", "success", 0, 14), self.job("Test (linux / b)", "success", 0, 10)])
        bad = (run(3, 9, "failure"), [self.job("Test (linux / a)", "failure", 0, 3)])
        s = pm.job_stats([cancelled, ok, bad])
        self.assertNotIn("CI gate", s)
        self.assertEqual((s["Test"]["sampled"], s["Test"]["red"]), (3, 1))
        self.assertEqual(s["Test"]["wall_p50_min"], 14.0)

    def test_a_skipped_job_is_counted_apart_and_never_timed(self):
        runs = [
            (run(1, 0, "success"), [self.job("Draft smoke", "skipped", 0, 0), self.job("Test (a)", "success", 0, 8)]),
            (run(2, 5, "success"), [self.job("Draft smoke", "skipped", 0, 0), self.job("Test (a)", "success", 0, 12)]),
        ]
        s = pm.job_stats(runs)
        self.assertEqual((s["Draft smoke"]["sampled"], s["Draft smoke"]["skipped"], s["Draft smoke"]["timed"]), (2, 2, 0))
        self.assertIsNone(s["Draft smoke"]["wall_p50_min"])
        self.assertEqual((s["Test"]["timed"], s["Test"]["skipped"]), (2, 0))

    def test_the_rendered_table_names_the_sample_and_marks_untimed_jobs_n_a(self):
        runs = [(run(1, 0, "success"), [self.job("Draft smoke", "skipped", 0, 0), self.job("Test (a)", "success", 0, 8)])]
        sample = {"red_runs": 0, "passing_runs": 1, "completed_runs": 217}
        jobs = pm.job_stats(runs)
        side = {"coverage": {}, "sample": sample, "jobs": jobs}
        m = {"window_days": 7, "generated_at": "t", "notes": [], "not_in_v1": [], "ci_main": side, "ci_pull_request": side,
             "workflows_main": {}, "prs": {"merged": 0, "total_min_p50": None, "total_min_p90": None, "stages": []}}
        m["ci_main"] = dict(side, coverage={"pushes": 0, "outcomes": {}, "green_share": None, "delay_min": {}, "commits_covered_per_failing_verdict": []})
        text = pm.render(m)
        self.assertIn("the newest 0 red + 1 passing of 217 completed runs", text)
        self.assertIn("never a rate", text)
        self.assertIn("| Draft smoke | 1 | 0 | 1 | 0 | n/a | n/a |", text)
        self.assertIn("| Test | 1 | 0 | 0 | 1 | 8.0 | 8.0 |", text)


class PrStages(unittest.TestCase):
    def test_a_recorded_pr_gives_ordered_stage_durations(self):
        fx = json.load(open(os.path.join(FIX, "pr_2375.json")))
        s = pm.pr_stages(fx["pull"], fx["timeline"], fx["check_runs"])
        durations = [v for v in s["stage_min"].values() if v is not None]
        self.assertTrue(all(d >= 0 for d in durations))
        self.assertAlmostEqual(sum(durations), s["total_min"], delta=0.2)
        self.assertEqual(set(s["stage_min"]), set(pm.STAGES[1:]))

    def test_a_milestone_reached_early_costs_zero_and_a_missing_one_is_na(self):
        pr = {"number": 7, "created_at": iso(0), "merged_at": iso(100)}
        timeline = [{"event": "ready_for_review", "created_at": iso(10)},
                    {"event": "head_ref_force_pushed", "created_at": iso(30)}]
        checks = [{"name": pm.FULL_GATE, "conclusion": "success", "completed_at": iso(40)},
                  {"name": "rust-review / review", "conclusion": "success", "completed_at": iso(20)},
                  {"name": "security-review / review", "conclusion": "success", "completed_at": iso(25)}]
        s = pm.pr_stages(pr, timeline, checks)
        self.assertIsNone(s["stage_min"]["fast_gate_green"])          # no draft gate on the merged head
        self.assertEqual(s["stage_min"]["ready_for_review"], 10.0)
        self.assertEqual(s["stage_min"]["full_matrix_green"], 30.0)
        self.assertEqual(s["stage_min"]["bot_reviews_done"], 0.0)     # finished before the matrix
        self.assertEqual(s["stage_min"]["merged"], 60.0)
        self.assertEqual(s["head_changes"]["full_matrix_green"], 1)   # the push at 30 is inside ready..full

    def test_a_pr_never_draft_is_ready_when_opened(self):
        pr = {"number": 8, "created_at": iso(0), "merged_at": iso(30)}
        s = pm.pr_stages(pr, [], [{"name": pm.FULL_GATE, "conclusion": "success", "completed_at": iso(20)}])
        self.assertEqual(s["stage_min"]["ready_for_review"], 0.0)

    def test_only_the_first_green_gate_counts(self):
        checks = [{"name": pm.FULL_GATE, "conclusion": "failure", "completed_at": iso(5)},
                  {"name": pm.FULL_GATE, "conclusion": "success", "completed_at": iso(9)},
                  {"name": pm.FULL_GATE, "conclusion": "success", "completed_at": iso(7)}]
        self.assertEqual(pm.first_green(checks, pm.FULL_GATE), pm.ts(iso(7)))


class Paging(unittest.TestCase):
    def test_a_page_entirely_older_than_the_window_ends_the_walk(self):
        seen = []

        def fetch(path):
            seen.append(path)
            return pm.Reply(200, [{"updated_at": iso(-10)}] * pm.PAGE)
        pm.paged(fetch, "pulls?state=closed", stop=lambda items: all(pm.ts(p["updated_at"]) < T0 for p in items))
        self.assertEqual(len(seen), 1)

    def test_a_short_page_ends_the_walk_and_a_failed_page_raises(self):
        self.assertEqual(pm.paged(lambda p: pm.Reply(200, [1, 2]), "x"), [1, 2])
        with self.assertRaises(pm.ReadFailed):
            pm.paged(lambda p: pm.Reply(500, None, "HTTP 500"), "x")


class Collect(unittest.TestCase):
    def fake(self, fail_on=None):
        fx = json.load(open(os.path.join(FIX, "pr_2375.json")))
        merged_at = fx["pull"]["merged_at"]
        runs = [run(1, 0, "cancelled"), run(2, 30, "success")]
        jobs = {"jobs": [{"name": "Lint", "conclusion": "success", "started_at": iso(0), "completed_at": iso(5)}]}

        def fetch(path):
            if fail_on and fail_on in path:
                return pm.Reply(403, None, "HTTP 403")
            if path.startswith("actions/workflows/ci.yml/runs"):
                return pm.Reply(200, {"workflow_runs": runs})
            if path.startswith("actions/runs?"):
                return pm.Reply(200, {"workflow_runs": runs})
            if "/jobs" in path:
                return pm.Reply(200, jobs)
            if path.startswith("pulls?"):
                return pm.Reply(200, [{"number": 2375, "merged_at": merged_at, "updated_at": merged_at}])
            if path.startswith("pulls/2375"):
                return pm.Reply(200, fx["pull"])
            if path.startswith("issues/2375/timeline"):
                return pm.Reply(200, fx["timeline"])
            if "/check-runs" in path:
                return pm.Reply(200, {"check_runs": fx["check_runs"]})
            raise AssertionError(f"unexpected read {path}")
        return fetch, pm.ts(merged_at) + dt.timedelta(days=1)

    def test_a_full_collection_writes_json_and_markdown(self):
        fetch, now = self.fake()
        with tempfile.TemporaryDirectory() as out:
            self.assertEqual(pm.main(["--out", out], fetch=fetch, now=now), 0)
            m = json.load(open(os.path.join(out, "metrics.json")))
            md = open(os.path.join(out, "metrics.md")).read()
        self.assertEqual(m["schema"], pm.SCHEMA)
        self.assertEqual(m["ci_main"]["coverage"]["outcomes"], {"superseded_pass": 1, "own_pass": 1})
        self.assertEqual(m["prs"]["merged"], 1)
        self.assertIn("## Main coverage (M4)", md)
        self.assertIn("#2375", md)

    def test_an_unreadable_endpoint_fails_the_run_naming_it_never_zeroes_a_metric(self):
        fetch, now = self.fake(fail_on="check-runs")
        with tempfile.TemporaryDirectory() as out:
            self.assertEqual(pm.main(["--out", out], fetch=fetch, now=now), 2)
            self.assertFalse(os.path.exists(os.path.join(out, "metrics.json")))

    def test_a_missing_token_is_exit_2(self):
        old = os.environ.pop("GITHUB_TOKEN", None)
        try:
            self.assertEqual(pm.main(["--out", tempfile.mkdtemp()]), 2)
        finally:
            if old is not None:
                os.environ["GITHUB_TOKEN"] = old


if __name__ == "__main__":
    unittest.main()
