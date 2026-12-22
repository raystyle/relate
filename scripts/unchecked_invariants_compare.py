#!/usr/bin/env python3
"""Compare an unchecked-build test run with the committed by-design failures.

The weekly unchecked-invariants lane (ADR-0983, docs/testing/invariant-checks.md)
runs the tests with the switchable invariant checks compiled out. A few tests
assert that a check fires, so they fail by design; the list file names them.
This script reads the run's nextest JUnit file and the list, prints three
sorted sets and exits nonzero on a violation:

- unexpected: a test failed and is not on the list (reliance on a check);
- stale: a listed test passed, was skipped or is absent (the list only
  shrinks: an entry goes away together with the site's change, never because
  the test stopped failing);
- timeout: a test was killed by the per-test timeout (a check acting as a
  loop bound); a hang is never by design, listed or not.

A run with fewer tests than --min-tests, or none, is a violation too: an
empty or truncated run must never read as "no unexpected failures".

List file: one entry per line, `<binary-id> <test name>  # <reason>`; blank
lines and lines starting with `#` are comments. The reason is mandatory.

Exit codes: 0 the run matches the list, 1 a violation, 2 a bad input.

Usage: unchecked_invariants_compare.py --junit FILE --expected FILE [--min-tests N]
"""

from __future__ import annotations

import argparse
import sys
import remediation
import xml.etree.ElementTree as ET
from pathlib import Path

# nextest's JUnit spelling of a per-test timeout kill (`<failure type=...>`),
# observed from nextest 0.9.151; every other failure carries another type.
TIMEOUT_TYPE = "test timeout"


class InputError(Exception):
    """A malformed list or JUnit file (exit 2)."""


def parse_expected(text: str) -> dict[str, str]:
    """Map test id -> reason. A test id is `<binary-id> <test name>`."""
    entries: dict[str, str] = {}
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        ident, sep, reason = line.partition("#")
        ident, reason = ident.strip(), reason.strip()
        if not sep or not reason:
            raise InputError(f"line {number}: entry has no `# reason`: {raw!r}")
        if len(ident.split()) != 2:
            raise InputError(f"line {number}: want `<binary-id> <test name>`, got {ident!r}")
        ident = " ".join(ident.split())
        if ident in entries:
            raise InputError(f"line {number}: duplicate entry {ident!r}")
        entries[ident] = reason
    return entries


class Run:
    """The outcomes of one JUnit file, as sets of `<binary-id> <test name>`."""

    def __init__(self) -> None:
        self.passed: set[str] = set()
        self.failed: set[str] = set()
        self.timed_out: set[str] = set()
        self.skipped: set[str] = set()
        # Passed only on a retry: informational, a subset of `passed`.
        self.flaky: set[str] = set()

    @property
    def total(self) -> int:
        return len(self.passed | self.failed | self.timed_out | self.skipped)


def parse_junit(text: str) -> Run:
    try:
        root = ET.fromstring(text)
    except ET.ParseError as err:
        raise InputError(f"junit is not XML: {err}") from err
    run = Run()
    for case in root.iter("testcase"):
        name, binary = case.get("name"), case.get("classname")
        if not name or not binary:
            raise InputError(f"testcase without name/classname: {case.attrib!r}")
        ident = f"{binary} {name}"
        failures = case.findall("failure") + case.findall("error")
        if any(f.get("type") == TIMEOUT_TYPE for f in failures):
            run.timed_out.add(ident)
        elif failures:
            run.failed.add(ident)
        elif case.find("skipped") is not None:
            run.skipped.add(ident)
        else:
            run.passed.add(ident)
            if case.find("flakyFailure") is not None:
                run.flaky.add(ident)
    return run


def compare(run: Run, expected: dict[str, str], min_tests: int) -> tuple[list[str], list[str], list[str], list[str]]:
    """Return (unexpected, stale, timeouts, problems), each sorted."""
    unexpected = sorted(run.failed - expected.keys())
    stale = sorted(k for k in expected if k not in run.failed and k not in run.timed_out)
    timeouts = sorted(run.timed_out)
    problems: list[str] = []
    if run.total == 0:
        problems.append("the run holds no tests")
    elif run.total < min_tests:
        problems.append(f"the run holds {run.total} tests, fewer than --min-tests {min_tests}")
    return unexpected, stale, timeouts, problems


def report(run: Run, expected: dict[str, str], result: tuple[list[str], list[str], list[str], list[str]]) -> int:
    unexpected, stale, timeouts, problems = result
    confirmed = sorted(run.failed & expected.keys())
    print(f"tests: {run.total} (passed {len(run.passed)}, failed {len(run.failed)}, "
          f"timed out {len(run.timed_out)}, skipped {len(run.skipped)})")
    sections = [
        ("flaky (passed only on a retry, informational)", sorted(run.flaky)),
        ("expected failures, confirmed", confirmed),
        ("UNEXPECTED failures (not on the list)", unexpected),
        ("STALE entries (listed, but not failing: the list only shrinks, an entry goes with its site's change)", stale),
        ("TIMEOUTS (a check acting as a loop bound)", timeouts),
    ]
    for title, items in sections:
        print(f"{title}: {len(items)}")
        for item in items:
            print(f"  {item}")
    for problem in problems:
        print(f"PROBLEM: {problem}")
    failed = bool(unexpected or stale or timeouts or problems)
    if failed:
        remediation.emit(
            "unchecked-invariants lane",
            "ADR-0983: the build with invariant checks off must fail only where the committed list says it does; the list only shrinks.",
            "An unlisted failure is a real defect (the check was load-bearing): keep the check on there. A stale entry: delete it from scripts/unchecked-invariants-expected-failures.txt.",
            "never add a list entry to pass; a check that must stay on belongs outside the switchable set: ask the human driver.",
        )
    return 1 if failed else 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--junit", required=True, type=Path)
    parser.add_argument("--expected", required=True, type=Path)
    parser.add_argument("--min-tests", type=int, default=1)
    args = parser.parse_args(argv)
    try:
        expected = parse_expected(args.expected.read_text())
        run = parse_junit(args.junit.read_text())
    except (OSError, ValueError, InputError) as err:  # ValueError: not UTF-8
        print(f"error: {err}", file=sys.stderr)
        return 2
    return report(run, expected, compare(run, expected, args.min_tests))


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
