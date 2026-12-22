#!/usr/bin/env python3
"""Weekly process metrics from data GitHub already has: is each gate working?

Read-only. Standard library only. Writes metrics.json (schema-versioned) and
metrics.md into --out; commits nothing. Every GET goes through an injectable
fetcher, so the tests run on recorded replies.

Metrics (docs/testing/process-metrics.md has the sources and the reasoning):
  M1/M2  per workflow and per job: red rate and flake rate, on main (push runs)
         and on pull requests; a cancelled run is `superseded`, never red
  M3     per job: p50/p90 wall time of successful runs
  M4     main coverage: did the next completed run, which contains the commit,
         pass; time from push to that verdict; commits covered per failing verdict
  M5/M6  per merged PR: stage durations and head changes per stage, derived from
         the timeline and check runs (no labels)
  M10    share of runs that are re-attempts

Usage:  python3 scripts/process_metrics.py [--days N] [--out DIR] [--repo OWNER/NAME]
Env:    GITHUB_TOKEN (read), GITHUB_REPOSITORY, GITHUB_API_URL
Exit:   0 written; 2 a required read failed (the output says which)
"""
from __future__ import annotations

import argparse
import collections
import datetime as dt
import http.client
import json
import os
import statistics
import sys
import time
import urllib.parse
from dataclasses import dataclass
from typing import Callable

SCHEMA = 2
PAGE = 100
FAST_GATE = "CI gate (draft)"
FULL_GATE = "CI gate"
BOT_CHECKS = ("rust-review / review", "security-review / review", "stellar-review / review")
CI_WORKFLOW = "ci.yml"


@dataclass(frozen=True)
class Reply:
    code: int
    body: object
    error: str = ""


Fetch = Callable[[str], Reply]


class ReadFailed(Exception):
    pass


def urllib_fetch(api: str, repo: str, token: str) -> Fetch:
    """One keep-alive connection: a TLS handshake per call dominated the run time."""
    parts = urllib.parse.urlparse(api)
    headers = {"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json",
               "X-GitHub-Api-Version": "2022-11-28", "User-Agent": "relate-process-metrics"}
    conn: list[http.client.HTTPSConnection | None] = [None]

    def fetch(path: str) -> Reply:
        for attempt in (1, 2):
            try:
                if conn[0] is None:
                    conn[0] = http.client.HTTPSConnection(parts.netloc, timeout=30)
                conn[0].request("GET", f"{parts.path}/repos/{repo}/{path}", headers=headers)
                resp = conn[0].getresponse()
                raw = resp.read()
                if resp.status != 200:
                    return Reply(resp.status, None, f"HTTP {resp.status}")
                return Reply(200, json.loads(raw))
            except (http.client.HTTPException, OSError, json.JSONDecodeError) as err:
                conn[0] = None
                if attempt == 2:
                    return Reply(0, None, str(err))
        return Reply(0, None, "unreachable")
    return fetch


def get(fetch: Fetch, path: str) -> object:
    reply = fetch(path)
    if reply.code != 200:
        raise ReadFailed(f"{path}: {reply.error or reply.code}")
    return reply.body


def paged(fetch: Fetch, path: str, key: str | None = None, stop: Callable[[list], bool] | None = None) -> list:
    """All pages of a list endpoint (`key` names the array in an object body);
    `stop(page_items)` ends the walk early (a list sorted newest first)."""
    sep = "&" if "?" in path else "?"
    out: list = []
    for page in range(1, 60):
        body = get(fetch, f"{path}{sep}per_page={PAGE}&page={page}")
        items = body[key] if key else body
        out += items
        if len(items) < PAGE or (stop is not None and stop(items)):
            return out
    raise ReadFailed(f"{path}: more than 59 pages")


def ts(value: str) -> dt.datetime:
    return dt.datetime.fromisoformat(value.replace("Z", "+00:00"))


def minutes(a: dt.datetime, b: dt.datetime) -> float:
    return (b - a).total_seconds() / 60


def pct(values: list[float], p: float) -> float | None:
    if not values:
        return None
    s = sorted(values)
    return round(s[min(len(s) - 1, int(p * len(s)))], 1)


def classify(conclusion: str | None) -> str:
    """`superseded` is a cancelled run (cancel-on-push); only `failure` is red."""
    return {"success": "pass", "failure": "red", "cancelled": "superseded"}.get(conclusion or "", "other")


# ---- M1, M2, M10: per workflow --------------------------------------------

def workflow_rates(runs: list[dict]) -> dict:
    by: dict[tuple[str, str], list[dict]] = collections.defaultdict(list)
    for run in runs:
        if run["status"] == "completed":
            by[(run["name"], run["head_sha"])].append(run)
    out: dict[str, collections.Counter] = collections.defaultdict(collections.Counter)
    for (name, _sha), group in by.items():
        group.sort(key=lambda r: r["created_at"])
        kinds = [classify(r["conclusion"]) for r in group]
        c = out[name]
        c["shas"] += 1
        c["red"] += "red" in kinds
        c["superseded_only"] += set(kinds) == {"superseded"}
        c["flake"] += kinds[0] == "red" and "pass" in kinds[1:]
        c["reattempted"] += any(r.get("run_attempt", 1) > 1 for r in group)
    return {n: dict(c) for n, c in sorted(out.items())}


# ---- M4: main coverage -----------------------------------------------------

def main_coverage(runs: list[dict]) -> dict:
    """Per main push: the first completed run at or after it that passed or
    failed contains it (history on main is linear), so that run is its verdict."""
    pushes = sorted((r for r in runs if r["status"] == "completed"), key=lambda r: r["created_at"])
    verdicts = [i for i, r in enumerate(pushes) if classify(r["conclusion"]) in ("pass", "red")]
    outcomes: collections.Counter = collections.Counter()
    delays: list[float] = []
    covered: dict[int, int] = collections.Counter()
    for i, run in enumerate(pushes):
        v = next((j for j in verdicts if j >= i), None)
        if v is None:
            outcomes["no_verdict_yet"] += 1
            continue
        own = "own" if v == i else "superseded"
        outcomes[f"{own}_{classify(pushes[v]['conclusion'])}"] += 1
        delays.append(minutes(ts(run["created_at"]), ts(pushes[v]["updated_at"])))
        covered[v] += 1
    failing = sorted(covered[v] for v in covered if classify(pushes[v]["conclusion"]) == "red")
    graded = sum(n for k, n in outcomes.items() if k != "no_verdict_yet")
    green = outcomes["own_pass"] + outcomes["superseded_pass"]
    return {
        "pushes": len(pushes), "outcomes": dict(outcomes),
        "green_share": round(green / graded, 4) if graded else None,
        "delay_min": {"p50": pct(delays, .5), "p90": pct(delays, .9), "p99": pct(delays, .99), "max": pct(delays, 1.0)},
        "commits_covered_per_failing_verdict": failing,
    }


# ---- M1, M3: per job -------------------------------------------------------

def job_stats(jobs_by_run: list[tuple[dict, list[dict]]]) -> dict:
    """Per job name, over the sampled runs only (so `red` is a count in a
    red-heavy sample, never a rate). A skipped job is counted apart and has
    no wall time; the percentiles are over timed passing runs, `timed` is
    their n. A cancelled run's aggregate gate job reports failure without
    any lane being red, so a cancelled run is not read at all."""
    stats: dict[str, dict] = {}
    for run, jobs in jobs_by_run:
        if classify(run["conclusion"]) == "superseded":
            continue
        for job in jobs:
            name = job["name"].split(" (")[0]
            s = stats.setdefault(name, {"sampled": 0, "red": 0, "skipped": 0, "wall": []})
            s["sampled"] += 1
            if job["conclusion"] == "skipped":
                s["skipped"] += 1
                continue
            kind = classify(job["conclusion"])
            s["red"] += kind == "red"
            if kind == "pass" and job.get("started_at") and job.get("completed_at"):
                s["wall"].append(minutes(ts(job["started_at"]), ts(job["completed_at"])))
    return {
        n: {"sampled": s["sampled"], "red": s["red"], "skipped": s["skipped"], "timed": len(s["wall"]),
            "wall_p50_min": pct(s["wall"], .5), "wall_p90_min": pct(s["wall"], .9)}
        for n, s in sorted(stats.items())
    }


# ---- M5, M6: per PR stages -------------------------------------------------

STAGES = ("opened", "fast_gate_green", "ready_for_review", "full_matrix_green", "bot_reviews_done", "merged")


def first_green(checks: list[dict], name: str) -> dt.datetime | None:
    times = [ts(c["completed_at"]) for c in checks if c["name"] == name and c["conclusion"] == "success" and c.get("completed_at")]
    return min(times) if times else None


def pr_stages(pr: dict, timeline: list[dict], checks: list[dict]) -> dict:
    opened, merged = ts(pr["created_at"]), ts(pr["merged_at"])
    ready = [ts(e["created_at"]) for e in timeline if e.get("event") == "ready_for_review"]
    bots = [ts(c["completed_at"]) for c in checks if c["name"] in BOT_CHECKS and c.get("completed_at")]
    pushes = sorted(
        ts(e["created_at"] if e.get("event") == "head_ref_force_pushed" else e["committer"]["date"])
        for e in timeline if e.get("event") in ("head_ref_force_pushed", "committed")
    )
    raw = {
        "opened": opened,
        "fast_gate_green": first_green(checks, FAST_GATE),
        "ready_for_review": ready[0] if ready else opened,
        "full_matrix_green": first_green(checks, FULL_GATE),
        "bot_reviews_done": max(bots) if bots else None,
        "merged": merged,
    }
    # Clamp to the running maximum: a milestone reached early costs 0.
    eff: dict[str, dt.datetime | None] = {}
    prev = opened
    for name in STAGES:
        t = raw[name]
        if t is None:
            eff[name] = None
            continue
        prev = max(prev, t)
        eff[name] = prev
    durations: dict[str, float | None] = {}
    rounds: dict[str, int] = {}
    last, last_name = opened, "opened"
    for name in STAGES[1:]:
        t = eff[name]
        if t is None:
            durations[name] = None
            continue
        durations[name] = round(minutes(last, t), 1)
        rounds[name] = sum(1 for p in pushes if last < p <= t)
        last, last_name = t, name
    return {"pr": pr["number"], "total_min": round(minutes(opened, merged), 1),
            "stage_min": durations, "head_changes": rounds}


# ---- collection ------------------------------------------------------------

def collect(fetch: Fetch, days: int, now: dt.datetime, max_job_runs: int = 40, max_red_runs: int = 40, max_prs: int = 40, deadline_s: float = 420.0) -> dict:
    since = (now - dt.timedelta(days=days)).strftime("%Y-%m-%dT%H:%M:%SZ")
    notes: list[str] = ["GitHub lists at most 1000 runs per query: a week with more is the newest 1000"]
    t0 = time.monotonic()
    calls = [0]
    counted = fetch

    def fetch(path: str) -> Reply:  # noqa: F811 - the counting wrapper shadows the injected fetcher
        calls[0] += 1
        return counted(path)

    def phase(name: str) -> None:
        print(f"process_metrics: {name} at {time.monotonic() - t0:.0f}s, {calls[0]} calls", file=sys.stderr, flush=True)
    main_runs = paged(fetch, f"actions/workflows/{CI_WORKFLOW}/runs?branch=main&event=push&created=%3E{since}", "workflow_runs")
    pr_runs = paged(fetch, f"actions/workflows/{CI_WORKFLOW}/runs?event=pull_request&created=%3E{since}", "workflow_runs")
    other = paged(fetch, f"actions/runs?branch=main&event=push&created=%3E{since}", "workflow_runs")

    phase(f"runs listed: {len(main_runs)} main, {len(pr_runs)} pull_request, {len(other)} all workflows")

    def sample_jobs(runs: list[dict], sample: dict) -> list[tuple[dict, list[dict]]]:
        done = [r for r in runs if r["status"] == "completed" and classify(r["conclusion"]) != "superseded"]
        red = [r for r in done if classify(r["conclusion"]) == "red"][-max_red_runs:]
        green = [r for r in done if classify(r["conclusion"]) == "pass"][-max_job_runs:]
        picked = red + green
        sample.update(red_runs=len(red), passing_runs=len(green), completed_runs=len(done))
        notes.append(f"jobs read for the newest {len(red)} red and {len(green)} passing runs of {len(done)} completed")
        out = []
        for r in picked:
            if time.monotonic() - t0 > deadline_s:
                notes.append(f"job sampling stopped at the {deadline_s:.0f}s deadline after {len(out)} of {len(picked)} runs")
                break
            out.append((r, paged(fetch, f"actions/runs/{r['id']}/jobs?filter=latest", "jobs")))
        return out

    main_sample: dict = {}
    pr_sample: dict = {}
    main_jobs = sample_jobs(main_runs, main_sample)
    phase("main jobs read")
    pr_jobs = sample_jobs(pr_runs, pr_sample)
    phase("pull request jobs read")
    stages = []
    # Closed PRs newest-updated first: stop at the first page that is entirely older than the window.
    closed = paged(fetch, "pulls?state=closed&sort=updated&direction=desc", stop=lambda items: all(ts(p["updated_at"]) < ts(since) for p in items))
    merged_prs = [p for p in closed if p.get("merged_at") and ts(p["merged_at"]) >= ts(since)]
    for stub in merged_prs[:max_prs]:
        if time.monotonic() - t0 > deadline_s + 60:
            notes.append(f"PR stages stopped at the deadline after {len(stages)} of {min(len(merged_prs), max_prs)} PRs")
            break
        n = stub["number"]
        pr = get(fetch, f"pulls/{n}")
        timeline = paged(fetch, f"issues/{n}/timeline")
        checks = paged(fetch, f"commits/{pr['head']['sha']}/check-runs", "check_runs")
        stages.append(pr_stages(pr, timeline, checks))
    if len(merged_prs) > max_prs:
        notes.append(f"stages for the newest {max_prs} of {len(merged_prs)} merged PRs")
    phase(f"{len(stages)} PR stage sets read")
    totals = [s["total_min"] for s in stages]
    return {
        "schema": SCHEMA, "generated_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"), "window_days": days,
        "notes": notes,
        "workflows_main": workflow_rates(other),
        "ci_main": {"coverage": main_coverage(main_runs), "sample": main_sample, "jobs": job_stats(main_jobs)},
        "ci_pull_request": {"workflows": workflow_rates([dict(r, name="CI (pull_request)") for r in pr_runs]),
                            "sample": pr_sample, "jobs": job_stats(pr_jobs)},
        "prs": {"merged": len(stages), "total_min_p50": pct(totals, .5), "total_min_p90": pct(totals, .9), "stages": stages},
        "not_in_v1": ["M7 findings by severity per bot", "M8 ruleset would-have-blocked (needs REPO_POLICY_TOKEN)",
                      "M9 escapes (needs the bug corpus)", "tier escapes (needs the verify-local check table)"],
    }


def render(m: dict) -> str:
    c = m["ci_main"]["coverage"]
    lines = [f"# Process metrics, {m['window_days']} days to {m['generated_at']}", ""]
    lines += ["## Main coverage (M4)", "",
              f"{c['pushes']} pushes; outcomes {c['outcomes']}; green share {c['green_share']}; "
              f"push to verdict delay (min) {c['delay_min']}; commits covered per failing verdict {c['commits_covered_per_failing_verdict']}", ""]
    lines += ["## Workflows on main (per sha; a cancelled run is superseded, not red)", "",
              "| workflow | shas | red | superseded only | flake | reattempted |", "| --- | --- | --- | --- | --- | --- |"]
    for n, w in m["workflows_main"].items():
        lines.append(f"| {n} | {w['shas']} | {w['red']} | {w['superseded_only']} | {w['flake']} | {w['reattempted']} |")
    for title, key in (("CI jobs on main", "ci_main"), ("CI jobs on pull requests", "ci_pull_request")):
        sm = m[key]["sample"]
        lines += ["", f"## {title} (runs not cancelled)", "",
                  f"Sampled: the newest {sm['red_runs']} red + {sm['passing_runs']} passing of {sm['completed_runs']} completed runs. "
                  "Red runs are over-sampled, so `red` is a count in this sample, never a rate; the percentiles are over timed passing runs (`timed` is their n), skipped jobs are counted apart.",
                  "", "| job | sampled | red | skipped | timed | p50 min | p90 min |", "| --- | --- | --- | --- | --- | --- | --- |"]
        for n, j in m[key]["jobs"].items():
            p50 = "n/a" if j["wall_p50_min"] is None else j["wall_p50_min"]
            p90 = "n/a" if j["wall_p90_min"] is None else j["wall_p90_min"]
            lines.append(f"| {n} | {j['sampled']} | {j['red']} | {j['skipped']} | {j['timed']} | {p50} | {p90} |")
    p = m["prs"]
    lines += ["", f"## Merged PRs (M5, M6): {p['merged']} PRs, opened to merged p50 {p['total_min_p50']} min, p90 {p['total_min_p90']} min", "",
              "| PR | total | " + " | ".join(("to_merge" if k == "merged" else k) for k in STAGES[1:]) + " |", "| --- | --- | " + " | ".join("---" for _ in STAGES[1:]) + " |"]
    for s in p["stages"]:
        cells = [("n/a" if s["stage_min"][k] is None else f"{s['stage_min'][k]} ({s['head_changes'].get(k, 0)})") for k in STAGES[1:]]
        lines.append(f"| #{s['pr']} | {s['total_min']} | " + " | ".join(cells) + " |")
    lines += ["", "Stage cells are minutes (head changes in the stage). " + "; ".join(m["notes"]), "", "Not in v1: " + "; ".join(m["not_in_v1"]), ""]
    return "\n".join(lines)


def main(argv: list[str] | None = None, fetch: Fetch | None = None, now: dt.datetime | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--days", type=int, default=7)
    ap.add_argument("--out", default="process-metrics-out")
    ap.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", "relatedb/relate"))
    args = ap.parse_args(argv)
    if fetch is None:
        token = os.environ.get("GITHUB_TOKEN", "")
        if not token:
            print("process_metrics: GITHUB_TOKEN is not set", file=sys.stderr)
            return 2
        fetch = urllib_fetch(os.environ.get("GITHUB_API_URL", "https://api.github.com"), args.repo, token)
    try:
        metrics = collect(fetch, args.days, now or dt.datetime.now(dt.timezone.utc))
    except ReadFailed as err:
        print(f"process_metrics: read failed: {err}", file=sys.stderr)
        return 2
    os.makedirs(args.out, exist_ok=True)
    with open(os.path.join(args.out, "metrics.json"), "w") as f:
        json.dump(metrics, f, indent=2, sort_keys=True)
        f.write("\n")
    with open(os.path.join(args.out, "metrics.md"), "w") as f:
        f.write(render(metrics))
    return 0


if __name__ == "__main__":
    sys.exit(main())
