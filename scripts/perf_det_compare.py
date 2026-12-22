#!/usr/bin/env python3
"""Compare two `perf-det` reports of exact work counts (ADR-0992).

  perf_det_compare.py report BASE HEAD
      Print (and append to $GITHUB_STEP_SUMMARY when set) a table of every
      exact metric that moved. Exit 0 when the reports are comparable,
      whatever moved: the report-only job never fails on a count.
  perf_det_compare.py improvement-only BASE HEAD
      The check behind the author-dispatched re-freeze: exit 0 only when no
      metric of HEAD is worse than BASE (equal or lower everywhere);
      exit 1 naming each regressed metric otherwise; exit 2 when the
      reports are not comparable.

The exact metrics are `allocs`, `alloc_bytes` and `db_hits` per query, each
compared with a threshold of zero: any difference is a difference. Reports
are comparable only for the same schema, workload, scale factor, operating
system, architecture, build kind and the same queries (by id, text hash
and row count: a changed answer is never an improvement).
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
from step_summary import append_step_summary  # noqa: E402

# The exact metrics are the fields of `counts::QueryCounts` (Rust).
METRICS = ("allocs", "alloc_bytes", "db_hits")
# Two reports are comparable only when every one of these is present and
# equal: a debug build counts orders of magnitude differently from release.
SAME = ("schema", "workload", "sf", "os", "arch", "build")


class NotComparable(Exception):
    pass


class Move(NamedTuple):
    qid: int
    metric: str
    base: int
    head: int

    @property
    def regressed(self) -> bool:
        return self.head > self.base


def load(path: str) -> dict:
    try:
        return json.loads(Path(path).read_text())
    except json.JSONDecodeError as err:
        raise NotComparable(f"{path} is not valid JSON: {err}") from err


def comparable_key(report: dict, key: str):
    if key not in report:
        raise NotComparable(f"the report has no {key!r}")
    return report[key]


def by_qid(report: dict) -> dict:
    """The report's queries by id; a repeated id is a malformed report."""
    out: dict = {}
    for q in comparable_key(report, "queries"):
        missing = [k for k in ("qid", "query_sha256", "rows", *METRICS) if k not in q]
        if missing:
            raise NotComparable(f"a query entry has no {missing}")
        if q["qid"] in out:
            raise NotComparable(f"q{q['qid']} appears twice in one report")
        out[q["qid"]] = q
    return out


def check_comparable(base: dict, head: dict) -> None:
    """Raise NotComparable unless the two reports measure the same thing."""
    for key in SAME:
        b, h = comparable_key(base, key), comparable_key(head, key)
        if b != h:
            raise NotComparable(f"{key} differs: {b!r} vs {h!r}")


def moves(base: dict, head: dict) -> list[Move]:
    """Every metric that differs. A changed query text or a changed row
    count means the answer changed, which is never an improvement."""
    check_comparable(base, head)
    b, h = by_qid(base), by_qid(head)
    if set(b) != set(h):
        raise NotComparable(f"query ids differ: {sorted(set(b) ^ set(h))}")
    out = []
    for qid in sorted(b):
        if b[qid]["query_sha256"] != h[qid]["query_sha256"]:
            raise NotComparable(f"q{qid} text changed")
        if b[qid]["rows"] != h[qid]["rows"]:
            raise NotComparable(f"q{qid} row count changed: {b[qid]['rows']} vs {h[qid]['rows']}")
        for metric in METRICS:
            if b[qid][metric] != h[qid][metric]:
                out.append(Move(qid, metric, b[qid][metric], h[qid][metric]))
    return out


def render(rows: list[Move]) -> str:
    if not rows:
        return "perf-det: every exact count equals the base's.\n"
    lines = ["| query | metric | base | head | change |", "|---|---|---:|---:|---|"]
    for m in rows:
        kind = "regression" if m.regressed else "improvement"
        lines.append(f"| q{m.qid} | {m.metric} | {m.base} | {m.head} | {kind} ({m.head - m.base:+d}) |")
    return "\n".join(lines) + "\n"


def cmd_report(rows: list[Move]) -> int:
    text = render(rows)
    print(text, end="")
    append_step_summary("## perf-det exact counts (report only)\n\n" + text)
    return 0


def cmd_improvement_only(rows: list[Move]) -> int:
    regressed = [m for m in rows if m.regressed]
    if regressed:
        print("perf-det: refusing the re-freeze, a metric got worse:", file=sys.stderr)
        print(render(regressed), file=sys.stderr, end="")
        return 1
    print(render(rows), end="")
    return 0


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    for name, func in (("report", cmd_report), ("improvement-only", cmd_improvement_only)):
        sp = sub.add_parser(name)
        sp.add_argument("base")
        sp.add_argument("head")
        sp.set_defaults(func=func)
    args = p.parse_args(argv)
    try:
        rows = moves(load(args.base), load(args.head))
    except NotComparable as err:
        print(f"perf-det: not comparable: {err}", file=sys.stderr)
        return 2
    return args.func(rows)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
