#!/usr/bin/env python3
"""Compare a query-latency report against the frozen envelope (ADR-0245).

Hard failures, independent of environment class: any query not ok
(wrong answer, error, timeout — the answer gate is ADR-0243's), a missing
qid/profile or required field (status, engine stats, peak RSS) in the
report, or a report schema the envelope does not know.

A db_hits band runs in every class (the count is deterministic, so it
needs no matching environment): per (qid, index profile), report db_hits <=
max(DB_HITS_RATIO x envelope, envelope + DB_HITS_FLOOR); an envelope entry
without db_hits is skipped until the next freeze.

Latency and memory bands run only when the `environment` classes match
(ADR-0071): per (qid, index profile), engine p50 <= max(P50_RATIO x
envelope p50, envelope p50 + P50_FLOOR_MS); across the run, peak RSS <=
RSS_RATIO x envelope. A class mismatch is INCOMPATIBLE: hard fail in
GitHub Actions (CI_COMPARE=1), local `make gate` skips the perf bands and
still enforces the hard failures.

The 0.5 ms floor (ADR-0245) is chosen so a 10x regression of a
sub-millisecond query fails: 0.17 ms -> 1.7 ms is a 10x jump that a
millisecond-scale allowance would swallow.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import sys
from pathlib import Path

# The ADR-0071 environment-class model, exactly once (the shared module
# the loadtest compares import too): the canonical field-level mismatch
# walk decides the class gate.
_ENV = Path(__file__).resolve().parent / "loadtest_env.py"
_env_spec = importlib.util.spec_from_file_location("loadtest_env", _ENV)
_env = importlib.util.module_from_spec(_env_spec)
_env_spec.loader.exec_module(_env)  # type: ignore[union-attr]

sys.path.insert(0, str(Path(__file__).resolve().parent / "lib"))
import gate_guard  # noqa: E402

# The p50 band factor: measured p50 must stay within this multiple of the
# envelope's worst-of-N p50 (plus the absolute floor below). 3.0, not the
# ADR-0245 text's 1.5: the envelope is frozen by the freeze workflow on a
# quiet host, while the per-PR compare runs inside the full CI matrix,
# where concurrent jobs contend for the same physical host's cores and a
# CFS-quota'd 2-vCPU container sees less real CPU (the maiden gated run
# measured up to 2.5x on the CPU-bound queries — the ADR-0245 later
# reference records the widening). The ratchet's purpose is unaffected:
# the catastrophic plan-change class it exists for (q3: 0.03ms -> 78ms)
# is thousands of times over any of these bands.
P50_RATIO = float(os.environ.get("QUERY_LATENCY_P50_RATIO", "3.0"))
P50_FLOOR_MS = float(os.environ.get("QUERY_LATENCY_P50_FLOOR_MS", "0.5"))
RSS_RATIO = float(os.environ.get("QUERY_LATENCY_RSS_RATIO", "1.15"))
# The store-read ratchet: db_hits is deterministic, so this band is tight
# (5%) and carries a small absolute floor so a tiny query does not flap on
# a one-read plan change. A decrease always passes.
DB_HITS_RATIO = float(os.environ.get("QUERY_LATENCY_DB_HITS_RATIO", "1.05"))
DB_HITS_FLOOR = int(os.environ.get("QUERY_LATENCY_DB_HITS_FLOOR", "64"))


def load(path: Path) -> dict:
    return json.loads(path.read_text())


def band_ceiling(envelope: float, ratio: float, floor: float) -> float:
    """The one band formula (ADR-0245): max(ratio x envelope, envelope + floor)."""
    return max(ratio * envelope, envelope + floor)


def band_failures(base: dict, rep: dict, *, value_of, envelope_key, ratio, floor, message) -> list[str]:
    """The one band loop: per (qid, index profile) of the envelope, the
    report's value against `band_ceiling` of the envelope's `envelope_key`
    number. An envelope entry without that key (frozen before the field
    existed; `gate_guard.number_at` is None only for an absent key) is
    skipped. hard_failures already refused a report missing any envelope key
    and any present non-numeric envelope value, so the lookups are total
    here; a broken call order raises."""
    diags: list[str] = []
    for key in sorted(base):
        env = gate_guard.number_at(base[key], envelope_key)
        if env is None:
            continue
        value = value_of(rep[key])
        allowed = band_ceiling(env, ratio, floor)
        if value > allowed:
            diags.append(message(key, value, allowed, env))
    return diags


def _report_failures(report: dict, rep: dict) -> list[str]:
    """Per-query answer and required-field diagnostics of the report."""
    diags: list[str] = []
    for key, q in rep.items():
        if q.get("status") is None:
            diags.append(f"{gate_guard.query_label(key)} missing status")
        elif q["status"] != "ok":
            diags.append(
                f"{gate_guard.query_label(key)} not ok: {q['status']} {q.get('detail') or ''}"
            )
        if not gate_guard.is_number((q.get("engine") or {}).get("p50_ns")):
            diags.append(f"{gate_guard.query_label(key)} missing or non-numeric engine.p50_ns")
        if not gate_guard.is_count(q.get("db_hits")):
            diags.append(f"{gate_guard.query_label(key)} missing db_hits")
    if not gate_guard.is_number(report.get("peak_rss_bytes")):
        diags.append("report missing or non-numeric peak_rss_bytes")
    return diags


def _envelope_failures(baseline: dict, base: dict, rep: dict) -> list[str]:
    """Coverage of the envelope's keys by the report, and the envelope's own
    required fields (run level and per entry)."""
    diags: list[str] = []
    # Absent envelope peak RSS is a legacy envelope (skipped); present and
    # not a number is a corrupted one.
    if "peak_rss_bytes" in baseline and not gate_guard.is_number(baseline["peak_rss_bytes"]):
        diags.append("envelope has non-numeric peak_rss_bytes")
    for key in sorted(base):
        if key not in rep:
            diags.append(f"{gate_guard.query_label(key)} missing from the report")
        if not gate_guard.is_number(base[key].get("p50_ms")):
            diags.append(f"{gate_guard.query_label(key)} envelope entry missing or non-numeric p50_ms")
        # Absent db_hits is a legacy entry (skipped); present and not a
        # number is a corrupted one.
        if "db_hits" in base[key] and not gate_guard.is_count(base[key]["db_hits"]):
            diags.append(f"{gate_guard.query_label(key)} envelope entry has non-numeric db_hits")
    return diags


def _schema_failures(baseline: dict, report: dict) -> list[str]:
    diags: list[str] = []
    if baseline.get("schema_version") != 1:
        diags.append(f"unknown envelope schema_version {baseline.get('schema_version')}")
    # The report's own schema (report.rs SCHEMA, bumped when a field
    # changes meaning or disappears): an envelope is meaningless across
    # a report-schema bump, in both directions.
    if report.get("schema") != 1:
        diags.append(f"unknown report schema {report.get('schema')}")
    return diags


def hard_failures(baseline: dict, report: dict, rep: dict, base: dict) -> list[str]:
    """The unconditional layer: answers, coverage, required fields on
    both sides, both schemas. Judged in every environment class — a
    malformed report or envelope fails loudly, never passes on defaults
    (the no-silent-fallbacks rule)."""
    return (
        _report_failures(report, rep)
        + _envelope_failures(baseline, base, rep)
        + _schema_failures(baseline, report)
    )


def bands(base: dict, rep: dict) -> list[str]:
    """The class-gated layer: per-query p50 bands (ADR-0245). Runs only
    on a clean, class-matched pair — the callers gate it."""
    return band_failures(
        base,
        rep,
        value_of=lambda q: q["engine"]["p50_ns"] / 1e6,
        envelope_key="p50_ms",
        ratio=P50_RATIO,
        floor=P50_FLOOR_MS,
        message=lambda key, p50, allowed, env: (
            f"{gate_guard.query_label(key)} p50 {p50:.3f} ms > {allowed:.3f} ms "
            f"(envelope {env:.3f} ms; ADR-0245 bands)"
        ),
    )


def db_hits_bands(base: dict, rep: dict) -> list[str]:
    """The store-read ratchet: per query, report db_hits <= max(DB_HITS_RATIO
    x envelope, envelope + DB_HITS_FLOOR). db_hits is deterministic for a
    fixed graph and plan, so this layer is not class-gated: it judges every
    environment. An envelope entry frozen before the field existed carries
    no db_hits and is skipped until the next freeze."""
    return band_failures(
        base,
        rep,
        value_of=lambda q: q["db_hits"],
        envelope_key="db_hits",
        ratio=DB_HITS_RATIO,
        floor=DB_HITS_FLOOR,
        message=lambda key, hits, allowed, env: (
            f"{gate_guard.query_label(key)} db_hits {hits} > {allowed:.0f} "
            f"(envelope {env}; ADR-0245 store-read band)"
        ),
    )


def verdict(
    baseline: dict,
    report: dict,
    warn_on_different_cpu: bool = False,
) -> tuple[str, list[str]]:
    """The one public verdict layer: (status, diagnostics). Builds the
    keyed views, then runs the layers in order: the hard-failure layer
    (unconditional — a hard failure wins every status, answers are judged
    in every class), the store-read band (db_hits is deterministic, so it
    is class-independent and also unconditional), the class gate, and
    last the p50 and memory bands on a clean, matched pair. Status is
    `ok`, `fail`, `warn`, or `incompatible` (class mismatch: the p50 and memory
    bands skipped, hard failures and the store-read band already
    judged)."""
    rep, rep_dups = gate_guard.keyed(report.get("queries") or [], "report")
    base, base_dups = gate_guard.keyed(baseline.get("queries") or [], "envelope")
    diags = rep_dups + base_dups + hard_failures(baseline, report, rep, base)
    if diags:
        return "fail", diags
    diags = db_hits_bands(base, rep)
    if diags:
        return "fail", diags
    # Class gate (ADR-0071), through the canonical field-level walk
    # (loadtest_env.environment_mismatches): a mismatch skips the bands
    # (INCOMPATIBLE in Actions) but never softens a hard failure above.
    if _env.environment_mismatches(baseline.get("environment"), report.get("environment")):
        return "incompatible", []

    cpu_match = _env.compare_cpu_models(baseline, report)
    p50_failures = bands(base, rep)
    env_rss = gate_guard.number_at(baseline, "peak_rss_bytes")
    rss = gate_guard.number_at(report, "peak_rss_bytes")
    if env_rss is not None and rss is not None and rss > RSS_RATIO * env_rss:
        diags.append(f"peak RSS {rss} > {RSS_RATIO}x {env_rss}")

    if cpu_match.is_mismatch:
        warn_msg = f"WARNING: {cpu_match.warning_message}"
        if warn_on_different_cpu:
            warnings = [warn_msg]
            for d in p50_failures:
                warnings.append(f"WARNING: {d} (different CPUs; timing regression not failed)")
            if diags:
                return "fail", diags + warnings
            return "warn", warnings
        # Fail-closed default: prominent warning banner always printed, but timing regressions FAIL the gate
        diags.insert(0, warn_msg)

    diags.extend(p50_failures)
    if diags:
        return "fail", diags
    if cpu_match.is_mismatch:
        return "warn", [f"WARNING: {cpu_match.warning_message}"]
    return "ok", []


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--baseline", required=True, type=Path)
    ap.add_argument("--report", required=True, type=Path)
    ap.add_argument(
        "--warn-on-different-cpu",
        action="store_true",
        default=os.environ.get("QUERY_LATENCY_WARN_ON_DIFFERENT_CPU", "0") == "1",
        help="demote cross-CPU latency p50 regressions to warnings instead of failing the gate",
    )
    args = ap.parse_args()

    status, diags = verdict(
        load(args.baseline), load(args.report), warn_on_different_cpu=args.warn_on_different_cpu
    )
    for d in diags:
        print(f"compare-query-latency: {d}", file=sys.stderr)
    if status == "fail":
        return 1
    if status == "incompatible":
        print(
            "compare-query-latency: environment class mismatch (ADR-0071): "
            "latency and memory bands skipped; answers still judged.",
            file=sys.stderr,
        )
        return 1 if _env.in_github_actions() else 0
    print("compare-query-latency: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
