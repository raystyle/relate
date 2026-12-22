import unittest

from perf_det_fixtures import query, report, run_script


def compare(cmd, base, head):
    return run_script("perf_det_compare.py", [cmd], [base, head])


class Compare(unittest.TestCase):
    def test_equal_counts_pass_the_improvement_check(self):
        self.assertEqual(compare("improvement-only", report(), report())[0], 0)

    def test_a_drop_is_an_improvement_and_passes(self):
        code, out = compare("improvement-only", report(), report(query(allocs=99)))
        self.assertEqual(code, 0)
        self.assertIn("improvement", out)

    def test_one_regressed_metric_refuses_even_beside_an_improvement(self):
        code, out = compare("improvement-only", report(), report(query(allocs=50, alloc_bytes=5001)))
        self.assertEqual(code, 1)
        self.assertIn("alloc_bytes", out)

    def test_a_single_extra_allocation_is_a_regression(self):
        self.assertEqual(compare("improvement-only", report(), report(query(db_hits=11)))[0], 1)

    def test_report_mode_never_fails_on_a_count(self):
        self.assertEqual(compare("report", report(), report(query(allocs=1000)))[0], 0)

    def test_other_platform_build_or_changed_query_is_not_comparable(self):
        self.assertEqual(compare("improvement-only", report(), report(os="macos"))[0], 2)
        self.assertEqual(compare("improvement-only", report(), report(build="debug"))[0], 2)
        self.assertEqual(compare("report", report(), report(query(query_sha256="bb")))[0], 2)

    def test_a_changed_row_count_is_never_an_improvement(self):
        # Fewer rows with fewer allocations is a changed answer, not a win.
        code, out = compare("improvement-only", report(), report(query(rows=0, allocs=1)))
        self.assertEqual(code, 2)
        self.assertIn("row count changed", out)

    def test_a_report_missing_a_comparability_key_is_not_comparable(self):
        truncated = report()
        del truncated["build"]
        code, out = compare("improvement-only", report(), truncated)
        self.assertEqual(code, 2)
        self.assertIn("'build'", out)

    def test_a_repeated_query_id_is_not_comparable(self):
        dup = report(query(), query(allocs=1))
        code, out = compare("improvement-only", report(), dup)
        self.assertEqual(code, 2)
        self.assertIn("twice", out)

    def test_a_corrupt_report_is_refused_the_same_way_in_both_scripts(self):
        code, out = compare("report", report(), "{not json")
        self.assertEqual((code, "not valid JSON" in out), (2, True))

    def test_a_query_entry_missing_a_field_is_not_comparable(self):
        bad = report()
        del bad["queries"][0]["allocs"]
        code, out = compare("report", report(), bad)
        self.assertEqual((code, "no ['allocs']" in out), (2, True))

    def test_an_unknown_command_is_a_usage_error(self):
        self.assertEqual(compare("freeze", report(), report())[0], 2)


if __name__ == "__main__":
    unittest.main()
