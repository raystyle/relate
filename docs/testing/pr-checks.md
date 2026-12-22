# PR checks: what runs on a pull request

Which GitHub Actions workflows a pull request triggers, and what changes
between a draft and a ready PR. The policy is in `AGENTS.md` ("Branching
and pull requests": open as draft, the fast gate, the flip). This page is
the map. The lanes inside `ci.yml` are described in
[`ci-lanes.md`](ci-lanes.md); each workflow file's header comment is the
source of truth for its own trigger, and this table is maintained by hand,
so re-check it against the files when it matters.

## Draft against ready

- **Draft PR:** the fast gate. `ci.yml` runs with `full_ci=false`: change
  detection, changelog placement, ADR numbers, link check, fail-fast
  replay, `Draft smoke (light unit lane)` (fmt and clippy plus the light
  crates' unit suites) and `Jepsen harness sanity` (compose config only).
  The three opencode reviews, `pr-classify` and `pr-review-map` run too.
- **Ready PR:** the full matrix on top: lint, the sharded tests, OS sweeps,
  feature bundles, Bolt and client smokes, corpus, memory, loadtest gates,
  `Merge compiles (the tree that lands)`, plus `load-perf` and
  `spec-harness`.
- **Main push:** `Main compiles` and `Main guards` (every repository
  guard, `cargo xtask check-guards --base <the push's parent>`) run on every
  push to main with no path filter, because Lint is path-filtered and a
  docs-only push would otherwise read green over a main that an earlier
  code push turned red.
- **The flip** (`ready_for_review`) starts the full matrix. Run groups carry
  a `-draft` suffix while a PR is a draft, so the flip does not cancel the
  draft run still in flight; a new push in the same state cancels its
  predecessor.
- **Lint** and **Lint (all features)** (ready PRs) run in parallel: the first is
  fmt, workspace clippy with default features and the xtask gates; the second
  is workspace clippy with every non-Vortex feature on (`scripts/clippy-all-features.sh`, ADR-0963), so code behind an
  optional feature is linted too. The list drops `default`, `relate-python`,
  and any feature that is, or enables, a Vortex one.
- **`CI gate`** is the aggregate check of `ci.yml` (ADR-0976): it waits for
  every other job of the workflow, passes when each succeeded or was skipped
  and fails when any failed or was cancelled. It is the one name a ruleset
  can require for `ci.yml`; jobs of other workflows (spec harness, the
  reviews) stay separate contexts. A draft's run reports as `CI gate (draft)`, never the
  required name.
- **Doc-only changes** skip the code lanes in `ci.yml` (`code=false`) at any
  state.

## Workflows with a `pull_request` trigger

| Workflow | Types | Paths | On a draft |
| --- | --- | --- | --- |
| `ci.yml` | opened, synchronize, reopened, ready_for_review; base `main` | all | Fast gate only (above) |
| `opencode-review-stellar.yml`, `-security.yml`, `-rust.yml` | opened, synchronize, reopened, ready_for_review | all | Run |
| `pr-classify.yml` | opened, synchronize, ready_for_review, reopened, edited | all | Runs; sets the `changelog:`, `risk:` and `complexity:` labels |
| `pr-review-map.yml` | opened, synchronize, reopened | all | Runs |
| `load-perf.yml` | opened, synchronize, reopened, ready_for_review; base `main` | everything but its ignore list | Skipped |
| `spec-harness.yml` | opened, synchronize, reopened, ready_for_review; base `main` | all | Skipped (the job gates on non-draft) |
| `sqlite-gate.yml` | labeled, synchronize; base `main` | everything but its ignore list | Skipped; needs the `sqlite-gate` label |
| `android.yml` | default; base `main` | Android scripts, `clients/java/**`, `surfaces/relate-ffi/**` | Runs (natives legs, AAR smoke) |
| `dotnet.yml` | opened, synchronize, reopened, ready_for_review; base `main` | `clients/dotnet/**`, `relate/**`, the FFI surface, the Cargo manifests | One host; ready runs all three |
| `release-dryrun.yml` | opened, synchronize, reopened, ready_for_review; base `main` | release and publish workflows, `distribution/**`, Cargo manifests and lockfile, the dry-run scripts | Runs (installer leg 15 min, ADR-0967; crates-closure leg 10 min, packages without compiling, ADR-0968; sdist and npm package leg 10 min, ADR-0970; the two cargo legs fetch registry dependencies in a named network step with cargo's bounded retry, and the crates-closure packaging runs offline after it) |
| `release-dryrun-t2.yml` | schedule (nightly), merge queue, dispatch, and PRs to `main` editing it | its own files, `distribution/install.ps1` | Runs on a PR only for those paths (heavier tier: install.ps1 on Windows, crates built from archives, sdist install; 45-minute budget per job, ADR-0971) |
| `mixpanel-probe.yml` | opened, synchronize, reopened, ready_for_review; base `main` | `surfaces/relate-feedback/**`, CLI telemetry | Runs (live network write) |
| `review-scripts-test.yml` | default | `scripts/**`, `.github/scripts/**` and related | Runs |
| `zizmor.yml` | default | `.github/**`, `scripts/zizmor_ratchet.py` | Runs (static scan, about a second; fails on a finding the baseline does not accept, ADR-0980) |
| `gitleaks.yml` | default | all | Runs (about ten seconds; scans the PR's own commits for secrets, findings redacted, ADR-0981) |
| `third-party-licenses.yml` | default | lockfile, `deny.toml`, `about.toml`, notices | Runs |
| `vortex-lab.yml` | default | `testing/relate-vortex-lab/**` | Runs |
| `cancel-on-merge.yml` | closed | all | Cancels the PR's in-flight runs on merge, which turns pending checks into failures |

Two jobs in `ci.yml` form the public-API gate (ADR-0960): `C ABI header diff`
runs on every pull request, drafts included, and `Public API semver
(cargo-semver-checks)` runs on ready pull requests that change files under
`relate/`. Both
fail on a breaking diff unless a maintainer other than the author has
applied the `api-break-approved` label. `ci.yml` does not trigger on
`labeled`, so after labelling someone re-runs the failed job by hand. The
semver job compares only the published crates the change can affect, against
the merge base, and restores its own `semver-v1` rust-cache entry; a main push
that changes the lockfile, the toolchain or the tool pin warms that entry
(`api-semver-warm`; run it by dispatch to seed it). Locally: `make semver`
(`BASE=<ref>` to change the base, `SEMVER_ALL=1` to compare every crate).

"Default" types are opened, synchronize and reopened. A path-filtered
workflow does not run, and shows no check, when the PR touches none of its
paths. CodeQL's "Analyze" checks come from the repository's code-scanning
settings, not from a workflow file here.

## Seeing it in GitHub

- **PR page, Checks tab:** every run for the head commit, grouped by
  workflow. A draft shows the full-matrix jobs as skipped.
- **Actions tab:** the filters (Event, Branch, Status, Actor) apply to runs
  that already happened. `Event = pull_request` plus a branch shows one PR's
  runs. There is no draft filter, and the workflow sidebar cannot be
  filtered by trigger, so the table above is the only trigger map.
- **CLI:** `gh run list --event pull_request --branch <branch>`;
  `gh pr checks <PR>`.

## Keeping this current

A new or changed PR-triggered workflow updates the table in the same
change. List the current triggers with:

    grep -lE '^\s*pull_request' .github/workflows/*.yml
