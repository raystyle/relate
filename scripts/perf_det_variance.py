#!/usr/bin/env python3
"""The zero-variance table of ADR-0992: N `perf-det` reports of the same tree.

  perf_det_variance.py RUN1.json RUN2.json ... 

Prints one line per query and metric that took more than one value across
the runs (none when the counts are exact), a verdict line, and appends the
same to $GITHUB_STEP_SUMMARY when set. Exit 0 when every count is
identical in every run, 1 when any moved, 2 on fewer than two reports or
reports that are not of the same platform and queries.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

from perf_det_compare import METRICS, NotComparable, by_qid, check_comparable, load  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
from step_summary import append_step_summary  # noqa: E402


def table(reports: list[dict]) -> tuple[list[str], bool]:
    first = reports[0]
    for r in reports[1:]:
        check_comparable(first, r)
    by = [by_qid(r) for r in reports]
    for qid, q in by[0].items():
        for other in by[1:]:
            if other.keys() != by[0].keys() or other[qid]["query_sha256"] != q["query_sha256"]:
                raise NotComparable("the reports carry different queries")
    lines = []
    for qid, q in by[0].items():
        for metric in METRICS:
            seen = sorted({b[qid][metric] for b in by})
            if len(seen) > 1:
                lines.append(f"| q{qid} | {metric} | {len(seen)} | {seen[0]} .. {seen[-1]} |")
    head = f"{len(reports)} runs on {first['os']}/{first['arch']}, {len(first['queries'])} queries, {len(METRICS)} exact metrics each: "
    if not lines:
        return [head + "**zero variance** (every count identical in every run)."], True
    body = ["| query | metric | distinct values | range |", "|---|---|---:|---|"] + lines
    return [head + f"**{len(lines)} count(s) moved**.", ""] + body, False


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("reports", nargs="+")
    args = p.parse_args(argv)
    if len(args.reports) < 2:
        print("perf-det: need at least two reports", file=sys.stderr)
        return 2
    try:
        lines, exact = table([load(f) for f in args.reports])
    except NotComparable as err:
        print(f"perf-det: not comparable: {err}", file=sys.stderr)
        return 2
    text = "\n".join(lines) + "\n"
    print(text, end="")
    append_step_summary("## perf-det zero-variance table\n\n" + text)
    return 0 if exact else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
