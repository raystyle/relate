#!/bin/sh
# The api-stability canary (ADR-0960): prove cargo-semver-checks fires.
#
# scripts/tests/fixtures/semver-canary/head removes a public function that
# .../base exports. The check must exit non-zero; a zero exit means the gate
# is silently green and the lane fails.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
fx="$root/scripts/tests/fixtures/semver-canary"
# The lint name proves the failure is the seeded removal, not a tool error.
if out=$(cargo semver-checks --manifest-path "$fx/head/Cargo.toml" --baseline-root "$fx/base" 2>&1); then
    echo "check-semver-canary: the seeded removal passed cargo-semver-checks: the gate is blind" >&2
    exit 1
fi
case $out in
*function_missing*) ;;
*)
    echo "check-semver-canary: failed without reporting function_missing:" >&2
    echo "$out" >&2
    exit 1
    ;;
esac
cargo semver-checks --manifest-path "$fx/base/Cargo.toml" --baseline-root "$fx/base" >/dev/null
echo "check-semver-canary: seeded break caught, identical crate passes"
