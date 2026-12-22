#!/usr/bin/env bash
# Scan a commit range (a pull request's own commits) for secrets with the
# pinned gitleaks, using the repository's .gitleaks.toml.
#
# Usage:
#   scripts/gitleaks-scan.sh <base> <head>   scan commits reachable from <head> not from <base>
#   scripts/gitleaks-scan.sh --full          scan the whole history (monthly sweep, slower)
#
# The configuration is the one at <base>: a PR cannot allowlist its own finding.
# A base with no .gitleaks.toml (the PR that introduces it) uses the working copy.
#
# Nothing else the PR carries can silence a finding either: a `.gitleaksignore`
# in its tree fails the scan (gitleaks reads it from the scanned checkout), and a line it adds
# containing the inline `gitleaks:allow` marker fails the scan, so an
# exemption is made in the base's config by a reviewed change, never by the
# change under scan.
#
# Environment: GITLEAKS (the executable, default `gitleaks`).
# Exit: 0 clean, 1 a finding (printed redacted: the value never reaches the log),
# 2 usage or tool error. A scan that finds nothing in an EMPTY range is a
# success, not an error: a PR with no new commits has nothing to leak.
set -euo pipefail
# shellcheck source=scripts/remediation.sh
. "$(cd "$(dirname "$0")" && pwd)/remediation.sh"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
gitleaks="${GITLEAKS:-gitleaks}"

usage() { echo "usage: gitleaks-scan.sh <base> <head> | --full" >&2; exit 2; }

command -v "$gitleaks" >/dev/null 2>&1 || { echo "gitleaks-scan: $gitleaks not found (scripts/install-gitleaks.sh installs the pinned release)" >&2; exit 2; }

case "$#" in
  1) [[ "$1" == "--full" ]] || usage; range=(); base=""; head="" ;;
  2) range=(--log-opts "$1..$2"); base="$1"; head="$2" ;;
  *) usage ;;
esac

cd "$root"
config=.gitleaks.toml
if [[ -n "$base" ]] && git cat-file -e "$base:.gitleaks.toml" 2>/dev/null; then
  config="$(mktemp)"; config_tmp="$config"
  git show "$base:.gitleaks.toml" > "$config"
fi
trap 'cleanup' EXIT
cleanup() {
  [[ -n "${config_tmp:-}" ]] && rm -f -- "$config_tmp"
  return 0
}
if [[ -n "$base" ]]; then
  # gitleaks also reads <repo>/.gitleaksignore from the scanned checkout, which is the PR's.
  if git diff --name-only "$base" "$head" | grep -E '(^|/)\.gitleaksignore$' >/dev/null; then
    echo "gitleaks-scan: the change adds or edits a .gitleaksignore; exempt a false positive in .gitleaks.toml through its own reviewed change" >&2
    exit 1
  fi
  if git diff "$base" "$head" -- . ':!scripts/gitleaks-scan.sh' ':!scripts/tests/test_gitleaks_scan.sh' | grep -E '^\+[^+].*gitleaks:allow' >/dev/null; then
    echo "gitleaks-scan: the change adds a 'gitleaks:allow' marker; exempt a false positive in .gitleaks.toml through its own reviewed change" >&2
    exit 1
  fi
fi
set +e
# ${range[@]+...}: an empty array under `set -u` on bash < 4.4 is an unbound variable.
"$gitleaks" git --config "$config" --redact --no-banner --exit-code 1 ${range[@]+"${range[@]}"} .
status=$?
set -e
case "$status" in
  0) exit 0 ;;
  1)
    remediation "gitleaks (secret scan)" \
      "a committed secret is exposed for good once pushed; the scan runs on every PR commit." \
      "Remove the secret from the commit (rewrite the branch before pushing again), rotate it, and keep the value out of the tree." \
      "a false positive is exempted in .gitleaks.toml through its own reviewed change, never with an ignore file or an allow marker."
    exit 1 ;;
  *) echo "gitleaks-scan: gitleaks failed (exit $status)" >&2; exit 2 ;;
esac
