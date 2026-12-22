#!/usr/bin/env bash
# scripts/gitleaks-scan.sh against a throwaway repository: a commit that adds
# a secret-shaped token is a finding (exit 1, value redacted in the output), a
# clean commit passes, an empty range passes, and a finding in an earlier
# commit outside the range is not this change's. Needs gitleaks on PATH or in
# $GITLEAKS; skips loudly (exit 0, stderr) when absent, unless
# GITLEAKS_REQUIRED=1, which makes an absent binary a failure (exit 1): the
# gitleaks workflow sets it, so the lane that installs the tool can never
# pass this test by not running it.
set -uo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
export GITLEAKS="${GITLEAKS:-gitleaks}"
if ! command -v "$GITLEAKS" >/dev/null 2>&1; then
  if [[ "${GITLEAKS_REQUIRED:-}" == 1 ]]; then
    echo "FAIL test_gitleaks_scan: gitleaks is required here (GITLEAKS_REQUIRED=1) and not installed" >&2
    exit 1
  fi
  echo "SKIPPING test_gitleaks_scan: gitleaks not installed" >&2
  exit 0
fi

pass=0; fail=0
check() { if [[ "$2" == "$3" ]]; then pass=$((pass+1)); else fail=$((fail+1)); echo "not ok - $1 (want $3, got $2)"; fi; }

work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
cd "$work"
git init -q -b main . && git config user.email t@example.invalid && git config user.name t
cp "$repo_root/.gitleaks.toml" .
mkdir scripts && cp "$repo_root/scripts/gitleaks-scan.sh" "$repo_root/scripts/remediation.sh" scripts/
echo "hello" > a.txt && git add -A && git commit -q -m base
base="$(git rev-parse HEAD)"

# Assembled at run time: a token-shaped literal in this file would be a finding in the very scan it tests.
part_a="ghp_aB3dE6gH9jK2mN5pQ8"; part_b="sT1vW4yZ7cF0hJ3lN6"
token="${part_a}${part_b}"
echo "GITHUB_TOKEN=$token" > leak.env && git add leak.env && git commit -q -m leak
leak="$(git rev-parse HEAD)"
out="$(scripts/gitleaks-scan.sh "$base" "$leak" 2>&1)"; status=$?
check "a committed token is a finding" "$status" 1
if grep -q "$token" <<<"$out"; then fail=$((fail+1)); echo "not ok - the secret appears in the output"; else pass=$((pass+1)); fi
if grep -q "How to fix:" <<<"$out" && grep -q "Escalate when:.*gitleaks.toml" <<<"$out"; then pass=$((pass+1)); else fail=$((fail+1)); echo "not ok - a finding ends with the remediation block"; fi

git rm -q leak.env && echo "world" >> a.txt && git add -A && git commit -q -m clean
clean="$(git rev-parse HEAD)"
scripts/gitleaks-scan.sh "$leak" "$clean" >/dev/null 2>&1; check "a clean range after the leak passes" "$?" 0
scripts/gitleaks-scan.sh "$clean" "$clean" >/dev/null 2>&1; check "an empty range passes" "$?" 0
scripts/gitleaks-scan.sh --full >/dev/null 2>&1; check "--full sees the leak in history" "$?" 1
scripts/gitleaks-scan.sh >/dev/null 2>&1; check "no arguments is a usage error" "$?" 2
GITLEAKS=/nonexistent/gitleaks scripts/gitleaks-scan.sh "$base" "$clean" >/dev/null 2>&1; check "a missing tool is exit 2" "$?" 2

# A PR cannot allowlist its own finding: the config is the base's.
cat >> .gitleaks.toml <<TOML

[[allowlists]]
description = "added by the PR under test"
regexes = ["$token"]
TOML
git add .gitleaks.toml && git commit -q -m "allowlist own leak"
own="$(git rev-parse HEAD)"
scripts/gitleaks-scan.sh "$base" "$own" >/dev/null 2>&1; check "a PR that allowlists its own finding still fails (the base's config rules)" "$?" 1

# Neither a .gitleaksignore the PR adds nor an inline gitleaks:allow marker can silence it.
git checkout -q "$leak" 2>/dev/null
fp="$(git log -1 --format=%H "$leak"):leak.env:github-pat:1"
echo "$fp" > .gitleaksignore && git add .gitleaksignore && git commit -q -m "ignore file"
withignore="$(git rev-parse HEAD)"
scripts/gitleaks-scan.sh "$base" "$withignore" >/dev/null 2>&1; check "a .gitleaksignore the PR adds is not read" "$?" 1
git checkout -q "$clean"; echo "x=1 # gitleaks:allow" > marker.txt && git add marker.txt && git commit -q -m marker
marked="$(git rev-parse HEAD)"
out="$(scripts/gitleaks-scan.sh "$clean" "$marked" 2>&1)"; check "an added gitleaks:allow marker fails" "$?" 1
grep -q "gitleaks:allow" <<<"$out" && pass=$((pass+1)) || { fail=$((fail+1)); echo "not ok - the marker failure is not explained"; }

echo "# pass $pass, fail $fail"
[[ $fail -eq 0 ]]
