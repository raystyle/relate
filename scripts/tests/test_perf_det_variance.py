import unittest

from perf_det_fixtures import query, report, run_script


def variance(docs):
    return run_script("perf_det_variance.py", [], docs)


class Variance(unittest.TestCase):
    def test_identical_runs_are_zero_variance(self):
        code, out = variance([report()] * 10)
        self.assertEqual(code, 0)
        self.assertIn("zero variance", out)

    def test_one_moved_count_in_ten_runs_fails_and_names_it(self):
        code, out = variance([report()] * 9 + [report(query(allocs=102))])
        self.assertEqual(code, 1)
        self.assertIn("allocs", out)

    def test_a_single_report_or_mixed_platforms_are_refused(self):
        self.assertEqual(variance([report()])[0], 2)
        self.assertEqual(variance([report(), report(os="macos")])[0], 2)

    def test_a_corrupt_report_is_named_as_such_not_as_incomparable(self):
        code, out = variance([report(), "{not json"])
        self.assertEqual(code, 2)
        self.assertIn("not valid JSON", out)


if __name__ == "__main__":
    unittest.main()
