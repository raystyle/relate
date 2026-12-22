#!/usr/bin/env python3
"""Print where a nextest run's time went, from its JUnit file.

Usage: scripts/nextest_timing_report.py JUNIT_XML [--top N]

Per test binary (a JUnit testsuite) the sum of its tests' seconds, and the
slowest individual tests. The sum is CPU-shaped, not wall: nextest runs tests
in parallel, so the sums add up to more than the run's wall time. They rank
binaries and tests; the wall split between compile and run is the stage
timing record's.
"""
from __future__ import annotations

import argparse
import sys
import xml.etree.ElementTree as ET


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("junit")
    parser.add_argument("--top", type=int, default=15)
    args = parser.parse_args(argv)
    root = ET.parse(args.junit).getroot()
    suites: list[tuple[float, str, int]] = []
    tests: list[tuple[float, str]] = []
    for suite in root.iter("testsuite"):
        name = suite.get("name", "?")
        cases = list(suite.iter("testcase"))
        total = sum(float(case.get("time", "0")) for case in cases)
        suites.append((total, name, len(cases)))
        tests.extend((float(case.get("time", "0")), f"{name} {case.get('name', '?')}") for case in cases)
    print(f"{len(suites)} test binaries, {len(tests)} tests, {sum(t for t, _, _ in suites):.0f} s of test time (summed across parallel tests)")
    print(f"-- slowest {args.top} binaries (summed test seconds)")
    for total, name, count in sorted(suites, reverse=True)[: args.top]:
        print(f"{total:8.1f}  {count:5d} tests  {name}")
    print(f"-- slowest {args.top} tests")
    for seconds, name in sorted(tests, reverse=True)[: args.top]:
        print(f"{seconds:8.1f}  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
