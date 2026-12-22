# Process metrics

`scripts/process_metrics.py` answers "are the gates working" with numbers from data GitHub already has, nightly (`process-metrics.yml`), as an artifact (`metrics.json`, `metrics.md`, 90 days). Nothing is committed. It is a report, not a gate: no threshold, nothing it says can fail a pull request. A cancelled run is superseded (a push supersedes its predecessors), main coverage is the first completed run that contains a commit, and per-PR stages are derived from check runs and the timeline, since GitHub has only draft and ready.

## Usage

```
GITHUB_TOKEN=$(gh auth token) python3 scripts/process_metrics.py --out /tmp/metrics
python3 scripts/tests/test_process_metrics.py        # or: make test-process-metrics
```

| Flag / env | Default | Meaning |
| --- | --- | --- |
| `--days N` | 7 | window of the run list and of merged PRs |
| `--out DIR` | `process-metrics-out` | where `metrics.json` and `metrics.md` go |
| `--repo OWNER/NAME` | `$GITHUB_REPOSITORY` or `relatedb/relate` | repository read |
| `GITHUB_TOKEN` | required | read-only: contents, actions, pull requests, checks |
| `GITHUB_API_URL` | `https://api.github.com` | API root |

Exit 0 when the files are written; 2 when a read failed (the endpoint is named; no file is written) or the token is missing.

## What it reports

| Metric | Source |
| --- | --- |
| Red and flake rate per workflow (all runs), and red counts per job (sampled runs only: the job tables name the sample and carry no rate), main and pull requests | `actions/workflows/ci.yml/runs`, `actions/runs/{id}/jobs`. Only a `failure` conclusion is red; a cancelled run is superseded |
| p50 and p90 wall of timed passing jobs, with their n (`timed`); skipped jobs are counted apart and print `n/a` | job `started_at` and `completed_at` |
| Main coverage: next completed run passed, push to verdict delay, commits covered per failing verdict | the main push run list, sorted by creation time |
| Per merged PR: stage durations and head changes per stage | `pulls/{n}`, `issues/{n}/timeline`, `commits/{head}/check-runs` (`CI gate (draft)`, `CI gate`, the three review checks) |

A stage's duration is the gap to the previous milestone after clamping each milestone to the running maximum, so a milestone reached early costs 0; a milestone absent on the merged head is `n/a`. GitHub lists at most 1000 runs per query, and the job reads are sampled (newest 40 red and 40 passing runs per class); the output states both. The script stops sampling at a deadline (420 s) so the 10-minute job budget holds; a local run of the whole collection took about 5.5 minutes, 290 calls.

Not yet reported: findings by severity per review bot, the ruleset would-have-blocked count (needs a token with Administration read), escapes against the bug corpus, tier escapes.
